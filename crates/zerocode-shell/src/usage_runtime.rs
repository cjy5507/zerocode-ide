use super::*;

pub(super) fn claude_usage_file(local_data_root: &Path) -> PathBuf {
    local_data_root.join(artifact_file::CLAUDE_USAGE)
}

/// The last snapshot, loaded once from disk so a fresh window shows the plan
/// it knew before while the first scan of the day runs.
pub(super) fn claude_usage_cache(
    local_data_root: &Path,
) -> &'static Mutex<Option<usage::ProviderUsage>> {
    static CACHE: std::sync::OnceLock<Mutex<Option<usage::ProviderUsage>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(
            std::fs::read_to_string(claude_usage_file(local_data_root))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok()),
        )
    })
}

/// Drop the usage snapshot, cache and file both.
///
/// Called when the thing the snapshot was ABOUT has changed — a repaired
/// login, say. Without this the row it marked stays marked until the next
/// scan lands, which is a stale verdict wearing a fresh answer's clothes.
pub(super) fn forget_claude_usage(local_data_root: &Path) {
    *claude_usage_cache(local_data_root)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    let _ = std::fs::remove_file(claude_usage_file(local_data_root));
}

pub(super) static CLAUDE_USAGE_SCANNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/* ---- every managed Claude account's own reading (t-7538) ---------------- */

pub(super) fn claude_account_usage_file(local_data_root: &Path) -> PathBuf {
    local_data_root.join(artifact_file::CLAUDE_ACCOUNT_USAGE)
}

/// One account's reading, and WHICH login it was read as (astra R6): the
/// store directory and the identity the account row named when the read
/// began. An id is a row in the person's list, and a row can come to name
/// another login — re-logged, re-added elsewhere, or a changed
/// organisation applied — so a reading is only ever the account's while the
/// row still names the login it was read as ([`claude_login_key`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct AccountReading {
    pub(super) login: String,
    pub(super) usage: usage::ProviderUsage,
}

/// Which login an account row names: its store directory and its identity
/// (account and organisation uuids). Compared, never shown or logged.
pub(super) fn claude_login_key(account: &zerocode_core::ClaudeAccount) -> String {
    [
        account.config_dir.as_str(),
        account.account_uuid.as_deref().unwrap_or_default(),
        account.organization_uuid.as_deref().unwrap_or_default(),
    ]
    .join("\u{1f}")
}

/// One reading per managed account, by id — the selected account's
/// included when its own gauge has landed, so the switch table compares
/// every account by the same kind of number. Loaded once from disk like the
/// provider gauges; a window that restarts keeps what it knew, and reads it
/// under the same login rule as a window that never stopped. A file of the
/// first round's shape — readings with no login — loads as nothing, and the
/// accounts are read again.
pub(super) fn claude_account_usage_cache(
    local_data_root: &Path,
) -> &'static Mutex<HashMap<String, AccountReading>> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<String, AccountReading>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(load_account_readings(local_data_root)))
}

/// How many times a reading has landed in the map above, or left it, since
/// the window started (t-124254) — one number of memory the account switch's
/// beat compares before it reads anything else: a move that waits for its
/// landing's room has nothing to look at again until this moves, and a pane
/// resting at its wall can wait for hours.
static CLAUDE_ACCOUNT_READINGS_SEEN: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// The count [`CLAUDE_ACCOUNT_READINGS_SEEN`] holds now.
pub(super) fn claude_account_readings_seen() -> u64 {
    CLAUDE_ACCOUNT_READINGS_SEEN.load(std::sync::atomic::Ordering::Acquire)
}

/// One more reading landed or left — told while the map's lock is held, so
/// a beat that reads the count and then the map never sees a newer map
/// under an older count.
fn note_account_reading_moved() {
    CLAUDE_ACCOUNT_READINGS_SEEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

/// The readings file as it stands on disk.
pub(super) fn load_account_readings(local_data_root: &Path) -> HashMap<String, AccountReading> {
    std::fs::read_to_string(claude_account_usage_file(local_data_root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// `account`'s own reading — only while its row still names the login the
/// reading was taken as (astra R6).
pub(super) fn reading_of<'a>(
    readings: &'a HashMap<String, AccountReading>,
    account: &zerocode_core::ClaudeAccount,
) -> Option<&'a usage::ProviderUsage> {
    readings
        .get(&account.id)
        .filter(|held| held.login == claude_login_key(account))
        .map(|held| &held.usage)
}

/// Which accounts have a read out right now — one per account, so a slow
/// endpoint cannot be asked twice for the same login while the first answer
/// is still in the air.
fn claude_account_scanning() -> &'static Mutex<std::collections::HashSet<String>> {
    static OUT: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    OUT.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// Whether one account's own read is out right now.
pub(super) fn claude_account_scanning_now(id: &str) -> bool {
    claude_account_scanning()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(id)
}

/// Drop one account's reading — the account was removed, or re-logged, so
/// its number is about a login that is gone.
pub(super) fn forget_claude_account_usage(local_data_root: &Path, id: &str) {
    let mut held = claude_account_usage_cache(local_data_root)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if held.remove(id).is_some() {
        note_account_reading_moved();
        write_account_usage_file(local_data_root, &held);
    }
}

fn write_account_usage_file(local_data_root: &Path, held: &HashMap<String, AccountReading>) {
    if let Ok(text) = serde_json::to_string_pretty(held) {
        let _ = durable_file::replace_bytes(
            &claude_account_usage_file(local_data_root),
            text.as_bytes(),
        );
    }
}

/// The backoff key one account's reads are counted under — the provider
/// and the account, so a 429 on account B does not hold account A's poll
/// and A's healthy streak does not let B be asked past its `Retry-After`.
fn account_backoff_key(id: &str) -> String {
    format!("claude:{id}")
}

/// Read one account's plan usage as THAT account — the OAuth road only.
///
/// No hidden terminal behind it, on purpose: the terminal road runs the CLI
/// in the runtime home, which is the SELECTED account's, so a fallback there
/// would read A for B (astra A1). An account whose own store holds no login
/// answers `signed_out`, one whose keychain would not say answers `denied`,
/// both with no request made; a refused or failed request answers `error`
/// with the endpoint's own classification, and the number stays unknown —
/// never 0%, never somebody else's.
///
/// A read refused for a stale token asks the account's own CLI to renew the
/// login once and reads again ([`scan_claude_account_usage_renewing`]) —
/// unless `may_renew` is false: a live pane runs as this account, and its
/// CLI keeps that login itself.
pub(super) fn scan_claude_account_usage_now(
    account: &zerocode_core::ClaudeAccount,
    may_renew: bool,
) -> (Scanned, Renewal) {
    scan_claude_account_usage_renewing(
        account,
        accounts::account_login,
        |login, now_ms| usage_oauth::claude(Some(login), now_ms),
        |account| {
            if !may_renew {
                return Renewed::Withheld;
            }
            claude_program()
                .and_then(|program| accounts::renew_login(&program, account).ok())
                .map_or(Renewed::Failed, Renewed::Ran)
        },
    )
}

/// What a renewal asked of the account's own CLI came back as.
pub(super) enum Renewed {
    /// The CLI ran to its end — which says nothing yet about the login.
    Ran(crate::scm_runtime::Once),
    /// No CLI on this machine, or it would not start or outlived its wall.
    Failed,
    /// Not asked: a live pane runs as this account (t-10915).
    Withheld,
}

/// What one read did about a stale token, for its log line — a word, a
/// duration and a token count; never a token, never the CLI's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Renewal {
    /// The read was not refused for its token.
    NotNeeded,
    Withheld,
    /// The CLI could not run to its end, in `ms`; the read stands.
    Failed {
        ms: u128,
    },
    /// The CLI ran, in `ms`, and its own result says it spent `tokens`.
    Ran {
        ms: u128,
        tokens: Option<u64>,
    },
}

impl Renewal {
    /// The log line's words: nothing for a read that needed no renewal.
    pub(super) fn words(self) -> String {
        match self {
            Self::NotNeeded => String::new(),
            Self::Withheld => " renewal=withheld".to_string(),
            Self::Failed { ms } => format!(" renewal=failed renew_ms={ms}"),
            Self::Ran { ms, tokens } => format!(
                " renewal=ran renew_ms={ms} renew_tokens={}",
                tokens.map_or_else(|| "?".to_string(), |tokens| tokens.to_string())
            ),
        }
    }
}

/// Whether a read was refused because the login's token is no longer good —
/// the one refusal a renewal can answer.
fn refused_for_its_token(usage: &usage::ProviderUsage) -> bool {
    usage.status == "error"
        && usage.failure_kind == Some(zerocode_core::usage_limit::FailureKind::StaleToken)
}

/// [`scan_claude_account_usage_with`], and — when that read was refused for
/// a stale token — one renewal by the account's own CLI (`renew`) and one
/// read more (t-10915).
///
/// The renewal is judged by that second read and nothing else, since the
/// CLI exits 0 over a refresh that failed: still refused, or the store now
/// empty, and the login itself is gone — [`ACCOUNT_LOGIN_EXPIRED`], a
/// person's "log in again", which no timer answers with another renewal. A
/// CLI that never ran to its end learned nothing, and the first read stands
/// as it was: unread, and tried again on the ordinary beat.
pub(super) fn scan_claude_account_usage_renewing(
    account: &zerocode_core::ClaudeAccount,
    mut read_login: impl FnMut(&zerocode_core::ClaudeAccount) -> accounts::AccountLogin,
    mut ask: impl FnMut(&str, i64) -> Result<usage_oauth::OauthUsage, usage_http::Failure>,
    renew: impl FnOnce(&zerocode_core::ClaudeAccount) -> Renewed,
) -> (Scanned, Renewal) {
    let first = scan_claude_account_usage_with(account, &mut read_login, &mut ask);
    if !refused_for_its_token(&first.usage) {
        return (first, Renewal::NotNeeded);
    }
    let started = Instant::now();
    let once = match renew(account) {
        Renewed::Withheld => return (first, Renewal::Withheld),
        Renewed::Failed => {
            let ms = started.elapsed().as_millis();
            return (first, Renewal::Failed { ms });
        }
        Renewed::Ran(once) => once,
    };
    let renewal = Renewal::Ran {
        ms: started.elapsed().as_millis(),
        tokens: crate::computer_use::errand::value::read_claude(&once, 0)
            .ok()
            .and_then(|said| said.tokens)
            .map(|tokens| tokens.input + tokens.output),
    };
    let mut second = scan_claude_account_usage_with(account, &mut read_login, &mut ask);
    if refused_for_its_token(&second.usage) || second.usage.status == "signed_out" {
        second.usage = claude_reading_failed(
            ACCOUNT_LOGIN_EXPIRED,
            "이 계정의 CLI가 로그인을 갱신하지 못했습니다 — 다시 로그인하세요".to_string(),
            None,
            None,
            Some(account.id.clone()),
        );
    }
    (second, renewal)
}

/// The same read with its two doors handed in — the account's own login and
/// the endpoint — so the suite can stand a fake keychain and a fake server
/// where the real ones are (astra A1, C1). Only the login `read_login`
/// found for THIS account ever reaches `ask`.
pub(super) fn scan_claude_account_usage_with(
    account: &zerocode_core::ClaudeAccount,
    read_login: impl FnOnce(&zerocode_core::ClaudeAccount) -> accounts::AccountLogin,
    ask: impl FnOnce(&str, i64) -> Result<usage_oauth::OauthUsage, usage_http::Failure>,
) -> Scanned {
    let whose = Some(account.id.clone());
    let failed = |status: &str,
                  error: String,
                  kind: Option<zerocode_core::usage_limit::FailureKind>,
                  retry_at_ms: Option<i64>| {
        claude_reading_failed(status, error, kind, retry_at_ms, whose.clone())
    };
    let (login, from) = match read_login(account) {
        accounts::AccountLogin::Found(login, from) => (login, from),
        accounts::AccountLogin::Refused => {
            return Scanned {
                usage: failed(
                    ACCOUNT_LOGIN_REFUSED,
                    "이 계정의 키체인 항목이 답하지 않았습니다 — 눌러서 다시 읽을 때만 묻습니다"
                        .to_string(),
                    None,
                    None,
                ),
                road: UsageRoad::Local,
            };
        }
        accounts::AccountLogin::Missing => {
            return Scanned {
                usage: failed(
                    "signed_out",
                    "이 계정의 저장소에 로그인이 없습니다".to_string(),
                    None,
                    None,
                ),
                road: UsageRoad::Local,
            };
        }
    };
    let road = UsageRoad::Oauth { login: Some(from) };
    match ask(login.as_str(), epoch_ms_now()) {
        Ok(read) => Scanned {
            usage: claude_oauth_reading(read, whose),
            road,
        },
        Err(failure) => Scanned {
            usage: failed(
                "error",
                failure.message.clone(),
                Some(failure.recovery.kind),
                failure.retry_at_ms,
            ),
            road,
        },
    }
}

/// Land one account's reading — only if the account is still the account
/// it was when the read began (astra A1): the same id still in the store
/// with the same directory. A read whose account was removed, re-added
/// under the same id elsewhere, or re-logged mid-flight is dropped, and a
/// late answer never overwrites a newer one. Answers whether it landed.
pub(super) fn land_claude_account_usage(
    config_root: &Path,
    local_data_root: &Path,
    began_as: &zerocode_core::ClaudeAccount,
    fresh: usage::ProviderUsage,
) -> bool {
    let still = accounts::read_store(config_root)
        .accounts
        .into_iter()
        .any(|account| {
            account.id == began_as.id
                && account.config_dir == began_as.config_dir
                && account.account_uuid == began_as.account_uuid
                && account.organization_uuid == began_as.organization_uuid
        });
    if !still {
        return false;
    }
    let now = epoch_ms_now();
    let login = claude_login_key(began_as);
    let mut held = claude_account_usage_cache(local_data_root)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A reading of another login under the same id is not an earlier
    // reading of this one: it goes, whatever its age.
    let landed = match held
        .remove(&began_as.id)
        .filter(|previous| previous.login == login)
    {
        Some(previous) if previous.usage.updated_at > fresh.updated_at => previous.usage,
        Some(previous) => usage_through_failure(previous.usage, fresh, now),
        None => fresh,
    };
    note_usage_attempt(&account_backoff_key(&began_as.id), &landed.status, now);
    held.insert(
        began_as.id.clone(),
        AccountReading {
            login,
            usage: landed,
        },
    );
    note_account_reading_moved();
    write_account_usage_file(local_data_root, &held);
    true
}

/// The status of an account whose keychain would not answer — held until a
/// person asks again (t-7538, astra A2).
pub(super) const ACCOUNT_LOGIN_REFUSED: &str = "denied";

/// The status of an account whose own CLI was asked to renew its login and
/// that still would not read (t-10915): the login itself is gone, and only
/// a person's "log in again" brings it back. Held like a refused keychain:
/// the answer to a failed renewal is never another renewal on a timer.
pub(super) const ACCOUNT_LOGIN_EXPIRED: &str = "login_expired";

/// The status of a read whose figures were outside 0–100 (astra R6).
pub(super) const ACCOUNT_READING_INVALID: &str = "invalid";

/// Why an account is being read, which decides how old a reading may be
/// before it is read again — three floors, none of them new (astra 3):
/// the ambient poll's own cadence for the beat, the refetch floor when a
/// switch is about to choose this account, and none for a person's press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AccountPoll {
    Ambient,
    Candidate,
    Person,
}

impl AccountPoll {
    fn floor_ms(self) -> i64 {
        match self {
            Self::Ambient => i64::from(usage::AMBIENT_POLL_MINUTES) * 60_000,
            Self::Candidate => usage::MIN_REFETCH.as_millis() as i64,
            Self::Person => 0,
        }
    }
}

/// Ask every managed account that is NOT the selected one for its own
/// reading, off the command thread, one read per account at a time, under
/// the floor `why` names and each account's own backoff. The selected
/// account is read by its own gauge (`claude_usage`) and not here — one
/// request per login per floor, however many roads ask.
///
/// Answers how many reads went out.
///
/// `kept` names the accounts a live pane runs as: their reads are made, but
/// a stale token is not renewed under them — the pane's CLI keeps that login
/// itself, and two processes refreshing one login at once can end it.
pub(super) fn refresh_inactive_claude_accounts(
    config_root: &Path,
    local_data_root: &Path,
    why: AccountPoll,
    kept: &std::collections::HashSet<String>,
) -> usize {
    let store = accounts::read_store(config_root);
    let active = zerocode_core::active_account(&store.accounts, &store.selection)
        .map(|account| account.id.clone());
    let now = epoch_ms_now();
    let mut sent = 0;
    for account in store.accounts {
        if active.as_deref() == Some(account.id.as_str()) {
            continue;
        }
        let held = reading_of(
            &claude_account_usage_cache(local_data_root)
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            &account,
        )
        .cloned();
        let young = held
            .as_ref()
            .is_some_and(|snapshot| now - snapshot.updated_at < why.floor_ms());
        // A keychain that refused is asked again by a person's press and by
        // nothing else: every automated ask would be one more dialog. A
        // login its own CLI could not renew is held the same way — the
        // answer to a failed renewal is a person, never another renewal.
        let refused = why != AccountPoll::Person
            && held.as_ref().is_some_and(|snapshot| {
                [ACCOUNT_LOGIN_REFUSED, ACCOUNT_LOGIN_EXPIRED].contains(&snapshot.status.as_str())
            });
        if young
            || refused
            || usage_scan_holds_for(
                held.as_ref(),
                &account_backoff_key(&account.id),
                why == AccountPoll::Person,
                now,
            )
        {
            continue;
        }
        if !claude_account_scanning()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(account.id.clone())
        {
            continue;
        }
        sent += 1;
        let config_root = config_root.to_path_buf();
        let local_data_root = local_data_root.to_path_buf();
        let may_renew = !kept.contains(&account.id);
        std::thread::spawn(move || {
            let started = Instant::now();
            let (result, renewal) = scan_claude_account_usage_now(&account, may_renew);
            let line = usage_read_line(
                "claude-account",
                result.road,
                started.elapsed().as_millis(),
                Some(&result.usage),
                why == AccountPoll::Person,
            );
            let landed =
                land_claude_account_usage(&config_root, &local_data_root, &account, result.usage);
            claude_account_scanning()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&account.id);
            note_window_event(
                &local_data_root,
                &format!(
                    "{line} account={} landed={landed}{}",
                    account.id,
                    renewal.words()
                ),
            );
        });
    }
    sent
}

/// Every managed account's latest reading as the switch table wants it —
/// out of the account map only, and only a reading of the login the row
/// names now (astra R6). The selected account's own gauge lands there too,
/// under the same login rule ([`land_claude_usage_as`]); the status bar's
/// snapshot names an id, not a login, and is never a number this table
/// chooses by. An account with no such reading is a row with no windows,
/// which the table calls unknown. Read over the store the caller already
/// holds.
pub(super) fn claude_account_gauges_of(
    store: &accounts::AccountStore,
    local_data_root: &Path,
) -> Vec<zerocode_core::account_autoswitch::AccountGauge> {
    let map = claude_account_usage_cache(local_data_root)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    store
        .accounts
        .iter()
        .map(|account| account_gauge_of(account, reading_of(&map, account)))
        .collect()
}

/// The reading of exactly `pane`'s login — the one number a pane launched as
/// that login may be judged against (t-7538, astra R6). An id that has since
/// come to name another login has another login's reading, and that is not
/// this pane's.
pub(super) fn reading_of_login<'a>(
    readings: &'a HashMap<String, AccountReading>,
    pane: &crate::agent_teams::PaneLogin,
) -> Option<&'a usage::ProviderUsage> {
    readings
        .get(&pane.account)
        .filter(|held| held.login == pane.login)
        .map(|held| &held.usage)
}

/// The selected account's own gauge, landed as that account's reading too —
/// through the one door every account's reading lands by
/// ([`land_claude_account_usage`]), so it is stamped with the login it was
/// read as and dropped if that login changed while it was out (astra R6).
/// `read_as` is the row the read's login was shown to be
/// ([`SelectedScan::as_account`], astra R6-1); a read that ran as no managed
/// account, as another one, or with a login nobody could place lands
/// nowhere here.
pub(super) fn land_claude_usage_as(
    config_root: &Path,
    local_data_root: &Path,
    read_as: Option<&zerocode_core::ClaudeAccount>,
    fresh: &usage::ProviderUsage,
) -> bool {
    match read_as {
        Some(account) if fresh.account.as_deref() == Some(account.id.as_str()) => {
            land_claude_account_usage(config_root, local_data_root, account, fresh.clone())
        }
        _ => false,
    }
}

/// One snapshot as the switch table's row — windows and status only.
pub(super) fn account_gauge_of(
    account: &zerocode_core::ClaudeAccount,
    snapshot: Option<&usage::ProviderUsage>,
) -> zerocode_core::account_autoswitch::AccountGauge {
    use zerocode_core::account_autoswitch::{AccountGauge, GaugeWindow};
    let window = |kind: &str, held: Option<&usage::UsageWindow>| {
        held.map(|held| GaugeWindow {
            kind: kind.to_string(),
            used_percent: held.used_percent,
            resets_at_ms: held.resets_at,
        })
    };
    AccountGauge {
        id: account.id.clone(),
        org_type: account.organization_type.clone(),
        // Which login the row is, for the table's "one login twice" rule —
        // compared there, never shown. Unknown when either half is.
        identity: account
            .account_uuid
            .as_deref()
            .zip(account.organization_uuid.as_deref())
            .map(|(person, organization)| format!("{person}/{organization}")),
        windows: snapshot
            .into_iter()
            .flat_map(|held| {
                [
                    window("session", held.session.as_ref()),
                    window("weekly", held.weekly.as_ref()),
                    window("fable_weekly", held.fable_weekly.as_ref()),
                ]
            })
            .flatten()
            .collect(),
        observed_at_ms: snapshot.map_or(0, |held| held.updated_at),
        status: snapshot.map_or_else(|| "unknown".to_string(), |held| held.status.clone()),
    }
}

pub(super) fn epoch_ms_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}

/// The next moment the local clock reads `hour:minute`, as epoch ms.
///
/// Built on the same `localtime_r` road the automations walk — one local
/// clock in this program, not two.
pub(super) fn next_local_clock_epoch_ms(hour: u8, minute: u8) -> i64 {
    let wall = local_minute_now().wall();
    let today = i64::from(wall.hour) * 60 + i64::from(wall.minute);
    let target = i64::from(hour) * 60 + i64::from(minute);
    let mut ahead = (target - today).rem_euclid(1440);
    if ahead == 0 {
        ahead = 1440;
    }
    let now_ms = epoch_ms_now();
    now_ms - now_ms.rem_euclid(60_000) + ahead * 60_000
}

pub(super) fn usage_window_from(
    parsed: Option<(f32, Option<String>)>,
    window_minutes: u32,
) -> Option<usage::UsageWindow> {
    let (pct, words) = parsed?;
    let resets_at = words.as_deref().and_then(|words| {
        match usage::read_reset_mark(words) {
            usage::ResetMark::After(wait) => Some(epoch_ms_now() + wait.as_millis() as i64),
            usage::ResetMark::AtClock { hour, minute } => {
                Some(next_local_clock_epoch_ms(hour, minute))
            }
            // A dated phrase ("oct 7 at 3am") stays words: a wrong month
            // guess is worse than no countdown.
            usage::ResetMark::Unresolved => None,
        }
    });
    Some(usage::UsageWindow {
        used_percent: pct.round().clamp(0.0, 100.0) as u8,
        window_minutes,
        resets_at,
        reset_description: words,
    })
}

/// One Claude OAuth answer as the reading every road keeps — the selected
/// account's gauge and every other account's own read alike (astra R6).
///
/// A figure outside 0–100 is no reading at all: the status bar clamps what it
/// shows ([`oauth_usage_window`]), and a clamped figure is not a number an
/// account may be chosen, or a pane moved, by. Such a read is `invalid`, its
/// windows are left out, and the switch table and the wall witness both call
/// the account unknown.
pub(super) fn claude_oauth_reading(
    read: usage_oauth::OauthUsage,
    whose: Option<String>,
) -> usage::ProviderUsage {
    if [&read.session, &read.weekly, &read.fable_weekly]
        .into_iter()
        .flatten()
        .any(|window| !(0.0..=100.0).contains(&window.used_percent))
    {
        return claude_reading_failed(
            ACCOUNT_READING_INVALID,
            "사용량 수치가 0–100 밖으로 왔습니다 — 이 읽기로는 계정을 고르지 않습니다".to_string(),
            None,
            None,
            whose,
        );
    }
    usage::ProviderUsage {
        provider: "claude".to_string(),
        session: read.session.map(oauth_usage_window),
        weekly: read.weekly.map(oauth_usage_window),
        fable_weekly: read.fable_weekly.map(oauth_usage_window),
        monthly: None,
        buckets: None,
        updated_at: epoch_ms_now(),
        error: None,
        status: "ok".to_string(),
        failure_kind: None,
        retry_at_ms: None,
        plan_type: None,
        reset_credits: None,
        account: whose,
    }
}

/// A Claude read that produced no figures, and why.
pub(super) fn claude_reading_failed(
    status: &str,
    error: String,
    kind: Option<zerocode_core::usage_limit::FailureKind>,
    retry_at_ms: Option<i64>,
    whose: Option<String>,
) -> usage::ProviderUsage {
    usage::ProviderUsage {
        provider: "claude".to_string(),
        session: None,
        weekly: None,
        fable_weekly: None,
        monthly: None,
        buckets: None,
        updated_at: epoch_ms_now(),
        error: Some(error),
        status: status.to_string(),
        failure_kind: kind,
        retry_at_ms,
        plan_type: None,
        reset_credits: None,
        account: whose,
    }
}

/// An OAuth window in the panel's own dress. No reset words: the API hands a
/// timestamp, and the window's face renders a countdown from it directly.
pub(super) fn oauth_usage_window(window: usage_oauth::OauthWindow) -> usage::UsageWindow {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    usage::UsageWindow {
        used_percent: window.used_percent.round().clamp(0.0, 100.0) as u8,
        window_minutes: window.window_minutes,
        resets_at: window.resets_at,
        reset_description: None,
    }
}

/// The `PATH` a hidden usage probe hands its CLI: the list a launch resolves
/// the same name against ([`shell_path::launch_path`]), so a probe and a
/// launch cannot disagree about whether an agent is on this machine.
///
/// A window opened from the Dock or Finder inherits launchd's
/// `/usr/bin:/bin:/usr/sbin:/sbin`, where no agent installer writes. Launches
/// never noticed — `hooks::pty_env` hands every pane the shell's hydrated
/// `PATH` — but both scans spawned their CLI with `TERM` and the account and
/// nothing else, so the name was looked up on launchd's list. On 2026-09-17
/// every OAuth read that fell through to the terminal left the status bar,
/// the summons quota gate and the quota wall's provider witness without a
/// Claude figure (`No viable candidates found in PATH
/// "/usr/bin:/bin:/usr/sbin:/sbin"`), while workers in the same window
/// started `claude` without trouble.
///
/// It waits for the shell's answer, which a launch must not: a probe runs on
/// its own thread and already waits up to [`usage::SCAN_TIMEOUT`] on a
/// screen, and the first scan after boot can otherwise read the list before
/// hydration lands. And the child is handed the list, not only looked up on
/// it — an npm install is a `#!/usr/bin/env node` script, and `env` searches
/// the child's own `PATH`.
pub(super) fn probe_path_env() -> Option<(String, String)> {
    let _ = shell_path::hydrate(false);
    let path = shell_path::launch_path()?.into_string().ok()?;
    Some(("PATH".to_string(), path))
}

/// The selected account's outside doors (t-7538, astra R6-1): its store's
/// preparation, the login a read's environment leads to, and the endpoint
/// — handed in so the suite stands fakes where the keychain and the server
/// are, and can meet a read between its look and its login.
pub(super) trait SelectedDoors {
    fn prepare(
        &self,
        config_root: &Path,
        account: &zerocode_core::ClaudeAccount,
    ) -> Result<(), String>;
    fn login(&self, env: &[(String, String)]) -> Option<(String, accounts::LoginFrom)>;
    fn ask(
        &self,
        login: Option<&str>,
        now_ms: i64,
    ) -> Result<usage_oauth::OauthUsage, usage_http::Failure>;
}

/// The window's own doors: the store's preparation, the one login walk,
/// and the endpoint the CLI itself reads.
pub(super) struct LiveSelected;

impl SelectedDoors for LiveSelected {
    fn prepare(
        &self,
        config_root: &Path,
        account: &zerocode_core::ClaudeAccount,
    ) -> Result<(), String> {
        accounts::prepare_store(config_root, account)
    }

    fn login(&self, env: &[(String, String)]) -> Option<(String, accounts::LoginFrom)> {
        accounts::usage_login(env)
    }

    fn ask(
        &self,
        login: Option<&str>,
        now_ms: i64,
    ) -> Result<usage_oauth::OauthUsage, usage_http::Failure> {
        usage_oauth::claude(login, now_ms)
    }
}

/// What the selected account's read brought back, and the row it is the
/// reading of: `None` when it ran as no managed account, or when the login
/// it used could not be shown to be the row's (astra R6-1).
pub(super) struct SelectedScan {
    pub(super) scanned: Scanned,
    pub(super) as_account: Option<zerocode_core::ClaudeAccount>,
}

/// The status bar's read of the selected account, and its landing as that
/// account's own reading — only as the row the read provably ran as
/// (t-7538, astra R6-1). The one road `claude_usage` runs off its thread.
pub(super) fn read_selected_claude_usage(
    config_root: &Path,
    readings_root: &Path,
    doors: &dyn SelectedDoors,
) -> Scanned {
    let read = scan_claude_usage_now(config_root, doors);
    land_claude_usage_as(
        config_root,
        readings_root,
        read.as_account.as_ref(),
        &read.scanned.usage,
    );
    read.scanned
}

/// Why a read of the selected account is nobody's number: the login it
/// used was not shown to be the row's — the selection or the runtime home
/// moved under it (astra R6-1).
const UNPROVEN_LOGIN: &str =
    "읽는 사이 계정이 바뀌어 이 수치가 선택된 계정의 것인지 확인하지 못했습니다 — 다시 읽습니다";

/// Read the selected account's plan usage — the OAuth road, then the
/// hidden terminal. Blocking — always called from its own thread.
///
/// As ONE look at the selection (astra R6-1): the row whose reading this
/// is and the environment the read runs in come out of the same read of
/// the store ([`accounts::look_at_selected`]), and the answer is the row's
/// only while the login the read used is shown to be the row's; otherwise
/// it is nobody's number, and says so.
pub(super) fn scan_claude_usage_now(config_root: &Path, doors: &dyn SelectedDoors) -> SelectedScan {
    let look = accounts::look_at_selected(config_root);
    let row = look.whose().cloned();
    let whose = row.as_ref().map(|row| row.id.clone());
    let failed = |status: &str, error: String| usage::ProviderUsage {
        provider: "claude".to_string(),
        session: None,
        weekly: None,
        fable_weekly: None,
        monthly: None,
        buckets: None,
        updated_at: epoch_ms_now(),
        error: Some(error),
        status: status.to_string(),
        failure_kind: None,
        retry_at_ms: None,
        plan_type: None,
        reset_credits: None,
        account: whose.clone(),
    };
    // How the read ends: filed under the row when what it read is the row's
    // own (`owned`), and otherwise nobody's.
    let ended = |usage: usage::ProviderUsage, road: UsageRoad, owned: bool| match &row {
        Some(row) if owned => SelectedScan {
            scanned: Scanned { usage, road },
            as_account: Some(row.clone()),
        },
        Some(_) => SelectedScan {
            scanned: Scanned {
                usage: claude_reading_failed(
                    "error",
                    UNPROVEN_LOGIN.to_string(),
                    None,
                    None,
                    whose.clone(),
                ),
                road,
            },
            as_account: None,
        },
        None => SelectedScan {
            scanned: Scanned { usage, road },
            as_account: None,
        },
    };
    // The OAuth road FIRST — one round trip against the endpoint the CLI
    // itself reads, exactly Orca's order (claude-fetcher.ts:46; the hidden
    // terminal below is its fallback, not its peer). This is what ends the
    // twenty-five-second waits the map filed under P0-11. Asked with the
    // login the SELECTED account's CLI is using, out of the same reading
    // environment the terminal road below is handed — and out of the store
    // that CLI refreshes, not the copy this window wrote at the last switch,
    // which had expired and answered 401 on every read (t-6583). A store
    // that cannot be prepared is a fact about the row's own store.
    if let Some(selected) = &look.row
        && let Err(error) = doors.prepare(config_root, selected)
    {
        return ended(failed("error", error), UsageRoad::Local, true);
    }
    let login = doors.login(&look.env);
    let from = login.as_ref().map(|(_, from)| *from);
    // Whose login this is, asked as soon as it is read — before the
    // endpoint answers, however long that takes. No login found through
    // the row's own environment is the row's own answer.
    let owned = from.is_none_or(|from| look.login_is_its(config_root, from));
    let asked = doors.ask(
        login.as_ref().map(|(document, _)| document.as_str()),
        epoch_ms_now(),
    );
    // An auth or limit answer from the API IS the user-visible answer. Walking
    // the terminal road after it spawns Claude Code, waits up to twenty-five
    // seconds, and is told the same thing (`claude-oauth-usage-error.ts:19-21`).
    if let Err(failure) = &asked
        && failure.skip_cli_fallback
    {
        return ended(
            usage::ProviderUsage {
                provider: "claude".to_string(),
                session: None,
                weekly: None,
                fable_weekly: None,
                monthly: None,
                buckets: None,
                updated_at: epoch_ms_now(),
                error: Some(failure.message.clone()),
                status: "error".to_string(),
                failure_kind: Some(failure.recovery.kind),
                retry_at_ms: failure.retry_at_ms,
                plan_type: None,
                reset_credits: None,
                account: whose.clone(),
            },
            UsageRoad::Oauth { login: from },
            owned,
        );
    }
    let oauth = match asked {
        // The same reading the per-account road keeps, under the same
        // range rule (astra R6): the selected account's number is chosen by
        // and walled by exactly like any other account's.
        Ok(read) => {
            return ended(
                claude_oauth_reading(read, whose.clone()),
                UsageRoad::Oauth { login: from },
                owned,
            );
        }
        Err(failure) => failure.recovery.kind,
    };
    // Everything below is the slow road, and the line it leaves says what the
    // fast one failed of — the only way to tell "no login on file" from "the
    // network was down" after the fact.
    let road = UsageRoad::Terminal { oauth: Some(oauth) };
    // Spawned in the home directory, deliberately not the checkout: the scan
    // must not trip a project trust prompt it then has to answer.
    let home = crate::person_home::person_home();
    // And as the SELECTED account. This scan is the number the status bar
    // shows, so a scan that ignores the picker is a picker that visibly does
    // nothing — which is exactly how it was reported ("계정 체인지를 해도
    // 체인지 안 되는 거 같아"): terminals had followed the switch since the
    // last fix, and the one figure on screen had not. Orca reads usage per
    // account for the same reason (`fetchManagedUsagePanelSupplement` runs its
    // pty under `envPatch: { CLAUDE_CONFIG_DIR }` with `stripAuthEnv`,
    // out/main/index.js:209490-209516).
    let mut env = vec![("TERM".to_string(), "xterm-256color".to_string())];
    env.extend(look.env.iter().cloned());
    env.extend(probe_path_env());
    let mut pty = match PtyLane::spawn(
        "claude",
        &[],
        home.as_deref(),
        &env,
        PROBE_PTY_ROWS,
        PROBE_PTY_COLS,
    ) {
        Ok(pty) => pty,
        Err(error) => {
            // Nothing ran: a fact about this machine, not about a login.
            return ended(
                failed(
                    "unavailable",
                    format!("claude를 시작하지 못했습니다: {error}"),
                ),
                road,
                true,
            );
        }
    };
    let started = Instant::now();
    let mut asked = false;
    let mut nudged_at = Instant::now();
    let mut settle_at: Option<Instant> = None;
    let mut saw_slow_tabs = false;
    let screen = loop {
        std::thread::sleep(usage::SCAN_PUMP);
        let pumped = pty.pump();
        let text = pty.terminal().grid().visible_text();
        if usage::wants_trust_answer(&text) {
            let _ = pty.write_input(b"y\r");
        }
        if !asked && started.elapsed() >= usage::STARTUP_DELAY {
            let _ = pty.write_input(b"/usage\r");
            asked = true;
            nudged_at = Instant::now();
        }
        if asked {
            // A section heading settles fast; the 2.1 tabs screen renders
            // slowly and gets the longer settle. Whichever deadline is
            // earlier wins, exactly as Orca's two timers race.
            if usage::shows_a_usage_section(&text) {
                let deadline = Instant::now() + usage::SETTLE_AFTER_STOP;
                settle_at = Some(settle_at.map_or(deadline, |held| held.min(deadline)));
            } else if !saw_slow_tabs && usage::shows_slow_usage_tabs(&text) {
                saw_slow_tabs = true;
                settle_at = Some(Instant::now() + usage::SETTLE_AFTER_TABS);
            }
            if settle_at.is_none() && nudged_at.elapsed() >= usage::NUDGE_EVERY {
                let _ = pty.write_input(b"\r");
                nudged_at = Instant::now();
            }
        }
        if let Some(at) = settle_at
            && Instant::now() >= at
        {
            break text;
        }
        if pumped.ended || started.elapsed() >= usage::SCAN_TIMEOUT {
            break text;
        }
    };
    let _ = pty.kill();
    // The CLI ran in the runtime home: its screen is the row's only while
    // the home held the row's login the whole time it ran.
    let owned = look.home_is_its(config_root);
    let parsed = usage::parse_usage_screen(&screen);
    let session = usage_window_from(parsed.session, usage::SESSION_WINDOW_MINUTES);
    let weekly = usage_window_from(parsed.weekly, usage::WEEKLY_WINDOW_MINUTES);
    let fable_weekly = usage_window_from(parsed.fable_weekly, usage::WEEKLY_WINDOW_MINUTES);
    if session.is_none() && weekly.is_none() && fable_weekly.is_none() {
        let low = screen.to_lowercase();
        let error = if low.contains("rate limited") {
            "지금은 사용량 조회가 제한되어 있습니다".to_string()
        } else if low.contains("failed to load usage data") {
            "지금은 사용량을 불러올 수 없습니다".to_string()
        } else if saw_slow_tabs {
            "이 Claude CLI에서는 플랜 사용량을 읽을 수 없습니다".to_string()
        } else if usage::shows_signed_out(&screen) {
            // Not a failed scan — a fact about the chosen account. The screen
            // the person would see in a terminal is the screen we just read,
            // so say what it says rather than blaming the renderer. Carried
            // as its OWN status because the account list reads it: a row that
            // can name somebody may still have a token that has died, and the
            // directory alone cannot tell the two apart (1-g15).
            // The road out is the one this window already built. 1-g15 exists
            // because 지우기 + 계정 추가 throws away the directory, its
            // settings and its place in the list for what is only a dead
            // credential — and the row this very status marks is the row that
            // carries 「다시 로그인」 (`account_relogin`, ui/shell.js). Naming
            // the discarding road here sent people down the one that slice was
            // written to close.
            return ended(
                failed(
                    usage::SIGNED_OUT_STATUS,
                    "이 계정은 로그인되어 있지 않습니다 — 설정에서 다시 로그인하세요".to_string(),
                ),
                road,
                owned,
            );
        } else {
            "/usage 화면이 렌더되지 않았습니다".to_string()
        };
        return ended(failed("error", error), road, owned);
    }
    ended(
        usage::ProviderUsage {
            provider: "claude".to_string(),
            session,
            weekly,
            fable_weekly,
            monthly: None,
            buckets: None,
            updated_at: epoch_ms_now(),
            error: None,
            status: "ok".to_string(),
            failure_kind: None,
            retry_at_ms: None,
            plan_type: None,
            reset_credits: None,
            account: whose.clone(),
        },
        road,
        owned,
    )
}

/// Read Codex's `/status` the way Orca does — a hidden terminal, the command
/// typed, the two limit lines parsed.
///
/// Deliberately the PTY road and not the other two. Orca has three
/// (`fetchCodexRateLimits`, out/main/index.js:210593): a JSON-RPC session
/// against the Codex app-server, a WSL backend, and this. The RPC road is a
/// protocol this window has not measured, and a client written from a guess
/// against somebody's account is worse than a screen read slowly. The screen is
/// the same one the person can open themselves, which also makes a wrong figure
/// something they can check.
pub(super) fn scan_codex_usage_now(config_root: &Path) -> Scanned {
    let whose = active_codex_account_id(config_root);
    let done = |status: &str, error: Option<String>, session, weekly| usage::ProviderUsage {
        provider: "codex".to_string(),
        session,
        weekly,
        fable_weekly: None,
        monthly: None,
        buckets: None,
        updated_at: epoch_ms_now(),
        error,
        status: status.to_string(),
        failure_kind: None,
        retry_at_ms: None,
        plan_type: None,
        reset_credits: None,
        account: whose.clone(),
    };
    // Signed in first, and answered as its own STATUS rather than as a failed
    // scan (Orca's `probeCodexAuthPresence`, :210596). "There is nothing to
    // read" and "this could not be read" look identical in a status bar and
    // mean opposite things to the person deciding whether to report a bug.
    let home = codex_accounts::active_home(config_root)
        .or_else(|| crate::person_home::person_home().map(|home| home.join(".codex")));
    if !home
        .as_deref()
        .is_some_and(|home| home.join(zerocode_core::codex_account::AUTH_FILE).exists())
    {
        return Scanned {
            usage: done(
                usage::SIGNED_OUT_STATUS,
                Some("Codex에 로그인되어 있지 않습니다".to_string()),
                None,
                None,
            ),
            road: UsageRoad::Local,
        };
    }
    // The backend road FIRST, with the login just proven on disk — Codex's
    // own endpoint, one round trip (codex-fetcher.ts:544; Orca keeps the
    // terminal as the fallback, and so does this). The update-prompt
    // incident below cannot happen on a road that spawns nothing.
    let asked = home
        .as_deref()
        .map(|home| usage_oauth::codex(home, epoch_ms_now()));
    // Same rule as the Claude road above: the endpoint already answered.
    if let Some(Err(failure)) = &asked
        && failure.skip_cli_fallback
    {
        return Scanned {
            usage: usage::ProviderUsage {
                failure_kind: Some(failure.recovery.kind),
                retry_at_ms: failure.retry_at_ms,
                ..done("error", Some(failure.message.clone()), None, None)
            },
            road: UsageRoad::Oauth {
                login: Some(accounts::LoginFrom::File),
            },
        };
    }
    let oauth = match asked {
        Some(Ok(read)) => {
            // The two facts only this road can know. The terminal road below
            // reads a screen that prints percentages and nothing else, so a
            // fallback answer carries no plan and no credits — which is why
            // they are set HERE and not in `done`.
            return Scanned {
                usage: usage::ProviderUsage {
                    plan_type: read.plan_type,
                    reset_credits: read.reset_credits,
                    ..done(
                        "ok",
                        None,
                        read.session.map(oauth_usage_window),
                        read.weekly.map(oauth_usage_window),
                    )
                },
                road: UsageRoad::Oauth {
                    login: Some(accounts::LoginFrom::File),
                },
            };
        }
        Some(Err(failure)) => Some(failure.recovery.kind),
        None => None,
    };
    let road = UsageRoad::Terminal { oauth };
    let mut env = vec![("TERM".to_string(), "xterm-256color".to_string())];
    env.extend(codex_accounts::launch_env(config_root));
    env.extend(probe_path_env());
    // In the home directory rather than the checkout, for the same reason the
    // Claude scan is: a scan must not trip a project trust prompt it then has
    // to answer.
    let cwd = crate::person_home::person_home();
    let mut pty = match PtyLane::spawn(
        "codex",
        &[],
        cwd.as_deref(),
        &env,
        PROBE_PTY_ROWS,
        PROBE_PTY_COLS,
    ) {
        Ok(pty) => pty,
        Err(error) => {
            return Scanned {
                usage: done(
                    "unavailable",
                    Some(format!("codex를 시작하지 못했습니다: {error}")),
                    None,
                    None,
                ),
                road,
            };
        }
    };
    let started = Instant::now();
    let mut asked_at: Option<Instant> = None;
    let mut asks = 0u32;
    let mut settle_at: Option<Instant> = None;
    // A question this window did not ask, and must not answer. See below.
    let mut interrupted = false;
    let screen = loop {
        std::thread::sleep(usage::SCAN_PUMP);
        let pumped = pty.pump();
        let text = pty.terminal().grid().visible_text();
        // **This scan never presses Enter at a screen it did not put there.**
        //
        // Learned the hard way, on the machine this was built on: `codex` opens
        // with an "Update available — 1. Update now" prompt whose DEFAULT is the
        // update, and a probe that nudged with a bare `\r` ran
        // `npm install -g @openai/codex` on somebody's machine without being
        // asked. A hidden terminal that answers arbitrary questions is a hidden
        // terminal that can do anything the CLI's default action is — and the
        // reason to read a plan figure is never worth that.
        //
        // So the scan gives up instead. The panel says the CLI is asking
        // something, which is a sentence a person can act on, and the terminal
        // they open themselves is where they should be answering it.

        if usage::shows_a_question(&text) {
            interrupted = true;
            break text;
        }
        let ready = asked_at.is_none_or(|at| at.elapsed() >= usage::NUDGE_EVERY);
        if started.elapsed() >= usage::STARTUP_DELAY && settle_at.is_none() && ready && asks < 3 {
            // The command and the Enter apart, as Orca sends them (:210446): a
            // composer still mounting swallows a line that arrives with its
            // newline already attached. Re-sent as the PAIR rather than nudged
            // with a lone newline — on this machine the composer is not ready
            // for twelve seconds while MCP servers start, and the first ask is
            // simply lost.
            let _ = pty.write_input(b"/status");
            std::thread::sleep(usage::SCAN_PUMP);
            let _ = pty.write_input(b"\r");
            asked_at = Some(Instant::now());
            asks += 1;
        }
        let read = usage::parse_codex_status(&text);
        if read.session.is_some() || read.weekly.is_some() {
            let deadline = Instant::now() + usage::SETTLE_AFTER_STOP;
            settle_at = Some(settle_at.map_or(deadline, |held| held.min(deadline)));
        }
        if let Some(at) = settle_at
            && Instant::now() >= at
        {
            break text;
        }
        if pumped.ended || started.elapsed() >= usage::SCAN_TIMEOUT {
            break text;
        }
    };
    let _ = pty.kill();
    if interrupted {
        return Scanned {
            usage: done(
                "unavailable",
                Some("codex가 무언가 묻고 있습니다 — 터미널에서 직접 열어 답해주세요".to_string()),
                None,
                None,
            ),
            road,
        };
    }
    let parsed = usage::parse_codex_status(&screen);
    let session = usage_window_from(parsed.session, usage::SESSION_WINDOW_MINUTES);
    let weekly = usage_window_from(parsed.weekly, usage::WEEKLY_WINDOW_MINUTES);
    if session.is_none() && weekly.is_none() {
        return Scanned {
            usage: done(
                if usage::shows_codex_signed_out(&screen) {
                    usage::SIGNED_OUT_STATUS
                } else {
                    "error"
                },
                Some(if usage::shows_codex_signed_out(&screen) {
                    "Codex에 로그인되어 있지 않습니다".to_string()
                } else {
                    "/status 화면이 렌더되지 않았습니다".to_string()
                }),
                None,
                None,
            ),
            road,
        };
    }
    Scanned {
        usage: done("ok", None, session, weekly),
        road,
    }
}

/// Which Codex account a scan would run as, or `None` for the machine's own.
pub(super) fn active_codex_account_id(config_root: &Path) -> Option<String> {
    let store = codex_accounts::read_store(config_root);
    zerocode_core::codex_account::active_account(&store.accounts, &store.selection)
        .filter(|account| codex_accounts::signed_in(Path::new(&account.home_dir)))
        .map(|account| account.id.clone())
}

/// Which account a scan would run as.
///
/// The launch directory is intentionally the same for every account now, so
/// identity comes from the selection and its readable account store rather
/// than trying to reverse-map that shared runtime path.
pub(super) fn active_claude_account_id(config_root: &Path) -> Option<String> {
    active_claude_account(config_root).map(|account| account.id)
}

/// The row [`active_claude_account_id`] names — the whole row, so a read can
/// say later which login it ran as.
pub(super) fn active_claude_account(config_root: &Path) -> Option<zerocode_core::ClaudeAccount> {
    let store = accounts::read_store(config_root);
    zerocode_core::active_account(&store.accounts, &store.selection)
        .filter(|account| accounts::signed_in(Path::new(&account.config_dir)))
        .cloned()
}

/// Write down which managed Claude login a pane was launched as, read off
/// the environment the launch really got (t-7538): the account row and the
/// login it named at that moment. Every agent launch road calls this beside
/// its `agent_terms` write; a launch that names no managed store leaves no
/// row, which is "unknown", not "the selected one".
pub(super) fn note_pane_account(state: &AppState, term: TermId, env: &[(String, String)]) {
    match accounts::account_row_of_env(state.config_root(), env) {
        Some(account) => {
            state.pane_accounts().insert(
                term,
                crate::agent_teams::PaneLogin {
                    login: claude_login_key(&account),
                    account: account.id,
                },
            );
        }
        None => {
            state.pane_accounts().remove(&term);
        }
    }
    crate::live_account_switch::note_launched_pane_account(state, term, env);
}

/// The account environment a launch of `agent` gets.
///
/// The one door every named launch goes through, so an agent that grows an
/// account mechanism is wired into resume, launch, automation and the send
/// targets by adding it HERE rather than by finding five call sites. Each
/// module answers only for its own agent and returns nothing for the others,
/// which is why they can simply be stacked.
pub(super) fn account_env_for(
    config_root: &Path,
    agent: &str,
) -> Result<Vec<(String, String)>, String> {
    use zerocode_core::account::{Provider, providers_for};

    let mut env = Vec::new();
    for provider in providers_for(agent) {
        match provider {
            Provider::Anthropic => env.extend(accounts::launch_env_for(config_root, agent)?),
            Provider::OpenAi => env.extend(codex_accounts::launch_env(config_root)),
        }
    }
    Ok(env)
}

/// The variables [`account_env_for`] gives a launch of `agent`, computed
/// and nothing else (t-76759): no login is put into a home, no setting is
/// carried, and a signed-out account does not refuse. For a LOOK that must
/// see what a pane sees — the window's own `zo models` read — and for a test
/// that must not touch the person's homes.
pub(crate) fn account_vars_for(config_root: &Path, agent: &str) -> Vec<(String, String)> {
    use zerocode_core::account::{Provider, providers_for};

    let mut env = Vec::new();
    for provider in providers_for(agent) {
        match provider {
            Provider::Anthropic => env.extend(accounts::reading_env_for(config_root, agent)),
            Provider::OpenAi => env.extend(codex_accounts::reading_env(config_root)),
        }
    }
    env
}

/// Every agent's chosen account at once.
///
/// For a PLAIN shell, which is not a launch of anything and could be a launch
/// of everything: a person types `claude` in it on Monday and `codex` on
/// Tuesday, and both have to be the account the picker names. This is the same
/// argument that put the Claude account in `spawn_shell` in the first place,
/// carried to the second agent that has accounts.
/// The file a worktree's history directory keeps its own name in.
pub(super) const HISTORY_RECORD: &str = "meta.json";

/// What a worktree's history directory remembers about itself.
///
/// `worktree` so a later sweep can say which checkout a directory belongs to
/// without inverting a hash. `fish_data_dir` is the load-bearing one: fish
/// keeps its history in the person's OWN data dir, so this is the only thing
/// that will ever be able to find that file again — the directory this record
/// sits in holds no fish history at all.
///
/// The session NAME is deliberately absent. It is a pure function of the
/// worktree, so writing it down would only create a second answer that could
/// disagree with the first — and a record on disk is not a thing a removal
/// should be steered by.
///
/// No timestamp, because nothing reads one. A sweep asks whether the worktree
/// still exists, which is a question about the worktree and not about an age.
#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct HistoryRecord {
    pub(super) worktree: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) fish_data_dir: Option<String>,
}

/// Take a worktree's shell history away with the worktree.
///
/// Orca does the same thing through a tombstone
/// (`main/terminal-history-deletion.ts:206`): it renames the tree aside and
/// removes it asynchronously, because a directory's name is derived from the
/// worktree's PATH and a worktree recreated at that path can own the directory
/// again before an async removal lands. We are already on the blocking road
/// that just removed the worktree, and the tree is two small files, so the
/// removal happens here and there is no window to lose that race in. If this
/// ever moves off that road, the tombstone comes back with it.
///
/// fish is dealt with first, because its history is the one file NOT in the
/// directory about to go: fish keeps history in the person's own data dir under
/// a name of ours. Two directories are tried — the one recorded at spawn and
/// this process's own — because the two disagree exactly when our environment
/// differs from the PTY's, which is why it was worth recording.
///
/// The session name is DERIVED here rather than read back, so a record somebody
/// edited cannot point this at a file it does not own. Orca re-derives it for
/// the same reason.
pub(super) fn forget_worktree_history(data_root: &Path, worktree_id: &str) {
    use zerocode_core::shell_history as history;

    let dir = history::history_dir(data_root, worktree_id);
    let named =
        history::fish_history_file(&history::fish_session(&history::worktree_hash(worktree_id)));
    let look = |name: &str| std::env::var(name).ok();
    // Absolute, and fish's OWN directory. The name of the file is derived, so a
    // record somebody edited cannot choose that — but it could still choose
    // WHERE we look, and this is the shape `fish_data_dir` is the only writer
    // of. (The original has this hole; ours is narrower, not closed: a person
    // who can write our record can already write our data root.)
    let recorded = read_history_record(&dir)
        .and_then(|held| held.fish_data_dir)
        .map(PathBuf::from)
        .filter(|at| at.is_absolute() && at.file_name() == Some(std::ffi::OsStr::new("fish")));
    for at in [recorded, history::fish_data_dir(&look)]
        .into_iter()
        .flatten()
    {
        remove_plain_file(&at.join(&named));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// What a worktree's history directory says about itself, or nothing.
pub(super) fn read_history_record(dir: &Path) -> Option<HistoryRecord> {
    serde_json::from_slice(&std::fs::read(dir.join(HISTORY_RECORD)).ok()?).ok()
}

/// Remove one file, refusing anything that is not a regular file.
///
/// A symlink here would take the removal out of the directory it was aimed at,
/// and that directory is the person's own fish data dir — full of other tools'
/// files, and not ours to be careless in.
pub(super) fn remove_plain_file(at: &Path) {
    if std::fs::symlink_metadata(at).is_ok_and(|held| held.is_file()) {
        let _ = std::fs::remove_file(at);
    }
}

/// The environment that puts a shell's history in its worktree's own file.
///
/// Every checkout is different work, and one history file for all of them
/// buries the command you want under four other worktrees' — and keeps
/// answering `Ctrl-R` with a checkout deleted last week. Orca gives each
/// worktree its own (`main/terminal-history.ts:179`).
///
/// One door, asked with the program each spawn is about to run, because the
/// answer is the program's: a configured terminal command that happens to be
/// `bash` gets the same isolation as a shell candidate, and one that is not a
/// shell we know gets nothing. Every rule lives in
/// [`zerocode_core::shell_history`] — this side only does what can fail.
///
/// A directory we cannot make is not a terminal we refuse to open: history
/// falls back to the shell's own, which is where it was before this existed.
/// The path is handed out only after the directory is there, because a
/// `HISTFILE` pointing at nothing is a shell that silently remembers nothing.
pub(super) fn worktree_history_env(
    data_root: &Path,
    worktree: &Path,
    program: &str,
) -> Vec<(String, String)> {
    use zerocode_core::shell_history as history;

    let shell = history::shell_of(program);
    let worktree_id = worktree.to_string_lossy();
    let dir = history::history_dir(data_root, &worktree_id);
    let look = |name: &str| std::env::var(name).ok();
    // Two mechanisms, because the shells do not agree. bash and fish each read
    // a variable; zsh has a config file that destroys the one it would read, so
    // it is pointed at a `ZDOTDIR` of ours instead — see `zsh_wrapper`.
    let env = match shell {
        history::Shell::Zsh => zsh_wrapper::wrapper_dir(data_root)
            .map(|wrapper| history::zsh_history_env(wrapper, &dir, &look))
            .unwrap_or_default(),
        _ => history::history_env(&dir, &history::worktree_hash(&worktree_id), shell, &look),
    };
    if env.is_empty() {
        return env;
    }
    if durable_file::ensure_private_directory(&dir).is_err() {
        return Vec::new();
    }
    remember_history_dir(&dir, &worktree_id, shell, &look);
    env
}

/// Write the record beside a worktree's history, when it is not already right.
///
/// Rewritten only on a change: a pane opening is not news, and every terminal
/// tab would otherwise cost a write. Failing to record is not failing to open
/// a terminal — it costs a later sweep its attribution and nothing else.
pub(super) fn remember_history_dir(
    dir: &Path,
    worktree_id: &str,
    shell: zerocode_core::shell_history::Shell,
    look: &impl Fn(&str) -> Option<String>,
) {
    use zerocode_core::shell_history as history;

    // Carried forward on a spawn that is not fish's. Writing `None` there
    // erased the only thing that can ever find that file again: open bash once
    // in a worktree where fish had run, and the fish history became
    // undeletable — worse when the two runs saw different data directories,
    // because then the recorded one was the only true answer. The original
    // preserves it for the same reason (`terminal-history.ts:93-101`).
    let held = read_history_record(dir);
    let record = HistoryRecord {
        worktree: worktree_id.to_string(),
        fish_data_dir: if shell == history::Shell::Fish {
            history::fish_data_dir(look).map(|at| at.to_string_lossy().into_owned())
        } else {
            held.as_ref().and_then(|held| held.fish_data_dir.clone())
        },
    };
    if held.is_some_and(|held| held == record) {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(&record) else {
        return;
    };
    let _ = durable_file::replace_bytes(&dir.join(HISTORY_RECORD), &bytes);
}

pub(super) fn shell_account_env(config_root: &Path) -> Result<Vec<(String, String)>, String> {
    // A plain shell is the repair road as well as a future agent launcher. It
    // names the selected runtime homes but never refuses to open because one
    // is signed out; the provider's own login command can run in this shell.
    // Named agent launches remain strict through `account_env_for` above.
    let mut env = accounts::reading_env_for(config_root, "claude");
    if let Some((_, dir)) = env
        .iter()
        .find(|(key, _)| key == zerocode_core::account::SECURE_STORAGE_CONFIG_DIR_VAR)
    {
        // A typed `claude` will read this store too. Missing login files remain
        // a valid repair shell; a failed file-era migration must be reported.
        accounts::seed_scoped_keychain(Path::new(dir))?;
    }
    env.extend(codex_accounts::launch_env(config_root));
    Ok(env)
}

#[derive(Serialize)]
pub(super) struct UsageReport {
    pub(super) usage: Option<usage::ProviderUsage>,
    pub(super) fetching: bool,
}

/// The plan snapshot, and — when it is old enough or somebody insists — a
/// fresh scan kicked off behind it.
///
/// Never blocks on the terminal: the command answers with what is known and
/// `fetching: true`, and the window asks again. A scan is never repeated
/// within [`usage::MIN_REFETCH`] unless forced, and two scans never run at
/// once whatever the timing of the asks.
/// How many times in a row a provider's scan has failed, and when it was last
/// attempted.
///
/// Two facts a snapshot cannot carry. `updated_at` is the FIGURES' timestamp,
/// and after a failure those figures are the previous read's — see
/// [`usage_through_failure`] — so a retry measured from it would hammer a
/// provider for as long as its last good numbers stood.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct FailureRun {
    pub(super) streak: u32,
    pub(super) attempted_at: i64,
}

/// The run of failures per provider id. One map rather than a static beside
/// each cache: the providers differ in where their figures come from and in
/// nothing else about this.
pub(super) fn usage_failure_runs() -> &'static Mutex<HashMap<String, FailureRun>> {
    static RUNS: std::sync::OnceLock<Mutex<HashMap<String, FailureRun>>> =
        std::sync::OnceLock::new();
    RUNS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Note what a finished scan was, for the next one's sake.
///
/// The streak resets on anything that is not an error — Orca resets on `ok`
/// AND on `unavailable` (`service.ts:1565-1566`), because an unconfigured
/// provider is an answer and not a failure to back off from.
pub(super) fn note_usage_attempt(provider: &str, status: &str, now_ms: i64) {
    let mut runs = usage_failure_runs()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let run = runs.entry(provider.to_string()).or_default();
    run.attempted_at = now_ms;
    run.streak = if status == "error" {
        run.streak
            .saturating_add(1)
            .min(zerocode_core::usage_limit::MAX_ACTIVE_FAILURE_STREAK)
    } else {
        0
    };
}

/// Whether a scan should be skipped — the one gate all three providers ask
/// before spending a round trip.
///
/// Three reasons to hold, and `force` answers past all of them because a
/// person pressing refresh is not an automated poll (Orca gates only the
/// automated road, `service.ts:1459-1461`):
///
/// - the figures are younger than [`usage::MIN_REFETCH`];
/// - the last read failed and the SERVER named a time to come back at;
/// - it failed and named none, so the streak's own backoff applies —
///   thirty seconds doubling to the poll cadence
///   (`zerocode_core::usage_limit::failure_backoff_ms`).
///
/// Without the last two, a provider that answered 429 was asked again on the
/// ordinary cadence forever, which is how a rate limit is kept alive.
pub(super) fn usage_scan_holds(
    held: Option<&usage::ProviderUsage>,
    force: bool,
    now_ms: i64,
) -> bool {
    let key = held
        .map(|snapshot| snapshot.provider.clone())
        .unwrap_or_default();
    usage_scan_holds_for(held, &key, force, now_ms)
}

/// The same gate, with the backoff streak read under `key` — the provider
/// for a provider gauge, `claude:<account>` for one account's own read
/// (t-7538), so two logins' failures are two streaks.
pub(super) fn usage_scan_holds_for(
    held: Option<&usage::ProviderUsage>,
    key: &str,
    force: bool,
    now_ms: i64,
) -> bool {
    if force {
        return false;
    }
    let Some(snapshot) = held else {
        return false;
    };
    // A refusal waits for a person. The ordinary poll would send the same
    // questions again every floor, to a server that has already answered them.
    if snapshot.status == "refused" {
        return true;
    }
    if now_ms - snapshot.updated_at < usage::MIN_REFETCH.as_millis() as i64 {
        return true;
    }
    if snapshot.status != "error" {
        return false;
    }
    if snapshot.retry_at_ms.is_some_and(|at| at > now_ms) {
        return true;
    }
    let run = usage_failure_runs()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(key)
        .copied()
        .unwrap_or_default();
    if run.streak == 0 {
        return false;
    }
    now_ms - run.attempted_at < zerocode_core::usage_limit::failure_backoff_ms(run.streak)
}

/// Every project this window remembers, canonical and deduplicated.
///
/// Cheap on purpose — it reads a small file and canonicalises paths, and that
/// is the only half of the answer that needs the window's own state. Opening
/// the repositories is the other half and runs where slow work belongs
/// ([`workspace_roots`]).
pub(super) fn known_project_roots(state: &AppState) -> Vec<PathBuf> {
    let here = state.active();
    let active_project = here
        .orchestrator
        .as_ref()
        .map_or_else(|| here.root.clone(), |open| open.repo_root().to_path_buf());
    let mut paths = stored_projects(state.config_root());
    paths.push(active_project.to_string_lossy().into_owned());
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    for path in paths {
        let Ok(canonical) = PathBuf::from(&path).canonicalize() else {
            continue;
        };
        if seen.insert(canonical.clone()) {
            roots.push(canonical);
        }
    }
    roots
}

/// Every workspace under those projects, with the word the sidebar calls it by.
///
/// Runs a `git worktree list` per project, so it belongs on the blocking side
/// of the scan and not on the thread answering commands. The word is the
/// sidebar's own (`worktreeWord`: the branch, or the directory's name for a
/// detached or folder workspace), so a row on the usage screen and a row in
/// the sidebar say the same thing about the same checkout.
pub(super) fn workspace_roots(projects: Vec<PathBuf>) -> Vec<(PathBuf, String)> {
    let mut roots = Vec::new();
    for canonical in projects {
        let Ok(orchestrator) = Orchestrator::open(&canonical) else {
            // A folder project has no git to list; it is still a place turns
            // happen in, and its own name is what to call it.
            roots.push((canonical.clone(), directory_word(&canonical)));
            continue;
        };
        let Ok(listed) = orchestrator.list() else {
            continue;
        };
        for worktree in listed {
            let word = worktree
                .branch
                .clone()
                .unwrap_or_else(|| directory_word(&worktree.path));
            roots.push((worktree.path, word));
        }
    }
    roots
}

/// A directory's own name, for the rows whose word is not a branch.
pub(super) fn directory_word(path: &Path) -> String {
    path.file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_else(|| path.to_str().unwrap_or("workspace"))
        .to_string()
}

/// The stale policy: a failed read keeps the figures the last good one left.
///
/// Orca's `applyStalePolicy` (`service.ts:2087-2141`). Only a FAILURE can
/// inherit — a reading that succeeded replaces what was there outright, and so
/// does one that says the provider is not configured, which Orca discards
/// stale data for deliberately (`:2104-2106`). The figures are the previous
/// read's and everything about the failure is this one's, so the bar keeps a
/// number while still saying what went wrong.
pub(super) fn usage_through_failure(
    previous: usage::ProviderUsage,
    fresh: usage::ProviderUsage,
    now_ms: i64,
) -> usage::ProviderUsage {
    if fresh.status != "error" {
        return fresh;
    }
    // A percentage is a fact about ONE login. Inheriting across a switch would
    // put the previous account's number under the new account's name — the
    // same rule the read path already applies before showing a snapshot.
    if previous.account != fresh.account {
        return fresh;
    }
    let has_figures = previous.session.is_some()
        || previous.weekly.is_some()
        || previous.fable_weekly.is_some()
        || previous
            .buckets
            .as_ref()
            .is_some_and(|held| !held.is_empty());
    if !has_figures
        || !zerocode_core::usage_limit::may_stand(fresh.failure_kind, previous.updated_at, now_ms)
    {
        return fresh;
    }
    usage::ProviderUsage {
        session: previous.session,
        weekly: previous.weekly,
        fable_weekly: previous.fable_weekly,
        buckets: previous.buckets,
        // The figures' own timestamp travels with them: it is what the next
        // failure measures its staleness against, and stamping it `now` would
        // let a snapshot live forever through a steady drip of failures.
        updated_at: previous.updated_at,
        ..fresh
    }
}

/// A finished scan lands here, and nowhere else.
///
/// Three providers wrote the same six lines — serialise, make the directory,
/// write, take the cache — and all three carried the same hole: the result
/// replaced whatever was there, so one dropped packet blanked a good reading
/// until the next scan came back. The rule that fixes it lives in one place
/// now because the writing does. The file goes through [`durable_file`] for
/// the same reason every other record in this window does: a torn snapshot is
/// a snapshot that will not parse on the next boot.
pub(super) fn land_usage_scan(
    cache: &'static Mutex<Option<usage::ProviderUsage>>,
    file: &Path,
    fresh: usage::ProviderUsage,
    now: i64,
) {
    let mut held = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let landed = match held.take() {
        Some(previous) => usage_through_failure(previous, fresh, now),
        None => fresh,
    };
    if let Ok(text) = serde_json::to_string_pretty(&landed) {
        let _ = durable_file::replace_bytes(file, text.as_bytes());
    }
    note_usage_attempt(&landed.provider, &landed.status, now);
    *held = Some(landed);
}

/// Where one provider's gauge keeps its state.
///
/// Three of these, soon more, and every one of them is the same three things:
/// somewhere to hold the last reading, somewhere to write it, and a flag
/// saying a scan is already out. They are deliberately NOT shared between
/// providers — one flag would let the faster scan clear the slower one's, and
/// one file would show one CLI's figure under another's name.
///
/// Plus the two a log line needs: whose gauge this is, for the line an ask
/// leaves when no snapshot is held yet to name it, and the data root the
/// window's log lives in.
pub(super) struct UsageGauge {
    pub(super) provider: &'static str,
    pub(super) cache: &'static Mutex<Option<usage::ProviderUsage>>,
    pub(super) file: PathBuf,
    pub(super) scanning: &'static std::sync::atomic::AtomicBool,
    pub(super) log_root: PathBuf,
}

/// Which road one usage read took to its answer.
///
/// Said once per read in the window's log, because the roads cost different
/// things — one HTTP round trip against a hidden terminal that waits up to
/// [`usage::SCAN_TIMEOUT`] — and a slow gauge with no line naming its road
/// could not be measured at all (t-6583: 「하단에 사용량 표시가 빠르게 안
/// 가져오는 것 같아」, and `window-errors.log` held nothing to read).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UsageRoad {
    /// The provider's OAuth usage endpoint answered — with its figures, or
    /// with a refusal that is itself the answer (`skip_cli_fallback`) —
    /// asked with the login found where `login` says.
    Oauth { login: Option<accounts::LoginFrom> },
    /// The hidden terminal, walked because the OAuth road could not answer;
    /// `oauth` is what that road failed of, when it was asked at all.
    Terminal {
        oauth: Option<zerocode_core::usage_limit::FailureKind>,
    },
    /// A provider's own web API — the gauges with no terminal behind them.
    Api,
    /// Answered without asking anybody: no login on disk, or the account's
    /// store refused before a request could go.
    Local,
    /// Nothing went out: a person asked while a read already was, and the
    /// answer is that read's, whenever it lands.
    Cache,
}

impl UsageRoad {
    /// The road's word on the log line.
    const fn word(self) -> &'static str {
        match self {
            Self::Oauth { .. } => "oauth",
            Self::Terminal { .. } => "terminal",
            Self::Api => "api",
            Self::Local => "local",
            Self::Cache => "cache",
        }
    }
}

/// What one scan brought back: the reading, and the road it came by.
///
/// The road rides BESIDE the reading rather than inside it. A snapshot is the
/// figures and why they are what they are, written to disk and shown after a
/// restart; how this process happened to fetch it is a fact about one read,
/// and it goes as far as that read's log line and no further.
pub(super) struct Scanned {
    pub(super) usage: usage::ProviderUsage,
    pub(super) road: UsageRoad,
}

impl Scanned {
    /// A gauge whose only road is its provider's web API.
    pub(super) fn api(usage: usage::ProviderUsage) -> Self {
        Self {
            usage,
            road: UsageRoad::Api,
        }
    }
}

/// A failure kind in its one spelling: the wire's, which the snapshot file and
/// Orca already share — not a second list of words that could drift from it.
pub(super) fn failure_word(kind: zerocode_core::usage_limit::FailureKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|word| word.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{kind:?}"))
}

/// One usage read, as the window's log says it:
/// `usage <provider> road=<road> [login=<where>|oauth=<kind>] ms=<ms>
/// status=<status> [kind=<kind>] [forced]`.
///
/// Closed words and elapsed time only. Failure messages may quote a URL,
/// credential or private path, so even a shortened message never enters this
/// durable log. The typed failure kind carries the diagnostic category.
pub(super) fn usage_read_line(
    provider: &str,
    road: UsageRoad,
    elapsed_ms: u128,
    read: Option<&usage::ProviderUsage>,
    forced: bool,
) -> String {
    use std::fmt::Write as _;
    let mut line = format!("usage {provider} road={}", road.word());
    match road {
        UsageRoad::Oauth { login: Some(from) } => {
            let _ = write!(line, " login={}", from.word());
        }
        UsageRoad::Terminal { oauth: Some(kind) } => {
            let _ = write!(line, " oauth={}", failure_word(kind));
        }
        _ => {}
    }
    let _ = write!(
        line,
        " ms={elapsed_ms} status={}",
        read.map_or("none", |held| held.status.as_str())
    );
    if let Some(kind) = read.and_then(|held| held.failure_kind) {
        let _ = write!(line, " kind={}", failure_word(kind));
    }
    if forced {
        line.push_str(" forced");
    }
    line
}

/// The never-block ask, for every provider that has one.
///
/// Four commands had written this out separately and were beginning to
/// disagree — another provider already had a different filter and a different
/// set of thread inputs, and a fifth provider would have been a fifth copy of
/// a contract nobody could read in one place. The contract is: answer from the
/// cache immediately, start at most one scan, never scan again inside the
/// refetch floor unless forced, and never block the command thread.
///
/// `keep` is what makes this shareable, and it runs HERE rather than in the
/// worker. Every provider drops a held snapshot for its own reason — the wrong
/// login for Claude and Codex — and those are not
/// the same question wearing two hats. A boolean would have made them one and
/// silently defaulted somebody wrong: a snapshot shown under the wrong
/// account's name is a plausible number that is a lie, on the one surface
/// whose whole purpose is to be believed at a glance. Reading the gate on this
/// thread is also what makes flipping an opt-in answer the very NEXT poll
/// rather than whenever a scan happens to end.
///
/// `scan` is a closure and not a function pointer for a reason that is not
/// taste: it runs on a spawned thread, so it can only see what it owns. Taking
/// it as `FnOnce() -> Scanned + Send + 'static` makes the compiler check that
/// each caller extracted its roots and settings BEFORE the spawn, which is
/// exactly the discipline the four copies were keeping by hand.
///
/// And every read that goes out leaves one line in the window's log
/// ([`usage_read_line`]) — which road answered and how long it took — HERE,
/// once, rather than in six scanners that would each have to remember to.
pub(super) fn usage_report(
    gauge: UsageGauge,
    keep: impl Fn(&usage::ProviderUsage) -> bool,
    force: bool,
    scan: impl FnOnce() -> Scanned + Send + 'static,
) -> UsageReport {
    usage_report_at(gauge, keep, force, epoch_ms_now, scan)
}

/// [`usage_report`] on a named clock — the wall's in the window, a stopped
/// one in a test that walks an hour of asks in a moment (t-11645). The clock
/// is read when the ask is weighed and again when the read lands, as the
/// wall's was.
pub(super) fn usage_report_at(
    gauge: UsageGauge,
    keep: impl Fn(&usage::ProviderUsage) -> bool,
    force: bool,
    clock: fn() -> i64,
    scan: impl FnOnce() -> Scanned + Send + 'static,
) -> UsageReport {
    use std::sync::atomic::Ordering;
    let held = gauge
        .cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .filter(|snapshot| keep(snapshot));
    if gauge.scanning.load(Ordering::SeqCst) {
        // A person pressed refresh while a read was already out: their wait is
        // the rest of that read's, and the line says so. An unforced ask here
        // is a poll, and a poll is not news.
        if force {
            note_window_event(
                &gauge.log_root,
                &usage_read_line(gauge.provider, UsageRoad::Cache, 0, held.as_ref(), true),
            );
        }
        return UsageReport {
            usage: held,
            fetching: true,
        };
    }
    if usage_scan_holds(held.as_ref(), force, clock())
        || gauge
            .scanning
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
    {
        return UsageReport {
            usage: held,
            fetching: false,
        };
    }
    let UsageGauge {
        provider,
        cache,
        file,
        scanning,
        log_root,
    } = gauge;
    std::thread::spawn(move || {
        let started = Instant::now();
        // Held for the whole scan: a panic in the parse must not leave the
        // segment saying "reading…" for the rest of the session.
        let _flag = ScanFlag(scanning);
        let result = scan();
        // Written from the read's OWN outcome, before it lands: landing may
        // lend it the previous figures, and the line is about this read.
        let line = usage_read_line(
            provider,
            result.road,
            started.elapsed().as_millis(),
            Some(&result.usage),
            force,
        );
        land_usage_scan(cache, &file, result.usage, clock());
        note_window_event(&log_root, &line);
    });
    UsageReport {
        usage: held,
        fetching: true,
    }
}

/// What one provider's half of the stats pane draws, plus how fresh it is.
///
/// One shape for all three ledgers, generic only over what a `report` is:
/// Claude's four independent counters and the five-counter shape the other two
/// share are different types, but "did it scan, when, how much did it read"
/// is the same question three times. Written three times it was three places
/// to forget `scanning: false` on a switched-off pane.
#[derive(serde::Serialize)]
pub(super) struct StatsReport<T> {
    /// Whether this window reads this provider's ledger at all. A pane that
    /// is off draws its own card and never asks for a scan.
    pub(super) enabled: bool,
    /// `None` before the first scan has ever finished.
    pub(super) report: Option<T>,
    /// A scan is running; the pane says so rather than showing a spinner over
    /// nothing.
    pub(super) scanning: bool,
    /// Epoch milliseconds of the scan behind `report`.
    pub(super) scanned_at: Option<i64>,
    /// What the scan read — transcripts, rollouts or database rows — and
    /// whether its bound cut the walk short.
    pub(super) files: usize,
    pub(super) capped: bool,
    /// Why the read did not finish, when it did not. A ledger this window
    /// could not open must say so: an unreadable database reported as zero
    /// tokens is a wrong answer nobody looking can tell from a right one.
    pub(super) error: Option<String>,
}

impl<T> StatsReport<T> {
    /// The answer a switched-off pane gets: no ledger, and no scan was asked
    /// for. `scanning: false` matters — a pane that is off must not spin.
    pub(super) fn off() -> Self {
        Self {
            enabled: false,
            report: None,
            scanning: false,
            scanned_at: None,
            files: 0,
            capped: false,
            error: None,
        }
    }
}

/// The providers whose token ledgers this window reads, and so the only words
/// the analytics switch accepts.
///
/// One list rather than a condition per door: a fourth ledger that is added to
/// the panes but not to this list gets a switch that answers "not a provider",
/// which reads as a bug in the switch rather than as a missing line here.
pub(super) const LEDGER_PROVIDERS: [&str; 3] = ["claude", "codex", "opencode"];

/// Whether this window reads one provider's token ledger.
///
/// Read on the command thread rather than cached, for the reason the OpenCode
/// gate is: turning the switch off should stop the next scan, not the one
/// after some other event happens to trigger.
pub(super) fn usage_analytics_on(state: &State<'_, AppState>, provider: &str) -> bool {
    !load_settings_resilient(state.settings())
        .document
        .usage_analytics_off
        .iter()
        .any(|row| row == provider)
}

/// Every worktree this window manages, as the attribution needs to see it.
///
/// Canonicalized here rather than in the core module, which does no I/O: the
/// transcripts record the directory the agent actually ran in, and on this
/// platform that is the resolved path while the catalog holds the one the
/// person typed. Comparing the two unresolved is how a whole checkout's
/// tokens end up filed under "not one of ours".
pub(super) fn managed_worktrees(state: &AppState) -> Vec<zerocode_core::usage_stats::WorktreeRef> {
    managed_worktrees_under(state.config_root(), &state.active().root)
}

/// [`managed_worktrees`] from the two paths it reads off the window, for a
/// caller that lists on a thread the window's state does not cross to — the
/// session vault's walk (`vault_walk`), which used to pay these two git
/// processes a project on every keystroke.
pub(super) fn managed_worktrees_under(
    config_root: &Path,
    active_root: &Path,
) -> Vec<zerocode_core::usage_stats::WorktreeRef> {
    let mut refs = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut paths = stored_projects(config_root);
    paths.push(active_root.to_string_lossy().into_owned());
    for path in paths {
        let Ok(canonical) = PathBuf::from(&path).canonicalize() else {
            continue;
        };
        let Some(open) = Orchestrator::open(&canonical).ok() else {
            // A folder project is still a place this window owns, even though
            // git will not list worktrees for it.
            let path = canonical.to_string_lossy().into_owned();
            if seen.insert(path.clone()) {
                let name = canonical
                    .file_name()
                    .and_then(std::ffi::OsStr::to_str)
                    .unwrap_or("project")
                    .to_string();
                refs.push(zerocode_core::usage_stats::WorktreeRef {
                    repo_id: path.clone(),
                    worktree_id: path.clone(),
                    path,
                    display_name: name,
                });
            }
            continue;
        };
        let repo_id = open
            .shared_root()
            .unwrap_or_else(|_| open.repo_root().to_path_buf())
            .to_string_lossy()
            .into_owned();
        let repo_name = open
            .repo_root()
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or("project")
            .to_string();
        let Ok(listed) = open.list() else {
            continue;
        };
        for worktree in listed {
            let resolved = worktree
                .path
                .canonicalize()
                .unwrap_or_else(|_| worktree.path.clone());
            let path = resolved.to_string_lossy().into_owned();
            if !seen.insert(path.clone()) {
                continue;
            }
            let leaf = resolved
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or("worktree")
                .to_string();
            let display_name = if worktree.is_main {
                repo_name.clone()
            } else {
                format!("{repo_name} · {leaf}")
            };
            refs.push(zerocode_core::usage_stats::WorktreeRef {
                repo_id: repo_id.clone(),
                worktree_id: path.clone(),
                path,
                display_name,
            });
        }
    }
    refs
}

/// Clears a provider's in-flight flag however the scan ends.
///
/// A scan is a screen parse of text a CLI drew, which means it is the kind of
/// code that can panic on an input nobody predicted — and a panic in the
/// spawned thread would skip the `store(false)` at the end, leaving the flag
/// on FOREVER. The segment then says "reading…" for the rest of the session
/// and no later ask can start a scan, because every one of them sees a scan
/// already running. A `Drop` runs on the unwind, which is the whole point.
pub(super) struct ScanFlag(pub(super) &'static std::sync::atomic::AtomicBool);

impl Drop for ScanFlag {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

pub(super) fn codex_usage_file(local_data_root: &Path) -> PathBuf {
    local_data_root.join(artifact_file::CODEX_USAGE)
}

pub(super) fn codex_usage_cache(
    local_data_root: &Path,
) -> &'static Mutex<Option<usage::ProviderUsage>> {
    static CACHE: std::sync::OnceLock<Mutex<Option<usage::ProviderUsage>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(
            std::fs::read_to_string(codex_usage_file(local_data_root))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok()),
        )
    })
}

pub(super) fn clear_codex_usage_cache(local_data_root: &Path) {
    *codex_usage_cache(local_data_root)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    let _ = std::fs::remove_file(codex_usage_file(local_data_root));
}

pub(super) fn codex_account_usage_file(local_data_root: &Path) -> PathBuf {
    local_data_root.join(artifact_file::CODEX_ACCOUNT_USAGE)
}

fn codex_account_usage_store()
-> &'static Mutex<HashMap<PathBuf, HashMap<String, usage::ProviderUsage>>> {
    static CACHE: std::sync::OnceLock<
        Mutex<HashMap<PathBuf, HashMap<String, usage::ProviderUsage>>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The one road to every Codex account's last usage under a data root: the
/// file is read the first time this process asks, and the lock is held across
/// each change and the write that follows it.
fn with_codex_account_usage<T>(
    local_data_root: &Path,
    visit: impl FnOnce(&mut HashMap<String, usage::ProviderUsage>) -> T,
) -> T {
    let mut stores = codex_account_usage_store()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let held = stores
        .entry(local_data_root.to_path_buf())
        .or_insert_with(|| {
            std::fs::read_to_string(codex_account_usage_file(local_data_root))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default()
        });
    visit(held)
}

fn persist_codex_account_usage(
    local_data_root: &Path,
    held: &HashMap<String, usage::ProviderUsage>,
) {
    if let Ok(text) = serde_json::to_string_pretty(held) {
        let _ = durable_file::replace_bytes(
            &codex_account_usage_file(local_data_root),
            text.as_bytes(),
        );
    }
}

pub(super) fn read_codex_account_usage_map(
    local_data_root: &Path,
) -> HashMap<String, usage::ProviderUsage> {
    with_codex_account_usage(local_data_root, |held| held.clone())
}

pub(super) fn land_codex_account_usage(
    local_data_root: &Path,
    account_id: &str,
    fresh: &usage::ProviderUsage,
) {
    with_codex_account_usage(local_data_root, |held| {
        let landed = match held.remove(account_id) {
            Some(previous) => usage_through_failure(previous, fresh.clone(), fresh.updated_at),
            None => fresh.clone(),
        };
        held.insert(account_id.to_string(), landed);
        persist_codex_account_usage(local_data_root, held);
    });
}

pub(super) fn forget_codex_account_usage(local_data_root: &Path, account_id: &str) {
    with_codex_account_usage(local_data_root, |held| {
        if held.remove(account_id).is_some() {
            persist_codex_account_usage(local_data_root, held);
        }
    });
}

fn codex_pick_file(local_data_root: &Path) -> PathBuf {
    local_data_root.join(artifact_file::CODEX_ACCOUNT_PICK)
}

pub(super) fn codex_person_pick(
    local_data_root: &Path,
) -> Option<crate::account_switch::PersonPick> {
    let text = std::fs::read_to_string(codex_pick_file(local_data_root)).ok()?;
    serde_json::from_str(&text).ok()
}

pub(super) fn remember_codex_pick(
    local_data_root: &Path,
    pick: Option<&crate::account_switch::PersonPick>,
) {
    let file = codex_pick_file(local_data_root);
    match pick {
        None => {
            let _ = std::fs::remove_file(file);
        }
        Some(pick) => {
            if let Ok(text) = serde_json::to_string_pretty(pick) {
                let _ = durable_file::replace_bytes(&file, text.as_bytes());
            }
        }
    }
}

fn codex_last_switch_map() -> &'static Mutex<HashMap<PathBuf, (i64, String)>> {
    static HELD: std::sync::OnceLock<Mutex<HashMap<PathBuf, (i64, String)>>> =
        std::sync::OnceLock::new();
    HELD.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn codex_last_switch(config_root: &Path) -> Option<(i64, String)> {
    codex_last_switch_map()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(config_root)
        .cloned()
}

fn record_codex_last_switch(config_root: &Path, now_ms: i64, account_id: String) {
    codex_last_switch_map()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(config_root.to_path_buf(), (now_ms, account_id));
}

/// Process-global serialization for Codex account selection changes, switch
/// plan evaluation, and materialization so manual selection, accepted proposals,
/// and autoswitch cannot interleave.
static CODEX_SWITCH_LINE: Mutex<()> = Mutex::new(());

pub(crate) fn lock_codex_switch_line() -> std::sync::MutexGuard<'static, ()> {
    CODEX_SWITCH_LINE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// [`lock_codex_switch_line`] without the wait, for a road that refuses while
/// a Codex switch is in flight instead of queueing behind it.
pub(crate) fn try_lock_codex_switch_line() -> Option<std::sync::MutexGuard<'static, ()>> {
    match CODEX_SWITCH_LINE.try_lock() {
        Ok(line) => Some(line),
        Err(std::sync::TryLockError::Poisoned(line)) => Some(line.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

const MAX_CODEX_SWITCH_FAILURES: usize = 64;

fn codex_switch_failures() -> &'static Mutex<HashMap<(PathBuf, String), i64>> {
    static HELD: std::sync::OnceLock<Mutex<HashMap<(PathBuf, String), i64>>> =
        std::sync::OnceLock::new();
    HELD.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn record_codex_switch_failure(config_root: &Path, account_id: &str, now_ms: i64) {
    let cooldown_ms = zerocode_core::account_autoswitch::CODEX_ACCOUNT_AUTOSWITCH.cooldown_ms;
    let mut map = codex_switch_failures()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.retain(|_, failed_at| now_ms < failed_at.saturating_add(cooldown_ms));
    let key = (config_root.to_path_buf(), account_id.to_string());
    if map.len() >= MAX_CODEX_SWITCH_FAILURES
        && !map.contains_key(&key)
        && let Some(oldest_key) = map
            .iter()
            .min_by_key(|(_, failed_at)| **failed_at)
            .map(|(k, _)| k.clone())
    {
        map.remove(&oldest_key);
    }
    map.insert(key, now_ms);
}

pub(crate) fn clear_codex_switch_failure(config_root: &Path, account_id: &str) {
    codex_switch_failures()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&(config_root.to_path_buf(), account_id.to_string()));
}

pub(crate) fn codex_switch_failure_active(
    config_root: &Path,
    account_id: &str,
    now_ms: i64,
) -> bool {
    let cooldown_ms = zerocode_core::account_autoswitch::CODEX_ACCOUNT_AUTOSWITCH.cooldown_ms;
    let mut map = codex_switch_failures()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let key = (config_root.to_path_buf(), account_id.to_string());
    match map.get(&key).copied() {
        Some(failed_at_ms) if now_ms < failed_at_ms.saturating_add(cooldown_ms) => true,
        Some(_) => {
            map.remove(&key);
            false
        }
        None => false,
    }
}

pub(super) static CODEX_USAGE_SCANNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Where the OpenCode Go session cookie lives — the OS keychain, under one
/// account name.
///
/// Orca keeps it in a file behind a `orca-minimax-cookie:v1:` prefix for the
/// sibling provider, which is an envelope rather than protection: anything
/// that can read the file can read the cookie. This window already has a
/// verified keychain store standing (jira and the SSH hosts use it), so the
/// cookie goes where the other secrets go.
pub(super) const OPENCODE_CREDENTIAL_SERVICE: &str = "dev.zerocode.shell.opencode";
pub(super) const OPENCODE_COOKIE_ACCOUNT: &str = "session-cookie";

/// Deliberately NOT cfg-split for tests, and the reason is a trap worth
/// naming: every source-shape gate in this file finds the shipped half by
/// splitting on the first test-module attribute, so a test-only branch out
/// here truncates what those gates can see — 95 of them went blind on the
/// first attempt at this function. Nothing in the tests constructs it, so
/// there is nothing to stand in for anyway.
pub(super) fn opencode_cookie_store() -> credential_store::VerifiedSecretStore {
    credential_store::VerifiedSecretStore::new(OPENCODE_CREDENTIAL_SERVICE)
}

pub(super) fn opencode_usage_file(local_data_root: &Path) -> PathBuf {
    local_data_root.join(artifact_file::OPENCODE_USAGE)
}

pub(super) fn opencode_usage_cache(
    local_data_root: &Path,
) -> &'static Mutex<Option<usage::ProviderUsage>> {
    static CACHE: std::sync::OnceLock<Mutex<Option<usage::ProviderUsage>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(
            std::fs::read_to_string(opencode_usage_file(local_data_root))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok()),
        )
    })
}

pub(super) static OPENCODE_USAGE_SCANNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// A fresh instance token per call, as the site's server-fn protocol expects
/// (`opencode-go-usage-fetcher.ts:177`). Built from the clock and a counter
/// rather than pulling in a uuid crate for one header this window never reads
/// back: the protocol wants it unique per request, not unguessable.
pub(super) fn server_fn_instance() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{:x}-{count:x}", epoch_ms_now())
}

pub(super) fn grok_usage_file(local_data_root: &Path) -> PathBuf {
    local_data_root.join(artifact_file::GROK_USAGE)
}

pub(super) fn grok_usage_cache(
    local_data_root: &Path,
) -> &'static Mutex<Option<usage::ProviderUsage>> {
    static CACHE: std::sync::OnceLock<Mutex<Option<usage::ProviderUsage>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(
            std::fs::read_to_string(grok_usage_file(local_data_root))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok()),
        )
    })
}

pub(super) static GROK_USAGE_SCANNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(super) fn kimi_usage_file(local_data_root: &Path) -> PathBuf {
    local_data_root.join(artifact_file::KIMI_USAGE)
}

pub(super) fn kimi_usage_cache(
    local_data_root: &Path,
) -> &'static Mutex<Option<usage::ProviderUsage>> {
    static CACHE: std::sync::OnceLock<Mutex<Option<usage::ProviderUsage>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(
            std::fs::read_to_string(kimi_usage_file(local_data_root))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok()),
        )
    })
}

pub(super) static KIMI_USAGE_SCANNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(super) fn antigravity_usage_file(local_data_root: &Path) -> PathBuf {
    local_data_root.join(artifact_file::ANTIGRAVITY_USAGE)
}

pub(super) fn antigravity_usage_cache(
    local_data_root: &Path,
) -> &'static Mutex<Option<usage::ProviderUsage>> {
    static CACHE: std::sync::OnceLock<Mutex<Option<usage::ProviderUsage>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(
            std::fs::read_to_string(antigravity_usage_file(local_data_root))
                .ok()
                .and_then(|text| seeded_antigravity_usage(&text)),
        )
    })
}

/// Seed the Antigravity gauge from disk on boot, ignoring legacy `"refused"` or
/// `"disabled"` placeholders so an opted-in process asks cleanly once.
pub(super) fn seeded_antigravity_usage(text: &str) -> Option<usage::ProviderUsage> {
    serde_json::from_str::<usage::ProviderUsage>(text)
        .ok()
        .filter(|held| held.status != "refused" && held.status != "disabled")
}

pub(super) fn clear_antigravity_usage_cache(local_data_root: &Path) {
    *antigravity_usage_cache(local_data_root)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    let _ = std::fs::remove_file(antigravity_usage_file(local_data_root));
}

pub(super) fn active_antigravity_account_id(config_root: &Path) -> Option<String> {
    let store = antigravity_accounts::read_store(config_root);
    antigravity_accounts::active_account(&store).map(|account| account.id.clone())
}

pub(super) fn antigravity_account_usage_file(local_data_root: &Path) -> PathBuf {
    local_data_root.join(artifact_file::ANTIGRAVITY_ACCOUNT_USAGE)
}

pub(super) fn antigravity_account_usage_cache(
    local_data_root: &Path,
) -> &'static Mutex<HashMap<String, usage::ProviderUsage>> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<String, usage::ProviderUsage>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        let loaded = std::fs::read_to_string(antigravity_account_usage_file(local_data_root))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Mutex::new(loaded)
    })
}

pub(super) fn land_antigravity_account_usage(
    local_data_root: &Path,
    account_id: &str,
    fresh: &usage::ProviderUsage,
) {
    let mut held = antigravity_account_usage_cache(local_data_root)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let landed = match held.remove(account_id) {
        Some(previous) => usage_through_failure(previous, fresh.clone(), fresh.updated_at),
        None => fresh.clone(),
    };
    held.insert(account_id.to_string(), landed);
    if let Ok(text) = serde_json::to_string_pretty(&*held) {
        let _ = durable_file::replace_bytes(
            &antigravity_account_usage_file(local_data_root),
            text.as_bytes(),
        );
    }
}

pub(super) fn forget_antigravity_account_usage(local_data_root: &Path, account_id: &str) {
    let mut held = antigravity_account_usage_cache(local_data_root)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if held.remove(account_id).is_some()
        && let Ok(text) = serde_json::to_string_pretty(&*held)
    {
        let _ = durable_file::replace_bytes(
            &antigravity_account_usage_file(local_data_root),
            text.as_bytes(),
        );
    }
}

fn antigravity_pick_file(local_data_root: &Path) -> PathBuf {
    local_data_root.join(artifact_file::ANTIGRAVITY_ACCOUNT_PICK)
}

pub(super) fn antigravity_person_pick(
    local_data_root: &Path,
) -> Option<crate::account_switch::PersonPick> {
    let text = std::fs::read_to_string(antigravity_pick_file(local_data_root)).ok()?;
    serde_json::from_str(&text).ok()
}

pub(super) fn remember_antigravity_pick(
    local_data_root: &Path,
    pick: Option<&crate::account_switch::PersonPick>,
) {
    let file = antigravity_pick_file(local_data_root);
    match pick {
        None => {
            let _ = std::fs::remove_file(file);
        }
        Some(pick) => {
            if let Ok(text) = serde_json::to_string_pretty(pick) {
                let _ = durable_file::replace_bytes(&file, text.as_bytes());
            }
        }
    }
}

fn antigravity_last_switch() -> &'static Mutex<Option<(i64, String)>> {
    static HELD: std::sync::OnceLock<Mutex<Option<(i64, String)>>> = std::sync::OnceLock::new();
    HELD.get_or_init(|| Mutex::new(None))
}

pub(super) static ANTIGRAVITY_USAGE_SCANNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn disabled_antigravity_usage(whose: Option<String>, now: i64) -> usage::ProviderUsage {
    usage::ProviderUsage {
        provider: "antigravity".to_string(),
        session: None,
        weekly: None,
        fable_weekly: None,
        monthly: None,
        buckets: None,
        updated_at: now,
        error: None,
        status: "disabled".to_string(),
        failure_kind: None,
        retry_at_ms: None,
        plan_type: None,
        reset_credits: None,
        account: whose,
    }
}

/// Read the active Antigravity profile's quota when `antigravity_usage_enabled`
/// is true; returns `status: "disabled"` with zero CLI spawns while off.
pub(super) fn antigravity_usage_report(state: &State<'_, AppState>, force: bool) -> UsageReport {
    let enabled = load_settings_resilient(state.settings())
        .document
        .antigravity_usage_enabled;
    let config_root = state.config_root().to_path_buf();
    let local_data_root = state.local_data_root().to_path_buf();
    let whose = active_antigravity_account_id(&config_root);
    if !enabled {
        return UsageReport {
            usage: Some(disabled_antigravity_usage(whose, epoch_ms_now())),
            fetching: false,
        };
    }
    let account_for_cache = whose.clone();
    let account_for_scan = whose.clone();
    usage_report(
        UsageGauge {
            provider: "antigravity",
            cache: antigravity_usage_cache(&local_data_root),
            file: antigravity_usage_file(&local_data_root),
            scanning: &ANTIGRAVITY_USAGE_SCANNING,
            log_root: local_data_root.clone(),
        },
        move |snapshot| snapshot.account == account_for_cache && snapshot.status != "disabled",
        force,
        move || {
            let mut usage = usage_antigravity::scan(epoch_ms_now());
            usage.account = account_for_scan.clone();
            if let Some(ref id) = account_for_scan {
                land_antigravity_account_usage(&local_data_root, id, &usage);
            }
            Scanned {
                usage,
                road: UsageRoad::Terminal { oauth: None },
            }
        },
    )
}

/// One managed account's row for the accounts pane and the status bar
/// (t-7538): its own reading, whether a read is out, and what the switch
/// table makes of it.
#[derive(Serialize)]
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
#[derive(Serialize)]
pub(crate) struct AccountUsageReport<Plan> {
    pub(crate) accounts: Vec<AccountUsageRow>,
    pub(crate) plan: Plan,
    /// How many reads this ask sent out; the window asks again while any is.
    pub(crate) sent: usize,
    pub(crate) fetching: bool,
}

#[derive(Serialize)]
pub(crate) struct AntigravityAccountUsageRow {
    pub(crate) id: String,
    pub(crate) active: bool,
    pub(crate) usage: Option<usage::ProviderUsage>,
    pub(crate) fetching: bool,
}

#[derive(Serialize)]
pub(crate) struct AntigravitySwitchPlan {
    pub(crate) mode: zerocode_core::account_autoswitch::AutoSwitchMode,
    pub(crate) active: Option<String>,
    pub(crate) decision: zerocode_core::account_autoswitch::Decision,
    pub(crate) fitness: Vec<zerocode_core::account_autoswitch::Fitness>,
    pub(crate) next: Option<zerocode_core::account_autoswitch::Fitness>,
    pub(crate) last_switch_ms: Option<i64>,
    pub(crate) cooldown_until_ms: Option<i64>,
    pub(crate) picked_at_ms: Option<i64>,
    pub(crate) token: String,
    pub(crate) now_ms: i64,
}

#[derive(Serialize)]
pub(crate) struct AntigravityAccountUsageReport {
    pub(crate) accounts: Vec<AntigravityAccountUsageRow>,
    pub(crate) plan: AntigravitySwitchPlan,
    pub(crate) fetching: bool,
    pub(crate) usage_enabled: bool,
}

fn antigravity_gauge_of(
    account: &zerocode_core::antigravity_account::AntigravityAccount,
    snapshot: Option<&usage::ProviderUsage>,
) -> zerocode_core::account_autoswitch::AccountGauge {
    use zerocode_core::account_autoswitch::{AccountGauge, GaugeWindow};
    let window = |kind: &str, held: Option<&usage::UsageWindow>| {
        held.map(|held| GaugeWindow {
            kind: kind.to_string(),
            used_percent: held.used_percent,
            resets_at_ms: held.resets_at,
        })
    };
    AccountGauge {
        id: account.id.clone(),
        org_type: None,
        identity: account.subject.clone().or_else(|| account.email.clone()),
        windows: snapshot
            .into_iter()
            .flat_map(|held| {
                [
                    window("session", held.session.as_ref()),
                    window("weekly", held.weekly.as_ref()),
                ]
            })
            .flatten()
            .collect(),
        observed_at_ms: snapshot.map_or(0, |held| held.updated_at),
        status: snapshot.map_or_else(|| "unknown".to_string(), |held| held.status.clone()),
    }
}

fn compute_antigravity_plan(
    config_root: &Path,
    local_data_root: &Path,
    mode: zerocode_core::account_autoswitch::AutoSwitchMode,
    now_ms: i64,
) -> (AntigravitySwitchPlan, Vec<AntigravityAccountUsageRow>) {
    use sha2::{Digest, Sha256};
    use zerocode_core::account_autoswitch::{
        ANTIGRAVITY_ACCOUNT_AUTOSWITCH, ANTIGRAVITY_POLICY_WORD, Decision, Question,
        best_candidate_with, decide_with, fitness_table_with,
    };

    let store = antigravity_accounts::read_store(config_root);
    let active = antigravity_accounts::active_account(&store).map(|a| a.id.clone());
    let map = antigravity_account_usage_cache(local_data_root)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let gauges: Vec<_> = store
        .accounts
        .iter()
        .map(|account| antigravity_gauge_of(account, map.get(&account.id)))
        .collect();
    let last_switch_ms = antigravity_last_switch()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map(|(at, _)| *at);
    let cooldown_until_ms = last_switch_ms
        .map(|at| at.saturating_add(ANTIGRAVITY_ACCOUNT_AUTOSWITCH.cooldown_ms))
        .filter(|until| *until > now_ms);
    let picked = antigravity_person_pick(local_data_root)
        .filter(|pick| active.as_deref() == Some(pick.account.as_str()));
    let picked_at_ms = picked.as_ref().map(|p| p.at_ms);

    let fitness = fitness_table_with(&ANTIGRAVITY_ACCOUNT_AUTOSWITCH, &gauges, now_ms);
    let decision = if !mode.acts() {
        Decision::Stay { why: "off" }
    } else if let Some(ref source) = active {
        decide_with(
            &ANTIGRAVITY_ACCOUNT_AUTOSWITCH,
            &Question {
                source,
                gauges: &gauges,
                model: None,
                last_switch_ms,
                walled: false,
                picked: picked.is_some(),
                now_ms,
            },
        )
    } else {
        Decision::Stay { why: "unknown" }
    };
    let next = active.as_deref().and_then(|source| {
        best_candidate_with(
            &ANTIGRAVITY_ACCOUNT_AUTOSWITCH,
            source,
            &gauges,
            None,
            ANTIGRAVITY_ACCOUNT_AUTOSWITCH.default_moves_at_percent,
            now_ms,
        )
    });

    let token_seed = format!(
        "{ANTIGRAVITY_POLICY_WORD}:{}:{:?}:{:?}",
        mode.word(),
        active,
        decision
    );
    let token = format!("{:x}", Sha256::digest(token_seed.as_bytes()))[..16].to_string();

    let fetching_active = ANTIGRAVITY_USAGE_SCANNING.load(std::sync::atomic::Ordering::Relaxed);
    let rows = store
        .accounts
        .iter()
        .map(|account| {
            let is_active = active.as_deref() == Some(account.id.as_str());
            AntigravityAccountUsageRow {
                id: account.id.clone(),
                active: is_active,
                usage: map.get(&account.id).cloned(),
                fetching: is_active && fetching_active,
            }
        })
        .collect();

    let plan = AntigravitySwitchPlan {
        mode,
        active,
        decision,
        fitness,
        next,
        last_switch_ms,
        cooldown_until_ms,
        picked_at_ms,
        token,
        now_ms,
    };
    (plan, rows)
}

pub(super) fn antigravity_account_usage_report(
    app: &AppHandle,
    state: &State<'_, AppState>,
    force: bool,
    on_switched: impl FnOnce(),
) -> AntigravityAccountUsageReport {
    let settings = load_settings_resilient(state.settings()).document;
    let usage_enabled = settings.antigravity_usage_enabled;
    let mode = settings.antigravity_autoswitch_mode;
    if usage_enabled && force {
        let _ = antigravity_usage_report(state, true);
    }
    let config_root = state.config_root();
    let local_data_root = state.local_data_root();
    let now_ms = epoch_ms_now();
    let (mut plan, mut accounts) =
        compute_antigravity_plan(config_root, local_data_root, mode, now_ms);

    if usage_enabled
        && mode == zerocode_core::account_autoswitch::AutoSwitchMode::Auto
        && let zerocode_core::account_autoswitch::Decision::Switch { ref to, .. } = plan.decision
        && let Ok(selected) = antigravity_accounts::select_account(config_root, to)
    {
        *antigravity_last_switch()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((now_ms, to.clone()));
        remember_antigravity_pick(local_data_root, None);
        clear_antigravity_usage_cache(local_data_root);
        crate::live_account_switch::on_account_switched(
            app,
            zerocode_core::live_account_switch::LiveProvider::Google,
            Some(selected.label().as_str()),
        );
        let refreshed = compute_antigravity_plan(config_root, local_data_root, mode, now_ms);
        plan = refreshed.0;
        accounts = refreshed.1;
        on_switched();
    }

    let fetching = accounts.iter().any(|row| row.fetching);
    AntigravityAccountUsageReport {
        accounts,
        plan,
        fetching,
        usage_enabled,
    }
}

pub(super) fn apply_antigravity_account_switch(
    app: &AppHandle,
    state: &State<'_, AppState>,
    token: &str,
    on_switched: impl FnOnce(),
) -> Result<AntigravityAccountUsageReport, String> {
    let settings = load_settings_resilient(state.settings()).document;
    let mode = settings.antigravity_autoswitch_mode;
    let config_root = state.config_root();
    let local_data_root = state.local_data_root();
    let now_ms = epoch_ms_now();
    let (plan, _) = compute_antigravity_plan(config_root, local_data_root, mode, now_ms);
    if plan.token != token {
        return Err("전환 제안이 이미 변경되었습니다. 최신 사용량을 확인해 주세요.".to_string());
    }
    let zerocode_core::account_autoswitch::Decision::Switch { to, .. } = plan.decision else {
        return Err("지금은 전환할 Antigravity 계정이 없습니다.".to_string());
    };
    let selected = antigravity_accounts::select_account(config_root, &to)?;
    let label = selected.label();
    *antigravity_last_switch()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((now_ms, to));
    remember_antigravity_pick(local_data_root, None);
    clear_antigravity_usage_cache(local_data_root);
    crate::live_account_switch::on_account_switched(
        app,
        zerocode_core::live_account_switch::LiveProvider::Google,
        Some(label.as_str()),
    );
    let report =
        antigravity_account_usage_report(app, state, settings.antigravity_usage_enabled, || {});
    on_switched();
    Ok(report)
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CodexSwitchPlan {
    pub(crate) mode: zerocode_core::account_autoswitch::AutoSwitchMode,
    pub(crate) active: Option<String>,
    pub(crate) decision: zerocode_core::account_autoswitch::Decision,
    pub(crate) fitness: Vec<zerocode_core::account_autoswitch::Fitness>,
    pub(crate) next: Option<zerocode_core::account_autoswitch::Fitness>,
    pub(crate) last_switch_ms: Option<i64>,
    pub(crate) cooldown_until_ms: Option<i64>,
    pub(crate) picked_at_ms: Option<i64>,
    pub(crate) token: String,
    pub(crate) now_ms: i64,
}

fn codex_gauge_of(
    account: &zerocode_core::codex_account::CodexAccount,
    snapshot: Option<&usage::ProviderUsage>,
) -> zerocode_core::account_autoswitch::AccountGauge {
    use zerocode_core::account_autoswitch::{AccountGauge, GaugeWindow};
    let window = |kind: &str, held: Option<&usage::UsageWindow>| {
        held.map(|held| GaugeWindow {
            kind: kind.to_string(),
            used_percent: held.used_percent,
            resets_at_ms: held.resets_at,
        })
    };
    let identity = account.provider_account_id.clone().or_else(|| {
        account
            .email
            .as_ref()
            .map(|email| match account.workspace_label.as_deref() {
                Some(workspace) => format!("{email}/{workspace}"),
                None => email.clone(),
            })
    });
    AccountGauge {
        id: account.id.clone(),
        org_type: None,
        identity,
        windows: snapshot
            .into_iter()
            .flat_map(|held| {
                [
                    window("session", held.session.as_ref()),
                    window("weekly", held.weekly.as_ref()),
                ]
            })
            .flatten()
            .collect(),
        observed_at_ms: snapshot.map_or(0, |held| held.updated_at),
        status: snapshot.map_or_else(|| "unknown".to_string(), |held| held.status.clone()),
    }
}

pub(super) fn compute_codex_plan(
    config_root: &Path,
    local_data_root: &Path,
    mode: zerocode_core::account_autoswitch::AutoSwitchMode,
    now_ms: i64,
) -> CodexSwitchPlan {
    use sha2::{Digest, Sha256};
    use zerocode_core::account_autoswitch::{
        CODEX_ACCOUNT_AUTOSWITCH, CODEX_POLICY_WORD, Decision, Question, best_candidate_with,
        decide_with, fitness_table_with,
    };

    let store = codex_accounts::read_store(config_root);
    let active = zerocode_core::codex_account::active_account(&store.accounts, &store.selection)
        .map(|account| account.id.clone());
    let map = read_codex_account_usage_map(local_data_root);
    let gauges: Vec<_> = store
        .accounts
        .iter()
        .map(|account| {
            let mut gauge = codex_gauge_of(account, map.get(&account.id));
            if !codex_accounts::signed_in(Path::new(&account.home_dir)) {
                gauge.status = "signed_out".to_string();
            } else if active.as_deref() != Some(account.id.as_str())
                && codex_switch_failure_active(config_root, &account.id, now_ms)
            {
                gauge.status = "cooldown".to_string();
            }
            gauge
        })
        .collect();
    let last_switch_ms = codex_last_switch(config_root).map(|(at, _)| at);
    let cooldown_until_ms = last_switch_ms
        .map(|at| at.saturating_add(CODEX_ACCOUNT_AUTOSWITCH.cooldown_ms))
        .filter(|until| *until > now_ms);
    let picked = codex_person_pick(local_data_root)
        .filter(|pick| active.as_deref() == Some(pick.account.as_str()));
    let picked_at_ms = picked.as_ref().map(|pick| pick.at_ms);

    let fitness = fitness_table_with(&CODEX_ACCOUNT_AUTOSWITCH, &gauges, now_ms);
    let decision = if !mode.acts() {
        Decision::Stay { why: "off" }
    } else if let Some(ref source) = active {
        decide_with(
            &CODEX_ACCOUNT_AUTOSWITCH,
            &Question {
                source,
                gauges: &gauges,
                model: None,
                last_switch_ms,
                walled: false,
                picked: picked.is_some(),
                now_ms,
            },
        )
    } else {
        Decision::Stay { why: "unknown" }
    };
    let next = active.as_deref().and_then(|source| {
        best_candidate_with(
            &CODEX_ACCOUNT_AUTOSWITCH,
            source,
            &gauges,
            None,
            CODEX_ACCOUNT_AUTOSWITCH.default_moves_at_percent,
            now_ms,
        )
    });

    let token_seed = format!(
        "{CODEX_POLICY_WORD}:{}:{:?}:{:?}",
        mode.word(),
        active,
        decision
    );
    let token = format!("{:x}", Sha256::digest(token_seed.as_bytes()))[..16].to_string();

    CodexSwitchPlan {
        mode,
        active,
        decision,
        fitness,
        next,
        last_switch_ms,
        cooldown_until_ms,
        picked_at_ms,
        token,
        now_ms,
    }
}

/// Each managed Codex account's last reading beside the plan made from them.
pub(super) fn codex_account_usage_report(
    config_root: &Path,
    local_data_root: &Path,
    mode: zerocode_core::account_autoswitch::AutoSwitchMode,
    now_ms: i64,
) -> AccountUsageReport<CodexSwitchPlan> {
    let plan = compute_codex_plan(config_root, local_data_root, mode, now_ms);
    let mut readings = read_codex_account_usage_map(local_data_root);
    let accounts = codex_accounts::read_store(config_root)
        .accounts
        .into_iter()
        .map(|account| AccountUsageRow {
            organization_type: None,
            plan_display_name: None,
            active: plan.active.as_deref() == Some(account.id.as_str()),
            usage: readings.remove(&account.id),
            fetching: false,
            id: account.id,
        })
        .collect();
    AccountUsageReport {
        accounts,
        plan,
        sent: 0,
        fetching: false,
    }
}

/// Move the Codex selection by the switch policy — the gauge's own move and an
/// accepted proposal alike: the cooldown starts, a person's earlier pick stops
/// holding, and the gauge forgets the account it was showing. Telling the
/// window is the command's part (`codex_account_switched`).
fn switch_codex_account(
    config_root: &Path,
    local_data_root: &Path,
    to: &str,
    now_ms: i64,
) -> Result<(), String> {
    codex_accounts::select_account(config_root, local_data_root, Some(to))?;
    clear_codex_switch_failure(config_root, to);
    record_codex_last_switch(config_root, now_ms, to.to_string());
    remember_codex_pick(local_data_root, None);
    clear_codex_usage_cache(local_data_root);
    Ok(())
}

/// Point the shared Codex runtime home at `to` for a bot failover and drop the
/// stale gauge cache without touching manual pick or autoswitch cooldown.
/// Callers must already hold the Codex switch line.
pub(super) fn select_codex_account_for_bot_under_line(
    _codex_line: &std::sync::MutexGuard<'static, ()>,
    config_root: &Path,
    local_data_root: &Path,
    to: &str,
) -> Result<(), String> {
    codex_accounts::select_account(config_root, local_data_root, Some(to))?;
    clear_codex_usage_cache(local_data_root);
    Ok(())
}

pub(super) fn evaluate_codex_autoswitch(
    config_root: &Path,
    local_data_root: &Path,
    mode: zerocode_core::account_autoswitch::AutoSwitchMode,
    now_ms: i64,
) -> (CodexSwitchPlan, bool) {
    let _guard = lock_codex_switch_line();
    let plan = compute_codex_plan(config_root, local_data_root, mode, now_ms);
    if mode == zerocode_core::account_autoswitch::AutoSwitchMode::Auto
        && let zerocode_core::account_autoswitch::Decision::Switch { ref to, .. } = plan.decision
    {
        match switch_codex_account(config_root, local_data_root, to, now_ms) {
            Ok(()) => {
                clear_codex_switch_failure(config_root, to);
                return (
                    compute_codex_plan(config_root, local_data_root, mode, now_ms),
                    true,
                );
            }
            Err(err) => {
                record_codex_switch_failure(config_root, to, now_ms);
                note_window_event(
                    local_data_root,
                    &format!("codex autoswitch to {to} failed: {err}"),
                );
                return (
                    compute_codex_plan(config_root, local_data_root, mode, now_ms),
                    false,
                );
            }
        }
    }
    (plan, false)
}

pub(super) fn apply_codex_account_switch_at(
    config_root: &Path,
    local_data_root: &Path,
    mode: zerocode_core::account_autoswitch::AutoSwitchMode,
    token: &str,
    now_ms: i64,
) -> Result<CodexSwitchPlan, String> {
    let _guard = lock_codex_switch_line();
    let plan = compute_codex_plan(config_root, local_data_root, mode, now_ms);
    if plan.token != token {
        return Err("전환 제안이 이미 변경되었습니다. 최신 사용량을 확인해 주세요.".to_string());
    }
    let zerocode_core::account_autoswitch::Decision::Switch { to, .. } = plan.decision else {
        return Err("지금은 전환할 Codex 계정이 없습니다.".to_string());
    };
    switch_codex_account(config_root, local_data_root, &to, now_ms)?;
    Ok(compute_codex_plan(
        config_root,
        local_data_root,
        mode,
        now_ms,
    ))
}

pub(super) fn apply_codex_account_switch(
    state: &State<'_, AppState>,
    token: &str,
    on_switched: impl FnOnce(Option<&str>),
) -> Result<CodexSwitchPlan, String> {
    let settings = load_settings_resilient(state.settings()).document;
    let plan = apply_codex_account_switch_at(
        state.config_root(),
        state.local_data_root(),
        settings.codex_autoswitch_mode,
        token,
        epoch_ms_now(),
    )?;
    on_switched(plan.active.as_deref());
    Ok(plan)
}

/* ---- CI checks --------------------------------------------------------------
 *
 * What CI says about the review this checkout is on. The normalisers are in
 * `zerocode-core::checks` and the `gh` calls in `gh.rs`; what lives here is
 * the pair of commands and the one decision they make — that a window with no
 * `gh`, no PR, or no network gets a *reason* rather than an empty list.
 *
 * No cache of our own. `gh api --cache 60s` already holds one, keyed by the
 * request, shared with everything else the person's `gh` does — a second cache
 * in this process would only be a second thing to invalidate. The plan segment
 * needed one because typing `/usage` at a hidden terminal costs seconds; three
 * cached HTTP reads do not. */

/// What the checks panel is looking at, or why it is looking at nothing.
#[derive(Serialize)]
pub(super) struct ChecksReport {
    /// `None` when this checkout's branch has no pull request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) review: Option<gh::HostedReview>,
    pub(super) checks: Vec<CheckRun>,
    /// `missing`, `refused` or `unreadable` — a key the window localises.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) error: Option<String>,
    /// What `gh` said, when it said something worth reading.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) detail: Option<String>,
    /// True when the list is at the wire's ceiling, so the panel can say so
    /// instead of showing a prefix as if it were everything.
    pub(super) at_page_limit: bool,
    /// The stack the review is on (t-2733), appended after the fields the
    /// panel already reads. `None` when there is no review or the open
    /// reviews could not be listed — no map rather than a wrong one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) stack: Option<checks_runtime::PrStack>,
}

impl ChecksReport {
    pub(super) fn refused(error: gh::GhError) -> Self {
        Self {
            review: None,
            checks: Vec::new(),
            detail: error.detail().map(str::to_string),
            error: Some(error.reason().to_string()),
            at_page_limit: false,
            stack: None,
        }
    }
}

/* ---- more than one Claude account -----------------------------------------
 *
 * An account is a `CLAUDE_CONFIG_DIR`, which is the only fact this rests on:
 * the CLI reads its credentials from there, so two directories are two
 * accounts and switching is naming a different one. The model is in
 * `zerocode-core::account`, the directories and the login in `accounts.rs`.
 *
 * This window never holds a token. Adding an account runs the CLI's own login
 * against a directory we made; the one thing read back is who arrived. */

#[derive(Serialize)]
pub(super) struct AccountsReport {
    pub(super) accounts: Vec<AccountRow>,
    /// The one a launch will use, resolved — not the stored id, which can name
    /// an account that has since been removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) active: Option<String>,
    /// No login was ever chosen, so none on the card is the one in use
    /// (`zerocode_core::account::nothing_chosen`). Codex has no such state.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) nothing_chosen: bool,
    /// Who the machine's own login is, when it can be named.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) system_label: Option<String>,
    /// False when this machine has no `claude` to log in with, so the window
    /// can say that instead of offering a button that cannot work.
    pub(super) can_add: bool,
    /// A person's pick that happened but whose receipt the ledger refused —
    /// said beside the list the pick moved, never as a success and never
    /// dropped (t-7538, astra R4). Only the pick road sets it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) switch_unrecorded: Option<String>,
    /// What the pick did with the panes left on another account (t-46106):
    /// moved now, owed at their turn's end, the person's, left — the
    /// toast's four counts. Only the pick road sets it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) switched: Option<crate::account_switch::SwitchCensus>,
}

#[derive(Serialize)]
pub(super) struct AccountRow {
    pub(super) id: String,
    pub(super) email: String,
    pub(super) label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) organization_name: Option<String>,
    pub(super) organization_uuid: Option<String>,
    pub(super) account_uuid: Option<String>,
    pub(super) organization_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) plan_display_name: Option<String>,
    pub(super) pending: Option<zerocode_core::account::ClaudeIdentity>,
    pub(super) added_at: i64,
    /// False when the directory behind this row has lost its credentials —
    /// deleted by hand, or a state directory restored without them. The row
    /// stays visible and says so rather than vanishing, because a person who
    /// added an account and cannot find it has no way to fix it.
    pub(super) signed_in: bool,
    /// True when the last usage scan RAN as this account and met the CLI's
    /// logged-out screen. `signed_in` asks the directory who it is; only the
    /// CLI can answer whether the token still works, and a row that looks
    /// healthy while every terminal it opens says "Please run /login" is the
    /// bug this reports (live report 2026-08-14, 1-g15).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) login_expired: bool,
}

/// Which account a usage snapshot says has no login, if it says that at all.
///
/// Pure so the decision can be tested without a scan: the two ways to get
/// this wrong are marking on a snapshot that only FAILED (a read error is
/// not a verdict about anybody's credentials) and marking a row the scan
/// never ran as (1-g15).
pub(super) fn signed_out_account(snapshot: Option<&usage::ProviderUsage>) -> Option<&str> {
    snapshot
        .filter(|one| one.status == usage::SIGNED_OUT_STATUS)
        .and_then(|one| one.account.as_deref())
}

pub(super) fn accounts_report(config_root: &Path, local_data_root: &Path) -> AccountsReport {
    let store = accounts::read_store(config_root);
    let active =
        zerocode_core::active_account(&store.accounts, &store.selection).map(|one| one.id.clone());
    // Which account the last scan found logged OUT, if any. One snapshot is
    // kept, so this can only ever mark the account it ran as — which is the
    // one the person is using, and the one the sentence is about.
    let expired = signed_out_account(
        claude_usage_cache(local_data_root)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref(),
    )
    .map(str::to_string);
    AccountsReport {
        accounts: store
            .accounts
            .iter()
            .map(|account| AccountRow {
                id: account.id.clone(),
                email: account.email.clone(),
                label: account.label(),
                organization_name: account.organization_name.clone(),
                organization_uuid: account.organization_uuid.clone(),
                account_uuid: account.account_uuid.clone(),
                organization_type: account.organization_type.clone(),
                plan_display_name: account.plan_display_name.clone(),
                pending: account.pending.clone(),
                added_at: account.added_at,
                signed_in: accounts::signed_in(Path::new(&account.config_dir)),
                login_expired: expired.as_deref() == Some(account.id.as_str()),
            })
            .collect(),
        active,
        nothing_chosen: zerocode_core::account::nothing_chosen(&store.accounts, &store.selection),
        system_label: accounts::system_identity().and_then(|own| own.label()),
        can_add: claude_program().is_some(),
        switch_unrecorded: None,
        switched: None,
    }
}

/// The command that is `claude` on this machine, from the catalogue's own
/// detection — a machine may have it under an alias, and the scan already knows
/// which name it answered to.
pub(super) fn claude_program() -> Option<String> {
    agent_program("claude")
}

/// The same question for any agent the catalogue detects.
pub(super) fn agent_program(agent: &str) -> Option<String> {
    detected_agents(false)
        .into_iter()
        .find(|row| row.id == agent && row.installed)
        .and_then(|row| row.found_as)
}

/// The Codex accounts panel: the rows, the selection, and who the machine's
/// own login is.
///
/// The last one is the difference from the Claude report. Codex has a real
/// system default — selecting no account means `~/.codex`, live and never
/// written (Orca's `resolveSystemDefaultIdentity`, out/main/index.js:215812) —
/// so the window has to be able to draw that as a row a person can choose, and
/// to say whose login it is.
pub(super) fn codex_accounts_report(config_root: &Path) -> CodexAccountsReport {
    let store = codex_accounts::read_store(config_root);
    let active = zerocode_core::codex_account::active_account(&store.accounts, &store.selection)
        .map(|one| one.id.clone());
    let (system_kind, system) = match codex_accounts::system_identity() {
        Some((kind, identity)) => (Some(kind), Some(identity)),
        None => (None, None),
    };
    CodexAccountsReport {
        accounts: store
            .accounts
            .iter()
            .map(|account| CodexAccountRow {
                id: account.id.clone(),
                label: account.label(),
                email: account.email.clone(),
                workspace_label: account.workspace_label.clone(),
                added_at: account.added_at,
                signed_in: codex_accounts::signed_in(Path::new(&account.home_dir)),
                // False here, filled by the window from `verify_codex_accounts`
                // a moment later. The Claude pair also SEEDS this from its
                // usage snapshot so the first paint can already be right —
                // deliberately not copied, because that seed can only ever
                // mark the one account the last scan ran as, while the oracle
                // answers for every row. The cost is that a dead login shows
                // one paint late; the gain is that it shows at all for the
                // rows nobody has run yet.
                login_expired: false,
            })
            .collect(),
        active,
        system_label: system
            .as_ref()
            .and_then(zerocode_core::codex_account::CodexIdentity::label),
        system_kind: system_kind.map(|kind| match kind {
            zerocode_core::codex_account::AuthKind::Oauth => "oauth",
            zerocode_core::codex_account::AuthKind::ApiKey => "api-key",
            zerocode_core::codex_account::AuthKind::None => "none",
        }),
        can_add: agent_program("codex").is_some(),
    }
}

#[derive(Serialize)]
pub(super) struct CodexAccountsReport {
    pub(super) accounts: Vec<CodexAccountRow>,
    /// `None` means the machine's own login — a state, not a gap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) active: Option<String>,
    /// Who `~/.codex` is signed in as, when it can be named.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) system_label: Option<String>,
    /// `oauth`, `api-key`, or absent when the machine has no Codex login.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) system_kind: Option<&'static str>,
    pub(super) can_add: bool,
}

#[derive(Serialize)]
pub(super) struct CodexAccountRow {
    pub(super) id: String,
    /// What the row says: the email with its workspace, or the workspace, or
    /// that this is a key login — never nothing.
    pub(super) label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) workspace_label: Option<String>,
    pub(super) added_at: i64,
    pub(super) signed_in: bool,
    /// Set by the window from `verify_codex_accounts`, never by the store.
    /// `signed_in` only says `auth.json` has something in it, and a token
    /// that DIED leaves that file untouched — the two facts are independent
    /// and the row needs both (the Claude pair's `login_expired`, 1-g15).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) login_expired: bool,
}

/* ---- agent event hooks ----------------------------------------------------
 *
 * The other half of what Orca calls hooks (the first is `zerocode.yaml`'s
 * repository scripts, §1-ay): the bridge an agent CLI reports its own lifecycle
 * to. See `hooks.rs` for the policy and `zerocode-hookd` for the server, the
 * scripts and the installers. */

/// The nonce a launched agent reports under.
///
/// Not a secret — the bridge's token is the secret — so the terminal id plus a
/// process-lifetime counter is enough: all this has to do is DIFFER between two
/// occupants of the same pane, and never repeat within one run of the app.
pub(super) fn new_launch_token(term: TermId) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("lt{term}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Which agents this machine actually has, as slugs the installer understands.
pub(super) fn installed_agent_slugs() -> Vec<String> {
    detected_agents(false)
        .into_iter()
        .filter(|row| row.installed)
        .map(|row| row.id.to_string())
        .collect()
}

/// Whether hooks are on, and what each managed agent's config currently says.
#[derive(Serialize)]
pub(super) struct HooksReport {
    pub(super) enabled: bool,
    /// True once the bridge is listening. False on a machine where the bind or
    /// the token read failed, which is worth saying: the entries are installed
    /// and nothing will arrive.
    pub(super) listening: bool,
    pub(super) agents: Vec<zerocode_hookd::install::HookStatus>,
}

pub(super) fn hooks_report_of(state: &AppState) -> HooksReport {
    let config = state.config_root();
    HooksReport {
        enabled: hooks::hooks_enabled(config),
        listening: hooks::bridge().is_some(),
        agents: hooks::statuses(config, state.local_data_root()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerocode_core::account_autoswitch::{
        AutoSwitchMode, CODEX_ACCOUNT_AUTOSWITCH, Decision, SwitchReason, Unfit,
    };
    use zerocode_core::codex_account::{AUTH_FILE, CodexAccount, CodexSelection};

    fn codex_account(
        root: &Path,
        id: &str,
        email: &str,
        provider_account_id: &str,
        with_auth: bool,
    ) -> CodexAccount {
        let home_dir = codex_accounts::account_home(root, id).expect("valid account home");
        std::fs::create_dir_all(&home_dir).expect("create home dir");
        if with_auth {
            std::fs::write(
                home_dir.join(AUTH_FILE),
                format!(r#"{{"OPENAI_API_KEY":"sk-fixture-{id}"}}"#),
            )
            .expect("write fixture auth");
        }
        CodexAccount {
            id: id.to_string(),
            email: Some(email.to_string()),
            workspace_label: None,
            provider_account_id: Some(provider_account_id.to_string()),
            home_dir: home_dir.to_string_lossy().into_owned(),
            added_at: 0,
        }
    }

    fn codex_snapshot(
        account_id: &str,
        session_used: u8,
        weekly_used: u8,
        now_ms: i64,
    ) -> usage::ProviderUsage {
        usage::ProviderUsage {
            provider: "codex".to_string(),
            session: Some(usage::UsageWindow {
                used_percent: session_used,
                window_minutes: 300,
                resets_at: Some(now_ms + 3_600_000),
                reset_description: None,
            }),
            weekly: Some(usage::UsageWindow {
                used_percent: weekly_used,
                window_minutes: 10_080,
                resets_at: Some(now_ms + 5 * 86_400_000),
                reset_description: None,
            }),
            fable_weekly: None,
            monthly: None,
            buckets: None,
            updated_at: now_ms,
            error: None,
            status: "ok".to_string(),
            failure_kind: None,
            retry_at_ms: None,
            plan_type: Some("plus".to_string()),
            reset_credits: None,
            account: Some(account_id.to_string()),
        }
    }

    fn seed_codex_accounts(config: &Path, accounts: Vec<CodexAccount>, active: Option<&str>) {
        let store = codex_accounts::CodexAccountStore {
            accounts,
            selection: CodexSelection {
                active: active.map(str::to_string),
            },
        };
        codex_accounts::write_store(config, &store).expect("write codex store");
    }

    fn seed_two_codex_accounts(config: &Path, local: &Path, active: &str) {
        seed_codex_accounts(
            config,
            vec![
                codex_account(local, "c1", "first@example.com", "acct-1", true),
                codex_account(local, "c2", "second@example.com", "acct-2", true),
            ],
            Some(active),
        );
    }

    #[test]
    fn codex_plan_off_stays_and_ask_proposes_without_switching() {
        let config = tempfile::tempdir().expect("config dir");
        let local = tempfile::tempdir().expect("local dir");
        let now = 1_700_000_000_000;
        seed_two_codex_accounts(config.path(), local.path(), "c1");
        land_codex_account_usage(local.path(), "c1", &codex_snapshot("c1", 94, 20, now));
        land_codex_account_usage(local.path(), "c2", &codex_snapshot("c2", 12, 15, now));

        let off_plan = compute_codex_plan(config.path(), local.path(), AutoSwitchMode::Off, now);
        assert_eq!(off_plan.decision, Decision::Stay { why: "off" });
        assert_eq!(
            codex_accounts::read_store(config.path())
                .selection
                .active
                .as_deref(),
            Some("c1")
        );

        let (ask_plan, switched) =
            evaluate_codex_autoswitch(config.path(), local.path(), AutoSwitchMode::Ask, now);
        assert!(!switched);
        assert_eq!(
            ask_plan.decision,
            Decision::Switch {
                from: "c1".to_string(),
                to: "c2".to_string(),
                reason: SwitchReason::NearLimit {
                    window: "session".to_string(),
                    used_percent: 94,
                },
            }
        );
        assert_eq!(
            codex_accounts::read_store(config.path())
                .selection
                .active
                .as_deref(),
            Some("c1")
        );
    }

    #[test]
    fn codex_apply_switch_refuses_stale_token_and_switches_on_valid_token() {
        let config = tempfile::tempdir().expect("config dir");
        let local = tempfile::tempdir().expect("local dir");
        let now = 1_700_000_000_000;
        seed_two_codex_accounts(config.path(), local.path(), "c1");
        land_codex_account_usage(local.path(), "c1", &codex_snapshot("c1", 93, 25, now));
        land_codex_account_usage(local.path(), "c2", &codex_snapshot("c2", 8, 10, now));

        let plan = compute_codex_plan(config.path(), local.path(), AutoSwitchMode::Ask, now);
        assert!(matches!(plan.decision, Decision::Switch { .. }));

        let err = apply_codex_account_switch_at(
            config.path(),
            local.path(),
            AutoSwitchMode::Ask,
            "stale-token",
            now,
        )
        .expect_err("stale token must be refused");
        assert!(err.contains("변경"));
        assert_eq!(
            codex_accounts::read_store(config.path())
                .selection
                .active
                .as_deref(),
            Some("c1")
        );

        let updated = apply_codex_account_switch_at(
            config.path(),
            local.path(),
            AutoSwitchMode::Ask,
            &plan.token,
            now,
        )
        .expect("valid token switches account");
        assert_eq!(updated.active.as_deref(), Some("c2"));
        assert_eq!(updated.last_switch_ms, Some(now));
        assert_eq!(updated.decision, Decision::Stay { why: "cooldown" });
        assert_eq!(
            codex_accounts::read_store(config.path())
                .selection
                .active
                .as_deref(),
            Some("c2")
        );
    }

    #[test]
    fn codex_auto_mode_switches_to_healthier_account_and_records_cooldown() {
        let config = tempfile::tempdir().expect("config dir");
        let local = tempfile::tempdir().expect("local dir");
        let now = 1_700_000_000_000;
        seed_two_codex_accounts(config.path(), local.path(), "c1");
        land_codex_account_usage(local.path(), "c1", &codex_snapshot("c1", 95, 20, now));
        land_codex_account_usage(local.path(), "c2", &codex_snapshot("c2", 15, 10, now));

        let (plan, switched) =
            evaluate_codex_autoswitch(config.path(), local.path(), AutoSwitchMode::Auto, now);
        assert!(switched);
        assert_eq!(plan.active.as_deref(), Some("c2"));
        assert_eq!(plan.last_switch_ms, Some(now));
        assert_eq!(
            codex_accounts::read_store(config.path())
                .selection
                .active
                .as_deref(),
            Some("c2")
        );

        // Inside cooldown window, a subsequent drop on c2 does not bounce back immediately.
        land_codex_account_usage(
            local.path(),
            "c2",
            &codex_snapshot("c2", 95, 10, now + 1_000),
        );
        let (cooled, switched_again) = evaluate_codex_autoswitch(
            config.path(),
            local.path(),
            AutoSwitchMode::Auto,
            now + 1_000,
        );
        assert!(!switched_again);
        assert_eq!(cooled.decision, Decision::Stay { why: "cooldown" });
    }

    #[test]
    fn codex_person_pick_is_respected_until_walled() {
        let config = tempfile::tempdir().expect("config dir");
        let local = tempfile::tempdir().expect("local dir");
        let now = 1_700_000_000_000;
        seed_two_codex_accounts(config.path(), local.path(), "c1");
        remember_codex_pick(
            local.path(),
            Some(&crate::account_switch::PersonPick {
                account: "c1".to_string(),
                at_ms: now - 5_000,
            }),
        );
        land_codex_account_usage(local.path(), "c1", &codex_snapshot("c1", 95, 20, now));
        land_codex_account_usage(local.path(), "c2", &codex_snapshot("c2", 10, 10, now));

        let (held, switched) =
            evaluate_codex_autoswitch(config.path(), local.path(), AutoSwitchMode::Auto, now);
        assert!(!switched);
        assert_eq!(held.decision, Decision::Stay { why: "picked" });
        assert!(held.picked_at_ms.is_some());

        // At 100% (wall), Auto switches even on a person-picked account and clears the pick.
        land_codex_account_usage(
            local.path(),
            "c1",
            &codex_snapshot("c1", 100, 20, now + 2_000),
        );
        let (moved, switched_at_wall) = evaluate_codex_autoswitch(
            config.path(),
            local.path(),
            AutoSwitchMode::Auto,
            now + 2_000,
        );
        assert!(switched_at_wall);
        assert_eq!(moved.active.as_deref(), Some("c2"));
        assert!(codex_person_pick(local.path()).is_none());
    }

    #[test]
    fn codex_autoswitch_mode_settings_load_is_backward_compatible() {
        let legacy_json = r#"{"theme":"dark","claude_autoswitch_mode":"auto"}"#;
        let doc: settings_runtime::SettingsDocument =
            serde_json::from_str(legacy_json).expect("legacy settings deserialize cleanly");
        assert_eq!(doc.codex_autoswitch_mode, AutoSwitchMode::default());

        let configured_json = r#"{"codex_autoswitch_mode":"auto"}"#;
        let configured: settings_runtime::SettingsDocument =
            serde_json::from_str(configured_json).expect("codex_autoswitch_mode deserializes");
        assert_eq!(configured.codex_autoswitch_mode, AutoSwitchMode::Auto);
    }

    /// The plan, the gauge's landing and an account's removal share one map
    /// per data root: a file written before this process asked is read by
    /// whichever of them asks first, and every change lands in that file.
    #[test]
    fn codex_account_usage_reads_lands_and_forgets_through_one_store() {
        let local = tempfile::tempdir().expect("local dir");
        let now = 1_700_000_000_000;
        let earlier = HashMap::from([("c1".to_string(), codex_snapshot("c1", 40, 20, now))]);
        std::fs::write(
            codex_account_usage_file(local.path()),
            serde_json::to_string(&earlier).expect("serialize usage"),
        )
        .expect("write usage file");
        let ids = |map: HashMap<String, usage::ProviderUsage>| {
            let mut held: Vec<String> = map.into_keys().collect();
            held.sort();
            held
        };
        let on_disk = || {
            let text = std::fs::read_to_string(codex_account_usage_file(local.path()))
                .expect("read usage file");
            serde_json::from_str::<HashMap<String, usage::ProviderUsage>>(&text)
                .expect("parse usage file")
        };

        land_codex_account_usage(local.path(), "c2", &codex_snapshot("c2", 10, 5, now));
        assert_eq!(
            ids(read_codex_account_usage_map(local.path())),
            ["c1", "c2"]
        );
        assert_eq!(ids(on_disk()), ["c1", "c2"]);

        forget_codex_account_usage(local.path(), "c1");
        assert_eq!(ids(read_codex_account_usage_map(local.path())), ["c2"]);
        assert_eq!(ids(on_disk()), ["c2"]);
    }

    /// An account nobody is using keeps the reading it was left with, and the
    /// answer gives every account its own: a row with none says so instead of
    /// borrowing the selected one's.
    #[test]
    fn every_codex_account_answers_with_its_own_last_reading() {
        let config = tempfile::tempdir().expect("config dir");
        let local = tempfile::tempdir().expect("local dir");
        let now = 1_700_000_000_000;
        seed_two_codex_accounts(config.path(), local.path(), "c1");
        land_codex_account_usage(local.path(), "c2", &codex_snapshot("c2", 12, 15, now));

        let report =
            codex_account_usage_report(config.path(), local.path(), AutoSwitchMode::Ask, now);
        let said: Vec<_> = report
            .accounts
            .iter()
            .map(|row| {
                let session = row.usage.as_ref().and_then(|held| held.session.as_ref());
                (
                    row.id.as_str(),
                    row.active,
                    session.map(|window| window.used_percent),
                )
            })
            .collect();
        assert_eq!(said, [("c1", true, None), ("c2", false, Some(12))]);
        assert_eq!(report.plan.active.as_deref(), Some("c1"));
        assert!(!report.fetching);
    }

    /// The gauge's own move and an accepted proposal leave the same trail:
    /// the cooldown starts, the person's earlier pick stops holding and the
    /// gauge's figure for the account it left is gone.
    #[test]
    fn codex_auto_and_accepted_switches_leave_the_same_trail() {
        let now = 1_700_000_000_000;
        for accepted in [false, true] {
            let config = tempfile::tempdir().expect("config dir");
            let local = tempfile::tempdir().expect("local dir");
            seed_two_codex_accounts(config.path(), local.path(), "c1");
            remember_codex_pick(
                local.path(),
                Some(&crate::account_switch::PersonPick {
                    account: "c1".to_string(),
                    at_ms: now - 5_000,
                }),
            );
            land_codex_account_usage(local.path(), "c1", &codex_snapshot("c1", 100, 20, now));
            land_codex_account_usage(local.path(), "c2", &codex_snapshot("c2", 10, 10, now));
            std::fs::write(codex_usage_file(local.path()), "{}").expect("write gauge file");

            let plan = if accepted {
                let token =
                    compute_codex_plan(config.path(), local.path(), AutoSwitchMode::Ask, now).token;
                apply_codex_account_switch_at(
                    config.path(),
                    local.path(),
                    AutoSwitchMode::Ask,
                    &token,
                    now,
                )
                .expect("an accepted proposal switches")
            } else {
                let (plan, switched) = evaluate_codex_autoswitch(
                    config.path(),
                    local.path(),
                    AutoSwitchMode::Auto,
                    now,
                );
                assert!(switched);
                plan
            };
            assert_eq!(plan.active.as_deref(), Some("c2"), "accepted: {accepted}");
            assert_eq!(plan.last_switch_ms, Some(now), "accepted: {accepted}");
            assert!(
                codex_person_pick(local.path()).is_none(),
                "accepted: {accepted}"
            );
            assert!(
                !codex_usage_file(local.path()).exists(),
                "accepted: {accepted}"
            );
        }
    }

    #[test]
    fn select_account_rolls_back_active_selection_when_materialize_fails() {
        let config = tempfile::tempdir().expect("config dir");
        let local = tempfile::tempdir().expect("local dir");
        seed_codex_accounts(
            config.path(),
            vec![
                codex_account(local.path(), "c1", "first@example.com", "acct-1", true),
                codex_account(local.path(), "c2", "second@example.com", "acct-2", false),
            ],
            Some("c1"),
        );
        codex_accounts::materialize(config.path(), local.path()).expect("materialize c1");

        let err = codex_accounts::select_account(config.path(), local.path(), Some("c2"))
            .expect_err("missing target auth.json must fail");
        assert!(!err.is_empty());
        assert_eq!(
            codex_accounts::read_store(config.path())
                .selection
                .active
                .as_deref(),
            Some("c1"),
            "failed materialize must roll codex-accounts.json back to the previous active account"
        );
        let runtime_auth =
            std::fs::read_to_string(codex_accounts::runtime_home(local.path()).join(AUTH_FILE))
                .expect("runtime auth stays intact");
        assert!(runtime_auth.contains("sk-fixture-c1"));
    }

    #[test]
    fn compute_codex_plan_never_chooses_unsigned_in_candidate() {
        let config = tempfile::tempdir().expect("config dir");
        let local = tempfile::tempdir().expect("local dir");
        let now = 1_700_000_000_000;
        seed_codex_accounts(
            config.path(),
            vec![
                codex_account(local.path(), "c1", "first@example.com", "acct-1", true),
                codex_account(local.path(), "c2", "second@example.com", "acct-2", false),
            ],
            Some("c1"),
        );
        land_codex_account_usage(local.path(), "c1", &codex_snapshot("c1", 95, 20, now));
        land_codex_account_usage(local.path(), "c2", &codex_snapshot("c2", 5, 5, now));

        let plan = compute_codex_plan(config.path(), local.path(), AutoSwitchMode::Auto, now);
        assert_eq!(
            plan.decision,
            Decision::Stay {
                why: "no_candidate"
            }
        );
        assert!(plan.next.is_none());
        let c2_fitness = plan
            .fitness
            .iter()
            .find(|fit| fit.id == "c2")
            .expect("c2 fitness row");
        assert_eq!(c2_fitness.unfit, Some(Unfit::Unknown));
        assert!(c2_fitness.room_percent.is_none());

        // Adding a signed-in third account picks it rather than the unsigned-in c2.
        seed_codex_accounts(
            config.path(),
            vec![
                codex_account(local.path(), "c1", "first@example.com", "acct-1", true),
                codex_account(local.path(), "c2", "second@example.com", "acct-2", false),
                codex_account(local.path(), "c3", "third@example.com", "acct-3", true),
            ],
            Some("c1"),
        );
        land_codex_account_usage(local.path(), "c3", &codex_snapshot("c3", 30, 15, now));

        let with_c3 = compute_codex_plan(config.path(), local.path(), AutoSwitchMode::Auto, now);
        assert!(matches!(
            with_c3.decision,
            Decision::Switch { ref to, .. } if to == "c3"
        ));
    }

    #[test]
    fn evaluate_codex_autoswitch_logs_failure_and_applies_failure_cooldown() {
        let config = tempfile::tempdir().expect("config dir");
        let local = tempfile::tempdir().expect("local dir");
        let now = 1_700_000_000_000;
        seed_two_codex_accounts(config.path(), local.path(), "c1");
        land_codex_account_usage(local.path(), "c1", &codex_snapshot("c1", 95, 20, now));
        land_codex_account_usage(local.path(), "c2", &codex_snapshot("c2", 5, 5, now));

        // Block runtime_home with a regular file so materialize fails during autoswitch.
        let runtime = codex_accounts::runtime_home(local.path());
        if let Some(parent) = runtime.parent() {
            std::fs::create_dir_all(parent).expect("runtime parent");
        }
        std::fs::write(&runtime, b"blocked").expect("block runtime home");

        let (after_fail, switched) =
            evaluate_codex_autoswitch(config.path(), local.path(), AutoSwitchMode::Auto, now);
        assert!(!switched);
        assert_eq!(after_fail.active.as_deref(), Some("c1"));
        assert_eq!(
            after_fail.decision,
            Decision::Stay {
                why: "no_candidate"
            }
        );
        assert_eq!(
            codex_accounts::read_store(config.path())
                .selection
                .active
                .as_deref(),
            Some("c1")
        );

        let log_text = std::fs::read_to_string(local.path().join(system_runtime::WINDOW_LOG))
            .expect("window event log");
        assert!(log_text.contains("codex autoswitch to c2 failed:"));
        assert!(!log_text.contains("sk-fixture-"));

        // Even after the runtime obstacle is removed, c2 remains excluded inside cooldown.
        std::fs::remove_file(&runtime).expect("unblock runtime home");
        let (during_cooldown, switched_during) = evaluate_codex_autoswitch(
            config.path(),
            local.path(),
            AutoSwitchMode::Auto,
            now + 1_000,
        );
        assert!(!switched_during);
        assert_eq!(
            during_cooldown.decision,
            Decision::Stay {
                why: "no_candidate"
            }
        );
        assert_eq!(
            during_cooldown
                .fitness
                .iter()
                .find(|fit| fit.id == "c2")
                .and_then(|fit| fit.unfit),
            Some(Unfit::Unknown)
        );

        // Once the cooldown window expires, c2 becomes eligible again and switches cleanly.
        let after = now + CODEX_ACCOUNT_AUTOSWITCH.cooldown_ms;
        land_codex_account_usage(local.path(), "c1", &codex_snapshot("c1", 95, 20, after));
        land_codex_account_usage(local.path(), "c2", &codex_snapshot("c2", 5, 5, after));
        let (recovered, switched_after) =
            evaluate_codex_autoswitch(config.path(), local.path(), AutoSwitchMode::Auto, after);
        assert!(switched_after);
        assert_eq!(recovered.active.as_deref(), Some("c2"));
    }

    #[test]
    fn concurrent_apply_codex_account_switch_serializes_through_codex_switch_line() {
        let config = tempfile::tempdir().expect("config dir");
        let local = tempfile::tempdir().expect("local dir");
        let now = 1_700_000_000_000;
        seed_two_codex_accounts(config.path(), local.path(), "c1");
        land_codex_account_usage(local.path(), "c1", &codex_snapshot("c1", 93, 25, now));
        land_codex_account_usage(local.path(), "c2", &codex_snapshot("c2", 8, 10, now));

        let plan = compute_codex_plan(config.path(), local.path(), AutoSwitchMode::Ask, now);
        assert!(matches!(plan.decision, Decision::Switch { .. }));
        let token = plan.token;

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let results: Vec<Result<CodexSwitchPlan, String>> = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..2 {
                let barrier = std::sync::Arc::clone(&barrier);
                let config_root = config.path();
                let local_data_root = local.path();
                let token = token.as_str();
                handles.push(scope.spawn(move || {
                    barrier.wait();
                    apply_codex_account_switch_at(
                        config_root,
                        local_data_root,
                        AutoSwitchMode::Ask,
                        token,
                        now,
                    )
                }));
            }
            handles
                .into_iter()
                .map(|handle| handle.join().expect("switch thread"))
                .collect()
        });

        let ok_plans: Vec<&CodexSwitchPlan> =
            results.iter().filter_map(|r| r.as_ref().ok()).collect();
        let errs: Vec<&String> = results.iter().filter_map(|r| r.as_ref().err()).collect();
        assert_eq!(ok_plans.len(), 1);
        assert_eq!(errs.len(), 1);
        assert_eq!(ok_plans[0].active.as_deref(), Some("c2"));
        assert!(errs[0].contains("변경"));
    }

    #[test]
    fn bot_codex_failover_preserves_manual_pick_and_cooldown_and_invalidates_gauge() {
        let config = tempfile::tempdir().expect("config dir");
        let local = tempfile::tempdir().expect("local dir");
        let now = 1_700_000_000_000;
        seed_codex_accounts(
            config.path(),
            vec![
                codex_account(local.path(), "c1", "first@example.com", "acct-1", true),
                codex_account(local.path(), "c2", "second@example.com", "acct-2", true),
                codex_account(local.path(), "c3", "third@example.com", "acct-3", false),
            ],
            Some("c1"),
        );
        codex_accounts::materialize(config.path(), local.path()).expect("materialize c1");

        let pick = crate::account_switch::PersonPick {
            account: "c1".to_string(),
            at_ms: now - 5_000,
        };
        remember_codex_pick(local.path(), Some(&pick));
        record_codex_last_switch(config.path(), now - 10_000, "c1".to_string());
        std::fs::write(codex_usage_file(local.path()), "{}").expect("write stale gauge");

        let assert_state = |expected_active: &str, expect_gauge_exists: bool| {
            assert_eq!(
                codex_accounts::read_store(config.path())
                    .selection
                    .active
                    .as_deref(),
                Some(expected_active)
            );
            assert_eq!(codex_usage_file(local.path()).exists(), expect_gauge_exists);
            assert_eq!(codex_person_pick(local.path()).as_ref(), Some(&pick));
            assert_eq!(
                codex_last_switch(config.path()),
                Some((now - 10_000, "c1".to_string()))
            );
        };

        // Hold the real Codex switch line once across the bot failover mutations, then
        // release it before calling `evaluate_codex_autoswitch`.
        {
            let codex_line = lock_codex_switch_line();

            // Failure leaves the previous gauge, manual pick, cooldown, and selection intact.
            let err = select_codex_account_for_bot_under_line(
                &codex_line,
                config.path(),
                local.path(),
                "c3",
            )
            .unwrap_err();
            assert_ne!(err, "account_switch_in_flight");
            assert_eq!(err, "계정의 자격 증명을 읽지 못했습니다");
            assert_state("c1", true);
            assert!(!codex_switch_failure_active(config.path(), "c3", now));

            // Success moves to backup, clears the stale gauge, and preserves pick and cooldown.
            select_codex_account_for_bot_under_line(&codex_line, config.path(), local.path(), "c2")
                .expect("bot failover to c2");
            assert_state("c2", false);
            assert!(
                compute_codex_plan(config.path(), local.path(), AutoSwitchMode::Auto, now)
                    .picked_at_ms
                    .is_none()
            );

            // Returning to the manual account invalidates the backup gauge and restores pick policy.
            std::fs::write(codex_usage_file(local.path()), "{}").expect("write backup gauge");
            select_codex_account_for_bot_under_line(&codex_line, config.path(), local.path(), "c1")
                .expect("bot return to c1");
            assert_state("c1", false);
        }

        let after_cooldown = now + CODEX_ACCOUNT_AUTOSWITCH.cooldown_ms;
        land_codex_account_usage(
            local.path(),
            "c1",
            &codex_snapshot("c1", 95, 20, after_cooldown),
        );
        land_codex_account_usage(
            local.path(),
            "c2",
            &codex_snapshot("c2", 10, 10, after_cooldown),
        );
        let (plan, switched) = evaluate_codex_autoswitch(
            config.path(),
            local.path(),
            AutoSwitchMode::Auto,
            after_cooldown,
        );
        assert!(!switched);
        assert_eq!(plan.picked_at_ms, Some(pick.at_ms));
        assert_eq!(plan.decision, Decision::Stay { why: "picked" });
    }
}
