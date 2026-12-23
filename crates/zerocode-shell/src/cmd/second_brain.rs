//! Second-brain vault integration commands.

use crate::*;

const SECOND_BRAIN_SKILL: &str = "second-brain";
const QUICK_COMMAND_PREFIX: &str = "second-brain";
/// The refusal of a switch that needs a saved vault to mean anything.
const VAULT_FIRST: &str = "볼트를 먼저 세팅해 주세요";
/// Who read a page, as a raw file's `by:` says it when the door names no pane
/// this window holds.
const UNKNOWN_READER: &str = "zerocode-browser";

#[derive(Clone, Serialize)]
pub(crate) struct SecondBrainReport {
    saved_path: String,
    vaults: Vec<zerocode_core::second_brain::DetectedVault>,
    vault: Option<zerocode_core::second_brain::VaultStatus>,
    obsidian_installed: bool,
    created: Vec<String>,
    quick_commands_added: usize,
    skill_installs: Vec<zerocode_core::skill_install::SkillInstallOutcome>,
    /// What each detected agent's GLOBAL instructions say about the vault —
    /// the card's 「전역 연결」 line. Read-only on the status road, written on
    /// setup and on 「다시 연결」.
    guides: Vec<zerocode_core::second_brain::GuideOutcome>,
    /// What each copy of the second-brain skill is, in every home an installed
    /// agent reads, the window's own among them: the card's 「스킬」 line.
    skill_copies: Vec<zerocode_core::skill_install::SkillCopy>,
    /// The opt-in: the skill's weekly review as a window job in the vault.
    weekly_review_enabled: bool,
    /// What the window's automation list holds of that job — only while the
    /// switch is on.
    weekly_review: Option<WeeklyReviewReceipt>,
    /// The saved vault's daily raw ingest: the card's 「매일 취합」 line
    /// (t-77381). `None` while no vault is saved.
    daily_ingest: Option<DailyIngestReport>,
}

/* ---- the weekly review as a window job ------------------------------------
 *
 * The prose half of the lint (`second_brain_lint` is the deterministic half):
 * the skill's 「주간 리뷰」, run by the window's own scheduler as one more job
 * in its automation list — the vault as its workspace, zo as its agent, its
 * pane closed once the turn ends (t-77377). It was a zo cron record in the
 * vault's registry, which fired only while a zo pane sat idle in the vault,
 * and nobody keeps one there: the record never opened a turn. A window job
 * fires whenever the window runs, writes its history, says when it was
 * missed, and is listed with the person's other jobs. What is spelled here is
 * nothing — the id, the schedule and the prompt are
 * `zerocode_core::second_brain`'s. */

/// The weekly review's job as the card shows it: whether the window holds it
/// for the saved vault, whether it is on, and when it runs next and ran last —
/// local minutes, the scheduler's own clock, so the card and the automation
/// list say the same.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct WeeklyReviewReceipt {
    pub(crate) registered: bool,
    pub(crate) enabled: bool,
    pub(crate) next_run_at: Option<i64>,
    pub(crate) last_run_at: Option<i64>,
}

/// The job's standing for the card, from the store: a job switched off or
/// deleted on the automation screen says so here rather than the card
/// promising a run, and one still pointed at another vault is not this
/// vault's review.
pub(crate) fn weekly_review_status(
    vault: &Path,
    automations: &[Automation],
    now: LocalMinute,
) -> WeeklyReviewReceipt {
    let job = automations.iter().find(|job| {
        job.id == zerocode_core::second_brain::WEEKLY_REVIEW_AUTOMATION_ID
            && Path::new(&job.workspace) == vault
    });
    WeeklyReviewReceipt {
        registered: job.is_some(),
        enabled: job.is_some_and(|job| job.enabled),
        next_run_at: job
            .and_then(|job| job.next_unconsumed_run(now))
            .map(|turn| turn.epoch_minutes),
        last_run_at: job.and_then(|job| job.last_run_at),
    }
}

/// The weekly review as a window job in `vault`: a fresh zo session each
/// week, its pane closed once the turn ends — the review asks nothing and
/// nobody is watching. A day of grace where a job's default is an hour:
/// Sunday 06:00 is an hour a laptop is often shut, a review opened when it
/// wakes that day is still the week's, and the next one is six days off.
fn weekly_review_job(vault: &Path) -> Automation {
    Automation {
        id: zerocode_core::second_brain::WEEKLY_REVIEW_AUTOMATION_ID.to_string(),
        name: "세컨드 브레인 주간 리뷰".to_string(),
        enabled: true,
        workspace: vault.to_string_lossy().into_owned(),
        workspace_mode: zerocode_core::WorkspaceMode::Existing,
        base_branch: None,
        agent: Some("zo".to_string()),
        prompt: zerocode_core::second_brain::weekly_review_prompt(vault),
        command: String::new(),
        reuse_session: false,
        schedule: zerocode_core::second_brain::weekly_review_schedule(),
        precheck: String::new(),
        precheck_timeout_seconds: 60,
        missed_run_grace_minutes: 24 * 60,
        evidence: zerocode_core::EvidencePolicy::Prompt,
        close_when_done: true,
        last_run_at: None,
        armed_at: None,
        asked: None,
        flow: None,
    }
}

/// The switch's store half, off the async thread. On writes the job through
/// the automation editor's own save — checked, armed and locked like one the
/// person typed, its last run kept — and off takes it away with its history,
/// by the door the editor's delete uses.
pub(crate) fn set_weekly_review_in(
    config_root: &Path,
    local_data_root: &Path,
    vault: &Path,
    enabled: bool,
) -> Result<(), String> {
    if enabled {
        super::review::save_automation_in(
            config_root,
            weekly_review_job(vault),
            super::review::Approval::AsWritten,
        )
    } else {
        delete_automation_and_run_history(
            config_root,
            local_data_root,
            zerocode_core::second_brain::WEEKLY_REVIEW_AUTOMATION_ID,
        )
    }
}

/// At boot, a switch an older build turned on: it stood for a zo cron record
/// that never fired, and this build's switch stands for a job. Writes the job
/// when none stands for `vault` — one already there is left as the person may
/// have edited it — and answers whether it wrote, so the old record is
/// retired once.
pub(crate) fn adopt_weekly_review_in(config_root: &Path, vault: &Path) -> Result<bool, String> {
    let standing = stored_automations(config_root).iter().any(|job| {
        job.id == zerocode_core::second_brain::WEEKLY_REVIEW_AUTOMATION_ID
            && Path::new(&job.workspace) == vault
    });
    if standing {
        return Ok(false);
    }
    super::review::save_automation_in(
        config_root,
        weekly_review_job(vault),
        super::review::Approval::AsWritten,
    )?;
    Ok(true)
}

/// Give a review job nobody edited this build's words. The job holds a copy made
/// when its switch was turned on, so no later fix to them reached it. Its hour,
/// its own switch and its last run stay.
fn renew_weekly_review_words_in(config_root: &Path, vault: &Path) -> Result<(), String> {
    let _store = automation_store_domain();
    let mut rows = stored_automations(config_root);
    let Some(job) = rows.iter_mut().find(|job| {
        job.id == zerocode_core::second_brain::WEEKLY_REVIEW_AUTOMATION_ID
            && Path::new(&job.workspace) == vault
            && zerocode_core::second_brain::is_an_earlier_weekly_review(&job.prompt, vault)
    }) else {
        return Ok(());
    };
    job.prompt = zerocode_core::second_brain::weekly_review_prompt(vault);
    write_automations(config_root, &rows)
}

/// At boot, the review's job as the saved switch says (t-77377). A switch an
/// older build turned on is moved to a job once, and the move is written in
/// the legacy-migration ledger (t-77713): after it a boot writes no job where
/// none stands — one deleted on the automation screen stays deleted — and
/// only follows a job still on the vault saved before. Answers whether it
/// wrote the job, so the old zo cron record is retired.
pub(crate) fn weekly_review_at_boot(
    settings: &settings::SettingsRepository,
    config_root: &Path,
    vault: &Path,
    switch_on: bool,
) -> Result<bool, String> {
    if !switch_on {
        return Ok(false);
    }
    renew_weekly_review_words_in(config_root, vault)?;
    if legacy_migration_completed(settings, LegacyMigration::WeeklyReviewJob)? {
        let elsewhere = stored_automations(config_root).iter().any(|job| {
            job.id == zerocode_core::second_brain::WEEKLY_REVIEW_AUTOMATION_ID
                && Path::new(&job.workspace) != vault
        });
        if !elsewhere {
            return Ok(false);
        }
        return adopt_weekly_review_in(config_root, vault);
    }
    let wrote = adopt_weekly_review_in(config_root, vault)?;
    complete_legacy_migration(settings, LegacyMigration::WeeklyReviewJob)?;
    Ok(wrote)
}

/// Take away the zo cron record the weekly review was before it was a window
/// job, so it cannot also open a turn from a zo pane idle in the vault.
/// Best-effort: a machine without `zo` holds no such record, and a vault that
/// never had one answers that nothing was removed.
fn retire_review_cron(vault: &Path) {
    let marker = zerocode_core::second_brain::WEEKLY_REVIEW_CRON_MARKER;
    let _ = zo_cron(vault, &["remove", "--description", marker]);
}

/// Run `zo cron <args>` in `cwd` and read its JSON receipt. `Command::output`
/// waits the child — no bare child is left for the reaper to find.
fn zo_cron(cwd: &Path, args: &[&str]) -> Result<serde_json::Value, String> {
    let zo = zerocode_pty::ZoBinary::discover().ok_or("zo를 찾을 수 없습니다")?;
    let output = crate::proc::quiet_command(&zo.path)
        .arg("cron")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("zo cron을 실행하지 못했습니다: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let said = stderr.trim();
        return Err(if said.is_empty() {
            format!("zo cron이 {}(으)로 끝났습니다", output.status)
        } else {
            said.to_string()
        });
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("zo cron의 영수증을 읽지 못했습니다: {error}"))
}

/// Turn the weekly review on or off: the window's job first, the setting only
/// once that is written — a switch that reads "on" while no job stands would
/// be the card promising a turn nobody opens. Either way the zo cron record
/// the review used to be is retired, so it cannot also fire from a zo pane
/// idle in the vault. The person's alone (`PERSON_ONLY_COMMANDS`), as the
/// jobs it is written among are.
#[tauri::command]
pub(crate) async fn set_second_brain_weekly_review(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<SettingsSnapshot, String> {
    let saved = load_settings_resilient(state.settings())
        .document
        .second_brain_vault;
    let Some(vault) = saved_vault(&saved) else {
        return Err(VAULT_FIRST.to_string());
    };
    let config_root = state.config_root().to_path_buf();
    let local_data_root = state.local_data_root().to_path_buf();
    let settings = state.settings().clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        set_weekly_review_in(&config_root, &local_data_root, &vault, enabled)?;
        // A switch turned with this build leaves no older switch for a boot
        // to move: a job deleted on the automation screen stays deleted.
        complete_legacy_migration(&settings, LegacyMigration::WeeklyReviewJob)?;
        retire_review_cron(&vault);
        Ok(())
    })
    .await
    .map_err(|join| join.to_string())??;
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::SECOND_BRAIN_WEEKLY_REVIEW],
        move |settings| {
            settings.second_brain_weekly_review = enabled;
            Ok(())
        },
    )
}

/// The raw inbox feed's switch (t-43992 unit 1). Turning it on needs a saved
/// vault — "on" with nowhere to land would promise files that never come;
/// turning it off never does.
#[tauri::command]
pub(crate) async fn set_second_brain_raw_capture(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<SettingsSnapshot, String> {
    let saved = load_settings_resilient(state.settings())
        .document
        .second_brain_vault;
    if enabled && saved_vault(&saved).is_none() {
        return Err(VAULT_FIRST.to_string());
    }
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::SECOND_BRAIN_RAW_CAPTURE],
        move |settings| {
            settings.second_brain_raw_capture = enabled;
            Ok(())
        },
    )
}

/// Hand a page an agent read whole to the raw inbox feed (t-43992 unit 1).
///
/// Nothing happens without a vault, and the vault is the one this window
/// published for its panes — read here, where the read runs, so a window with
/// no vault pays nothing. Everything else — the person's switch in the
/// settings file, the scan of `raw/`, the write — runs on a blocking thread of
/// its own: the agent's answer never waits on a vault.
pub(crate) fn feed_read_page(
    app: &AppHandle,
    pane: Option<&str>,
    report: &crate::cmd::browser::BrowserReadReport,
) {
    let Some(vault) = hooks::second_brain_vault() else {
        return;
    };
    let by = pane
        .and_then(|key| crate::artifact_runtime::held_pane(app, key))
        .map_or_else(
            || UNKNOWN_READER.to_string(),
            |held| match held.facts.agent {
                Some(agent) => format!("{agent} · {}", held.key),
                None => held.key,
            },
        );
    let app = app.clone();
    let (url, title, text) = (
        report.url.clone(),
        report.title.clone(),
        report.text.clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        if !load_settings_resilient(state.settings())
            .document
            .second_brain_raw_capture
        {
            return;
        }
        let page = zerocode_core::second_brain_feed::Capture {
            url: &url,
            title: &title,
            text: &text,
            by: &by,
        };
        let offset_minutes =
            i32::try_from(crate::automation_runtime::local_offset_secs() / 60).unwrap_or_default();
        // The file and the vault health card are the record of what landed;
        // the window's log says only that something failed, never the page.
        if let Err(error) = zerocode_core::second_brain_feed::feed(
            Some(Path::new(&vault)),
            true,
            &page,
            crate::project_runtime::now_epoch_ms(),
            offset_minutes,
        ) {
            eprintln!("[second-brain] raw feed failed: {error}");
        }
    });
}

struct SetupWork {
    outcome: zerocode_core::second_brain::SetupOutcome,
    quick_commands_added: usize,
    skill_installs: Vec<zerocode_core::skill_install::SkillInstallOutcome>,
    guides: Vec<zerocode_core::second_brain::GuideOutcome>,
    skill_copies: Vec<zerocode_core::skill_install::SkillCopy>,
}

use crate::skills_runtime::installed_agents;

fn obsidian_config(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    return home.join("Library/Application Support/obsidian/obsidian.json");
    #[cfg(target_os = "windows")]
    return std::env::var_os("APPDATA").map_or_else(
        || home.join("AppData/Roaming/obsidian/obsidian.json"),
        |root| PathBuf::from(root).join("obsidian/obsidian.json"),
    );
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    home.join(".config/obsidian/obsidian.json")
}

fn obsidian_is_installed(home: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        Path::new("/Applications/Obsidian.app").is_dir()
            || home.join("Applications/Obsidian.app").is_dir()
    }
    #[cfg(target_os = "windows")]
    {
        let _ = home;
        std::env::var_os("LOCALAPPDATA")
            .is_some_and(|root| PathBuf::from(root).join("Obsidian/Obsidian.exe").is_file())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        ["/usr/bin/obsidian", "/usr/local/bin/obsidian"]
            .iter()
            .any(|path| Path::new(path).is_file())
    }
}

/* ---- the daily ingest, as the card reads it --------------------------------
 *
 * The 「raw 자동 취합」 template (`AUTO_TEMPLATES` in `ui/shell-settings.js`)
 * is a window automation whose workspace is the vault, and the record keeps
 * no template id. So the vault's daily ingest is the job that works in the
 * saved vault and whose prompt names `raw/` — the shape the template writes,
 * and the shape an ingest prompt a person writes for themselves takes. When
 * that job was switched off on 10-19 the card said nothing, and the vault
 * went eight days without an ingest before anybody asked (t-77381). */

/// The saved vault's daily ingest: the card's 「매일 취합」 line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DailyIngestReport {
    /// The job, or `None` when no job ingests the vault — the card's switch
    /// then makes one from the template instead of turning one on.
    pub(crate) automation_id: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) enabled: bool,
    /// Local minutes since the epoch of its last run; `None` if it never ran.
    pub(crate) last_run_at: Option<i64>,
    /// The first occurrence the job left unmade since it last ran or was
    /// switched on, once that is more than a day old: on, and still a day
    /// behind its schedule.
    pub(crate) overdue_since: Option<i64>,
}

/// The daily ingest of `vault` among `automations`, at `now`. Of several jobs
/// that ingest it, one that is on, and of those the one that ran last. The
/// weekly review reads `raw/` too, and is not one (t-77713).
pub(crate) fn daily_ingest_report(
    vault: &Path,
    automations: &[Automation],
    now: LocalMinute,
) -> DailyIngestReport {
    let Some(job) = automations
        .iter()
        .filter(|job| {
            Path::new(&job.workspace) == vault
                && names_raw(&job.prompt)
                && job.id != zerocode_core::second_brain::WEEKLY_REVIEW_AUTOMATION_ID
        })
        .max_by_key(|job| (job.enabled, job.last_run_at))
    else {
        return DailyIngestReport {
            automation_id: None,
            name: None,
            enabled: false,
            last_run_at: None,
            overdue_since: None,
        };
    };
    DailyIngestReport {
        automation_id: Some(job.id.clone()),
        name: Some(job.name.clone()),
        enabled: job.enabled,
        last_run_at: job.last_run_at,
        overdue_since: first_unmade_turn(job).filter(|turn| now.epoch_minutes - turn > 24 * 60),
    }
}

/// The first occurrence after the job last ran or was switched on, the floor
/// `Automation::missed_past_grace` counts from; `None` while it is off or has
/// neither.
fn first_unmade_turn(job: &Automation) -> Option<i64> {
    if !job.enabled {
        return None;
    }
    let floor = job.last_run_at.max(job.armed_at)?;
    zerocode_core::Cron::parse(&job.schedule.to_cron())?
        .next_after(LocalMinute {
            epoch_minutes: floor.saturating_add(1),
        })
        .map(|turn| turn.epoch_minutes)
}

/// Whether `prompt` names the vault's `raw/` folder as a word of its own.
fn names_raw(prompt: &str) -> bool {
    prompt.match_indices("raw/").any(|(at, _)| {
        !prompt[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
    })
}

/// The card's whole answer. `guides` is the caller's because the two roads
/// that ask for it are asking different questions — status READS the agents'
/// global instructions, 「다시 연결」 and 세팅 WRITE them — and computing it
/// here as well would walk `PATH` for every agent a second time on the roads
/// that already know.
pub(crate) fn second_brain_report(
    home: &Path,
    config_root: &Path,
    saved_path: String,
    selected_path: Option<String>,
    guides: Vec<zerocode_core::second_brain::GuideOutcome>,
    skill_copies: Vec<zerocode_core::skill_install::SkillCopy>,
    weekly_review_enabled: bool,
) -> SecondBrainReport {
    let vaults = zerocode_core::second_brain::detected_vaults(&obsidian_config(home));
    let selected = selected_path
        .filter(|path| !path.trim().is_empty())
        .or_else(|| (!saved_path.is_empty()).then(|| saved_path.clone()))
        .or_else(|| vaults.first().map(|vault| vault.path.clone()));
    // The SAVED vault's jobs, like the guides: they work where the vault is,
    // not where somebody is still browsing. The weekly review's only while its
    // switch is on.
    let saved = saved_vault(&saved_path);
    let automations = if saved.is_some() {
        stored_automations(config_root)
    } else {
        Vec::new()
    };
    let now = local_minute_now();
    let weekly_review = saved
        .as_deref()
        .filter(|_| weekly_review_enabled)
        .map(|vault| weekly_review_status(vault, &automations, now));
    let daily_ingest = saved
        .as_deref()
        .map(|vault| daily_ingest_report(vault, &automations, now));
    SecondBrainReport {
        vault: selected.map(|path| zerocode_core::second_brain::inspect(Path::new(&path))),
        guides,
        skill_copies,
        saved_path,
        vaults,
        obsidian_installed: obsidian_is_installed(home),
        created: Vec::new(),
        quick_commands_added: 0,
        skill_installs: Vec::new(),
        weekly_review_enabled,
        weekly_review,
        daily_ingest,
    }
}

/// The saved vault as a path, or nothing — a blank setting means this machine
/// has no second brain, and then the guide block is what gets taken back out.
fn saved_vault(saved_path: &str) -> Option<PathBuf> {
    let trimmed = saved_path.trim();
    (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
}

/// The second-brain skill's copies, read the way the Skills screen reads them.
fn second_brain_copies(
    home: &Path,
    launched: &[(String, PathBuf)],
    agents: &[(String, String)],
) -> Vec<zerocode_core::skill_install::SkillCopy> {
    zerocode_core::skill_install::bundled_copies(SECOND_BRAIN_SKILL, home, launched, agents)
        .unwrap_or_default()
}

#[tauri::command]
pub(crate) async fn second_brain_status(
    state: State<'_, AppState>,
    path: Option<String>,
) -> Result<SecondBrainReport, String> {
    let home = dirs::home_dir().ok_or("홈 폴더를 찾을 수 없습니다")?;
    let document = load_settings_resilient(state.settings()).document;
    let saved = document.second_brain_vault;
    let weekly = document.second_brain_weekly_review;
    let config_root = state.config_root().to_path_buf();
    let data_root = state.local_data_root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        let launched = skills_runtime::window_agent_homes(&config_root, &data_root);
        let agents = installed_agents();
        // The link is about the SAVED vault, never the folder somebody is
        // still browsing: the block in `~/.claude/CLAUDE.md` names the vault
        // agents will actually be sent to.
        let guides = zerocode_core::second_brain::inspect_global_guides(
            &home,
            &launched,
            saved_vault(&saved).as_deref(),
            &agents,
        );
        let copies = second_brain_copies(&home, &launched, &agents);
        second_brain_report(&home, &config_root, saved, path, guides, copies, weekly)
    })
    .await
    .map_err(|join| join.to_string())
}

#[tauri::command]
pub(crate) async fn second_brain_setup(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    path: String,
) -> Result<SecondBrainReport, String> {
    let raw = path.trim();
    if raw.is_empty() {
        return Err("볼트 폴더를 선택해 주세요".to_string());
    }
    // `dunce`: on Windows std's canonical form is `\\?\C:\…`, which the
    // guide block, the panes' variable and Obsidian's own vault list would
    // then carry; the path a person types is `C:\…` (as `worktree_runtime`).
    let target =
        dunce::canonicalize(PathBuf::from(raw)).map_err(|error| format!("{raw}: {error}"))?;
    if !target.is_dir() {
        return Err("볼트 경로가 폴더가 아닙니다".to_string());
    }
    let home = dirs::home_dir().ok_or("홈 폴더를 찾을 수 없습니다")?;
    let config_root = state.config_root().to_path_buf();
    let data_root = state.local_data_root().to_path_buf();
    let weekly = load_settings_resilient(state.settings())
        .document
        .second_brain_weekly_review;
    let saved_path = target.to_string_lossy().into_owned();
    let setup_path = target.clone();
    let setup_home = home.clone();
    let work = tauri::async_runtime::spawn_blocking(move || -> Result<SetupWork, String> {
        let outcome =
            zerocode_core::second_brain::setup(&setup_path).map_err(|error| error.to_string())?;
        let skill_targets = installed_agents();
        let launched = skills_runtime::window_agent_homes(&config_root, &data_root);
        let skill_installs = skills_runtime::install_bundled_skill(
            SECOND_BRAIN_SKILL,
            &setup_home,
            &launched,
            &skill_targets,
        )?;
        // And the same agents' GLOBAL instructions learn where the vault is,
        // so a pane opened in any other project already knows.
        let guides = zerocode_core::second_brain::link_global_guides(
            &setup_home,
            &launched,
            Some(&setup_path),
            &skill_targets,
        );
        let skill_copies = second_brain_copies(&setup_home, &launched, &skill_targets);
        let quick_agent = skill_targets.iter().find_map(|(agent, _)| {
            agent_spec(agent)
                .filter(|spec| spec.capabilities().takes_prompt_at_start())
                .map(|_| agent.clone())
        });
        let quick_commands_added =
            ensure_second_brain_quick_commands(&config_root, &setup_path, quick_agent.as_deref())?;
        Ok(SetupWork {
            outcome,
            quick_commands_added,
            skill_installs,
            guides,
            skill_copies,
        })
    })
    .await
    .map_err(|join| join.to_string())??;

    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::SECOND_BRAIN_VAULT],
        |settings| {
            settings.second_brain_vault = saved_path.clone();
            Ok(())
        },
    )?;
    let mut report = second_brain_report(
        &home,
        state.config_root(),
        saved_path,
        None,
        work.guides,
        work.skill_copies,
        weekly,
    );
    report.created = work.outcome.created;
    report.vault = Some(work.outcome.status);
    report.quick_commands_added = work.quick_commands_added;
    report.skill_installs = work.skill_installs;
    Ok(report)
}

/// Write the vault into every detected agent's global instructions again —
/// the card's 「다시 연결」.
///
/// The button exists because the answer goes stale without anything having
/// happened here: an agent installed after the vault was set up has a home
/// root with no block in it, and a person who edited their own `CLAUDE.md`
/// may have taken ours out with it. Nothing is asked of the person — this
/// re-runs what setup did, for the vault already saved.
#[tauri::command]
pub(crate) async fn second_brain_link(
    state: State<'_, AppState>,
) -> Result<SecondBrainReport, String> {
    let home = dirs::home_dir().ok_or("홈 폴더를 찾을 수 없습니다")?;
    let document = load_settings_resilient(state.settings()).document;
    let saved = document.second_brain_vault;
    let weekly = document.second_brain_weekly_review;
    let config_root = state.config_root().to_path_buf();
    let data_root = state.local_data_root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        let launched = skills_runtime::window_agent_homes(&config_root, &data_root);
        let agents = installed_agents();
        let guides = link_saved_vault(&home, &launched, &saved, &agents);
        let copies = second_brain_copies(&home, &launched, &agents);
        second_brain_report(&home, &config_root, saved, None, guides, copies, weekly)
    })
    .await
    .map_err(|join| join.to_string())
}

/// The SAVED vault into every installed agent's global instructions — what
/// setup writes, and what the 「다시 연결」 button and the boot run again.
fn link_saved_vault(
    home: &Path,
    launched: &[(String, PathBuf)],
    saved: &str,
    agents: &[(String, String)],
) -> Vec<zerocode_core::second_brain::GuideOutcome> {
    zerocode_core::second_brain::link_global_guides(
        home,
        launched,
        saved_vault(saved).as_deref(),
        agents,
    )
}

/// At boot, for a vault an earlier run saved: the same link, on a thread of
/// its own so the window does not wait on two files and a PATH probe.
///
/// The block used to be written by setup alone, so a vault set up before this
/// road existed — or an agent installed since — had a home root with no block
/// in it until somebody found the button ("껏다 켯어" and the global files were
/// still empty, 2026-09-03). The write is idempotent: a block that already
/// says the right thing is left as it is, and a person's own lines around it
/// are never touched. Without a saved vault nothing is written — the block is
/// a fact about that vault alone. What went wrong, if anything, the card says
/// the next time it is opened. The window's own agent homes get the block
/// too ([`skills_runtime::window_agent_homes`]), named on the thread so the
/// account store is not read on the boot path. On the same thread, a weekly
/// review an older build switched on becomes the window's job
/// ([`weekly_review_at_boot`]).
pub(crate) fn relink_saved_vault_at_boot(
    saved: String,
    weekly_review: bool,
    settings: Arc<settings::SettingsRepository>,
    config_root: PathBuf,
    local_data_root: PathBuf,
) {
    let Some(vault) = saved_vault(&saved) else {
        return;
    };
    let Some(home) = dirs::home_dir() else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("second-brain-link".into())
        .spawn(move || {
            // A switch an older build turned on stood for a zo cron record
            // that never fired: it becomes the window's job, once (t-77377).
            if weekly_review_at_boot(&settings, &config_root, &vault, weekly_review)
                .unwrap_or(false)
            {
                retire_review_cron(&vault);
            }
            let launched = skills_runtime::window_agent_homes(&config_root, &local_data_root);
            let _ = link_saved_vault(&home, &launched, &saved, &installed_agents());
        });
}

#[tauri::command(async)]
pub(crate) fn second_brain_open(path: String) -> Result<(), String> {
    let target = PathBuf::from(path.trim())
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !target.is_dir() {
        return Err("볼트 경로가 폴더가 아닙니다".to_string());
    }
    let uri = zerocode_core::second_brain::obsidian_open_uri(&target)
        .ok_or("Obsidian에서 열 볼트 이름을 찾지 못했습니다")?;
    #[cfg(target_os = "macos")]
    let launcher = "open";
    #[cfg(target_os = "linux")]
    let launcher = "xdg-open";
    #[cfg(target_os = "windows")]
    let launcher = "explorer";
    let mut opener = crate::proc::quiet_command(launcher);
    opener.arg(uri);
    zerocode_core::reap::spawn_forgotten(opener)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/* ---- the knowledge graph -------------------------------------------------
 *
 * `wiki/` as a picture: pages are points, `[[wikilinks]]` are lines. The scan
 * is `zerocode_core::second_brain_graph`, and what lives here is the one thing
 * a pure function cannot hold — the per-vault parse cache that makes reopening
 * the view re-read only the pages that changed since it was last looked at.
 */

/// Vaults whose parse cache is kept. A person works in one vault; four is
/// generous, and the fifth simply pays for one full scan.
const MAX_GRAPH_CACHES: usize = 4;

/// The file watcher lane this vault's `wiki/` rides in (t-2931). The same
/// poller and the same thread the artifact store borrows; the lane's targets
/// are the bounded list `second_brain_live::watch_targets` answers, re-aimed
/// after every scan. No second scanner: a change here is a window event, and
/// the graph view answers it by asking for the graph again.
pub(crate) const WATCH_LANE: &str = "second-brain";
/// The window event that says the vault moved under the graph.
pub(crate) const CHANGED_EVENT: &str = "second-brain:changed";

/// What one vault's live layer remembers between two scans: the last graph
/// answered (the diff's "before") and the change rows the diffs produced,
/// newest first and bounded by the table.
#[derive(Default)]
struct LiveMemory {
    last: Option<zerocode_core::second_brain_graph::VaultGraph>,
    changes: Vec<zerocode_core::second_brain_live::BusRow>,
}

fn live_memories() -> &'static Mutex<HashMap<PathBuf, LiveMemory>> {
    static MEMORIES: OnceLock<Mutex<HashMap<PathBuf, LiveMemory>>> = OnceLock::new();
    MEMORIES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The live layer for `graph` at `root`, and this scan remembered as the next
/// diff's "before". The first scan of a vault after boot has no before and
/// says nothing — nothing changed while the window was watching.
pub(crate) fn live_layer_for(
    root: &Path,
    graph: &zerocode_core::second_brain_graph::VaultGraph,
    now_ms: i64,
    utc_offset_minutes: i32,
) -> zerocode_core::second_brain_live::LiveLayer {
    use zerocode_core::second_brain_live::{Limits, bus_log, diff_rows, live_layer};
    let limits = Limits::default();
    let changes = {
        let mut held = live_memories()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.len() >= MAX_GRAPH_CACHES && !held.contains_key(root) {
            held.clear();
        }
        let memory = held.entry(root.to_path_buf()).or_default();
        if let Some(before) = memory.last.as_ref() {
            let fresh = diff_rows(before, graph, &limits);
            if !fresh.is_empty() {
                let mut rows = fresh;
                rows.append(&mut memory.changes);
                memory.changes = bus_log(rows, &limits);
            }
        }
        memory.last = Some(graph.clone());
        memory.changes.clone()
    };
    live_layer(root, graph, changes, now_ms, utc_offset_minutes, &limits)
}

/// Re-aim the watcher lane at what this scan saw: the lane's whole target
/// list, replaced, so a page that stopped being recent stops being watched.
pub(crate) fn aim_watch_lane(
    watched: &crate::file_watch::WatchSet,
    root: &Path,
    graph: &zerocode_core::second_brain_graph::VaultGraph,
) {
    let limits = zerocode_core::second_brain_live::Limits::default();
    let targets = zerocode_core::second_brain_live::watch_targets(root, graph, &limits)
        .into_iter()
        .map(|(name, path)| (format!("{WATCH_LANE}:{name}"), Some(path)))
        .collect();
    watched.replace_lane(WATCH_LANE, targets, true);
}

/// The trace's retention, on the artifact store's own sweep — same beat, same
/// days (`orchestration::beat`). Answers how many lines went, or nothing when
/// there is no saved vault.
pub(crate) fn sweep_recall_trace(now_ms: i64, days: u32) -> Option<usize> {
    let vault = crate::hooks::second_brain_vault()?;
    let root = graph_root(vault, None).ok()?;
    zerocode_core::second_brain_live::prune_recalls(&root, now_ms, days).ok()
}

fn graph_caches() -> &'static Mutex<HashMap<PathBuf, zerocode_core::second_brain_graph::GraphCache>>
{
    static CACHES: OnceLock<
        Mutex<HashMap<PathBuf, zerocode_core::second_brain_graph::GraphCache>>,
    > = OnceLock::new();
    CACHES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The vault's graph, through its per-vault cache: one scan for a vault seen
/// for the first time, a stat pass for one seen before. The one road to a
/// graph — the view and the prompt hook read the same picture.
pub(crate) fn scanned_graph(
    root: &Path,
    sources: bool,
) -> zerocode_core::second_brain_graph::VaultGraph {
    let mut held = graph_caches()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Starting over costs one scan; growing without bound costs the window's
    // memory for vaults nobody is looking at any more.
    if held.len() >= MAX_GRAPH_CACHES && !held.contains_key(root) {
        held.clear();
    }
    held.entry(root.to_path_buf())
        .or_default()
        .scan(root, sources)
}

/// How long one answer of [`artifact_citations`] stands. The prompt hook, the
/// artifact door and the gallery all ask; a vault's pages do not move between
/// two prompts, and a stat of every page for each would be the hook's cost.
const CITATIONS_TTL: std::time::Duration = std::time::Duration::from_secs(30);

type HeldCitations = (
    PathBuf,
    Instant,
    Arc<BTreeMap<String, Vec<zerocode_core::second_brain_artifacts::Citing>>>,
    zerocode_core::second_brain_artifacts::Citations,
);

/// Which pages of the saved vault name which of the window's artifacts
/// (2026-11-10, `zerocode_core::second_brain_artifacts`): the one join between
/// the vault and the artifact store, read by the door's `search`, the prompt
/// hook's block and the gallery. `None` with no vault saved or its folder
/// gone. One memory for the one saved vault — a second scan is a stat pass,
/// and an answer younger than [`CITATIONS_TTL`] is handed back as it is.
pub(crate) fn artifact_citations()
-> Option<Arc<BTreeMap<String, Vec<zerocode_core::second_brain_artifacts::Citing>>>> {
    static HELD: OnceLock<Mutex<Option<HeldCitations>>> = OnceLock::new();
    let vault = crate::hooks::second_brain_vault()?;
    let root = graph_root(vault, None).ok()?;
    let mut held = HELD
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, read, answer, _)) = held.as_ref()
        && *at == root
        && read.elapsed() < CITATIONS_TTL
    {
        return Some(Arc::clone(answer));
    }
    let mut citations = match held.take() {
        Some((at, _, _, citations)) if at == root => citations,
        _ => zerocode_core::second_brain_artifacts::Citations::default(),
    };
    let answer = Arc::new(citations.scan(&root));
    *held = Some((root, Instant::now(), Arc::clone(&answer), citations));
    Some(answer)
}

/// Artifacts one block names beside its pages, and the block's budget — two
/// lines an agent reads at a glance, on top of the pages' own block.
const MAX_RELATED_ARTIFACTS: usize = 2;
const MAX_RELATED_ARTIFACT_BYTES: usize = 480;
const RELATED_ARTIFACTS_HEADING: &str = "## 관련 아티팩트 (이 창이 발행한 페이지)";
/// How a session's memory of shown things spells an artifact, beside the
/// pages' slugs in the same list.
const SHOWN_ARTIFACT_PREFIX: &str = "artifact:";

/// The artifacts the pages just named cite (2026-11-10) — the published pages
/// those wiki pages were written from, each with the command that reads it.
/// Only what a page the prompt chose cites: the choice of page is the
/// relevance, and nothing here matches a prompt's words against titles. `get`
/// answers a publication's title and version, or nothing for an id the store
/// no longer holds.
pub(crate) fn related_artifacts_block(
    slugs: &[String],
    cited: &BTreeMap<String, Vec<zerocode_core::second_brain_artifacts::Citing>>,
    skip: &std::collections::HashSet<String>,
    get: impl Fn(&str) -> Option<(String, u32)>,
) -> Option<(String, Vec<String>)> {
    let mut lines = Vec::new();
    let mut keys = Vec::new();
    for slug in slugs {
        let page = format!("{slug}.md");
        for (id, citing) in cited {
            if lines.len() >= MAX_RELATED_ARTIFACTS {
                break;
            }
            let key = format!("{SHOWN_ARTIFACT_PREFIX}{id}");
            if keys.contains(&key) || skip.contains(&key) {
                continue;
            }
            if !citing.iter().any(|one| one.page == page) {
                continue;
            }
            let Some((title, version)) = get(id) else {
                continue;
            };
            lines.push(format!(
                "- `{id}` 「{title}」 v{version} — [[{slug}]]가 인용 · `{} read --id {id}`",
                zerocode_core::artifact_publish::SHIM
            ));
            keys.push(key);
        }
    }
    if lines.is_empty() {
        return None;
    }
    let footer = format!(
        "새 페이지를 그리기 전에 `{} search <말>`로 있는 것부터 찾는다.",
        zerocode_core::artifact_publish::SHIM
    );
    let mut text = RELATED_ARTIFACTS_HEADING.to_string();
    let mut named = Vec::new();
    for (line, key) in lines.into_iter().zip(keys) {
        if text.len() + line.len() + footer.len() + 2 > MAX_RELATED_ARTIFACT_BYTES {
            break;
        }
        text.push('\n');
        text.push_str(&line);
        named.push(key);
    }
    if named.is_empty() {
        return None;
    }
    text.push('\n');
    text.push_str(&footer);
    Some((text, named))
}

/// Sessions whose shown pages are remembered. A person has a few panes open;
/// past this the oldest session forgets, and its next prompt may see a page
/// again — a repeat, never a loss.
const MAX_KNOWLEDGE_SESSIONS: usize = 256;
/// Pages one session is not shown twice. Bounded so a long session does not
/// grow a set forever; the oldest is forgotten first, and may come back.
const MAX_SHOWN_PER_SESSION: usize = 64;

/// The second brain's answer to a prompt hook — the pages the prompt is about,
/// as one bounded block ahead of the turn (`zerocode_core::second_brain_related`).
///
/// This is what gives a Claude pane and a Codex pane the effect zo has from
/// its own prompt section and recall: every agent reads the same vault and is
/// shown the same pages for the same words, in every project, with nothing to
/// set up beyond the vault itself. The bridge asks through
/// [`zerocode_hookd::PromptKnowledge`]; this side owns the vault path, the
/// graph cache and the memory of what each session was already shown.
#[derive(Default)]
pub(crate) struct VaultKnowledge {
    /// Per session, the slugs already put in front of the agent, oldest first.
    /// A page named twice is noise, not emphasis.
    shown: Mutex<HashMap<String, std::collections::VecDeque<String>>>,
}

impl VaultKnowledge {
    /// The block for `prompt` from the vault at `root`, minus the pages this
    /// session has already seen; the pages named are remembered as seen, and
    /// written to the vault's recall trace so the graph can show them
    /// (t-2931). The trace is best effort: a vault on a read-only disk still
    /// gets its block.
    pub(crate) fn block_for_in(
        &self,
        root: &Path,
        session_key: &str,
        pane_key: &str,
        prompt: &str,
        cwd: Option<&Path>,
    ) -> Option<String> {
        let graph = scanned_graph(root, false);
        let skip: std::collections::HashSet<String> = self
            .shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_key)
            .map(|seen| seen.iter().cloned().collect())
            .unwrap_or_default();
        let active_project =
            cwd.and_then(zerocode_core::second_brain_related::active_project_from_cwd);
        let block = zerocode_core::second_brain_related::related_block_for_project(
            &graph,
            prompt,
            &skip,
            active_project.as_deref(),
        )?;
        self.remember(session_key, &block.slugs);
        // The published pages those wiki pages cite ride under them: an agent
        // shown the knowledge is shown the page it was written from.
        let artifacts = artifact_citations().and_then(|cited| {
            let store = crate::artifact_runtime::store()?;
            related_artifacts_block(&block.slugs, &cited, &skip, |id| {
                let row = store.get(id)?;
                Some((row.title, row.version?))
            })
        });
        if let Some((_, keys)) = &artifacts {
            self.remember(session_key, keys);
        }
        let _ = zerocode_core::second_brain_live::append_recall(
            root,
            &zerocode_core::second_brain_live::RecallLine {
                at: crate::project_runtime::now_epoch_ms(),
                pages: block.slugs.clone(),
                session: session_key.to_string(),
                pane: pane_key.to_string(),
            },
            &zerocode_core::second_brain_live::Limits::default(),
        );
        Some(match artifacts {
            Some((text, _)) => format!("{}\n\n{text}", block.text),
            None => block.text,
        })
    }

    fn remember(&self, session_key: &str, slugs: &[String]) {
        let mut shown = self
            .shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !shown.contains_key(session_key) && shown.len() >= MAX_KNOWLEDGE_SESSIONS {
            // HashMap has no age; dropping every session is a repeat at worst,
            // and it happens once per few hundred sessions.
            shown.clear();
        }
        let seen = shown.entry(session_key.to_string()).or_default();
        for slug in slugs {
            if seen.iter().any(|held| held == slug) {
                continue;
            }
            if seen.len() >= MAX_SHOWN_PER_SESSION {
                seen.pop_front();
            }
            seen.push_back(slug.clone());
        }
    }
}

impl zerocode_hookd::PromptKnowledge for VaultKnowledge {
    fn related_block(&self, session_key: &str, pane_key: &str, prompt: &str) -> Option<String> {
        self.related_block_in(session_key, pane_key, prompt, None)
    }

    fn related_block_in(
        &self,
        session_key: &str,
        pane_key: &str,
        prompt: &str,
        cwd: Option<&Path>,
    ) -> Option<String> {
        // The SAVED vault, published where every pane reads it; no vault, no
        // block. A path that stopped being a folder is refused the same way
        // the graph view refuses it.
        let vault = crate::hooks::second_brain_vault()?;
        let root = graph_root(vault, None).ok()?;
        self.block_for_in(&root, session_key, pane_key, prompt, cwd)
    }
}

/// How long one project's code layer stands before `zo vault code` is asked
/// again (t-5970): the view refreshes on every watcher tick, and a tick must
/// not spawn zo and walk the project each time.
const CODE_LAYER_TTL: std::time::Duration = std::time::Duration::from_secs(30);
/// Layers held — one per (vault, project) the window has looked at.
const MAX_CODE_LAYERS: usize = 8;

type HeldCodeLayer = (
    Instant,
    Result<zerocode_core::second_brain_code::CodeLayer, String>,
);

fn code_layers() -> &'static Mutex<HashMap<(PathBuf, PathBuf), HeldCodeLayer>> {
    static LAYERS: OnceLock<Mutex<HashMap<(PathBuf, PathBuf), HeldCodeLayer>>> = OnceLock::new();
    LAYERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The project's code layer for this vault, held while fresh and otherwise
/// asked of `zo vault code` — the codegraph index is zo's, and nothing in the
/// window reads it. A refusal is held for as long as an answer, so a missing
/// zo is not asked again on every tick.
fn code_layer_for(
    vault: &Path,
    project: &Path,
) -> Result<zerocode_core::second_brain_code::CodeLayer, String> {
    let key = (vault.to_path_buf(), project.to_path_buf());
    if let Some((at, held)) = code_layers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
        && at.elapsed() < CODE_LAYER_TTL
    {
        return held.clone();
    }
    let answer = zo_vault_code(vault, project);
    let mut held = code_layers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if held.len() >= MAX_CODE_LAYERS && !held.contains_key(&key) {
        held.clear();
    }
    held.insert(key, (Instant::now(), answer.clone()));
    answer
}

fn zo_vault_code(
    vault: &Path,
    project: &Path,
) -> Result<zerocode_core::second_brain_code::CodeLayer, String> {
    let zo = zerocode_pty::ZoBinary::discover()
        .ok_or("zo를 찾을 수 없습니다 — 코드 층은 zo가 프로젝트의 인덱스에서 읽습니다")?;
    let output = crate::proc::quiet_command(&zo.path)
        .args(["vault", "code", "--json", "--vault"])
        .arg(vault)
        .arg("--project")
        .arg(project)
        .current_dir(project)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("zo vault code를 실행하지 못했습니다: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let said = stderr.trim();
        return Err(if said.is_empty() {
            format!("zo vault code가 {}(으)로 끝났습니다", output.status)
        } else {
            said.to_string()
        });
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("zo vault code의 답을 읽지 못했습니다: {error}"))
}

/// What the code lens put on the picture (t-5970), or why it put nothing.
#[derive(Clone, Serialize)]
pub(crate) struct CodeLens {
    /// The project whose index answered, as the view asked for it.
    project: String,
    /// Distinct mentions the vault's pages made, and how many the index
    /// could place.
    mentions: usize,
    resolved: usize,
    grafted: zerocode_core::second_brain_code::GraftSummary,
    /// The refusal, verbatim, when there is no layer.
    error: Option<String>,
}

/// Graft `project`'s code layer onto `graph` and say what happened.
fn graft_code_lens(
    vault: &Path,
    project: &str,
    graph: &mut zerocode_core::second_brain_graph::VaultGraph,
) -> CodeLens {
    let mut lens = CodeLens {
        project: project.to_string(),
        mentions: 0,
        resolved: 0,
        grafted: zerocode_core::second_brain_code::GraftSummary::default(),
        error: None,
    };
    let layer = PathBuf::from(project)
        .canonicalize()
        .map_err(|error| format!("{project}: {error}"))
        .and_then(|root| code_layer_for(vault, &root));
    match layer {
        Ok(layer) => {
            lens.mentions = layer.mentions;
            lens.resolved = layer.resolved;
            lens.grafted = zerocode_core::second_brain_code::graft(
                graph,
                &layer,
                &zerocode_core::second_brain_code::CodeLimits::default(),
            );
        }
        Err(error) => lens.error = Some(error),
    }
    lens
}

#[derive(Clone, Serialize)]
pub(crate) struct SecondBrainGraphReport {
    /// The vault the picture was read from, canonicalized.
    vault: String,
    graph: zerocode_core::second_brain_graph::VaultGraph,
    /// How long the scan took. The view shows it beside the refresh button —
    /// an incremental scan that stops being incremental has to be visible.
    scanned_ms: u64,
    /// The scan re-read nothing and the vault holds no page: the empty state
    /// this view opens on before anything has been ingested.
    empty: bool,
    /// What is live about the picture (t-2931): recalls, the bus log, merge
    /// candidates, and the table every number came from.
    live: zerocode_core::second_brain_live::LiveLayer,
    /// The code lens's answer (t-5970); absent while the lens is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<CodeLens>,
}

/// The vault path this window will read a graph from.
///
/// Refuses anything that is not a directory rather than answering with an
/// empty graph: "no pages" and "no such folder" are different sentences and
/// the view says different things about them.
pub(crate) fn graph_root(saved: String, asked: Option<String>) -> Result<PathBuf, String> {
    let raw = asked
        .filter(|path| !path.trim().is_empty())
        .unwrap_or(saved);
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("볼트 폴더를 먼저 선택해 주세요".to_string());
    }
    let root = PathBuf::from(raw)
        .canonicalize()
        .map_err(|error| format!("{raw}: {error}"))?;
    if !root.is_dir() {
        return Err("볼트 경로가 폴더가 아닙니다".to_string());
    }
    Ok(root)
}

/// `utc_offset_minutes` is the window's `Date.getTimezoneOffset()`: the
/// journal's stamps are wall-clock time and the live layer dates them in the
/// window's own zone. `code` with a `project` grafts that project's code
/// layer (t-5970) after the live layer and the watch lane read the vault's
/// own picture — code is not a page to watch or to call alive.
#[tauri::command]
pub(crate) async fn second_brain_graph(
    state: State<'_, AppState>,
    path: Option<String>,
    sources: Option<bool>,
    code: Option<bool>,
    project: Option<String>,
    utc_offset_minutes: Option<i32>,
) -> Result<SecondBrainGraphReport, String> {
    let saved = load_settings_resilient(state.settings())
        .document
        .second_brain_vault;
    let sources = sources.unwrap_or(false);
    let watched = Arc::clone(state.watched());
    tauri::async_runtime::spawn_blocking(move || {
        let root = graph_root(saved, path)?;
        let began = Instant::now();
        let mut graph = scanned_graph(&root, sources);
        let live = live_layer_for(
            &root,
            &graph,
            crate::project_runtime::now_epoch_ms(),
            utc_offset_minutes.unwrap_or(0),
        );
        aim_watch_lane(&watched, &root, &graph);
        let code = code
            .unwrap_or(false)
            .then_some(project)
            .flatten()
            .filter(|project| !project.trim().is_empty())
            .map(|project| graft_code_lens(&root, &project, &mut graph));
        Ok(SecondBrainGraphReport {
            vault: root.to_string_lossy().into_owned(),
            empty: graph.pages == 0,
            graph,
            scanned_ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
            live,
            code,
        })
    })
    .await
    .map_err(|join| join.to_string())?
}

/// Paths between two pages (t-5966 G3) — the one calculator,
/// `zerocode_core::second_brain_paths::report`, over the same cached picture
/// the view draws (`sources` as the view asked it). The window maps the
/// answer's ids onto whatever its lens is showing and counts nothing itself;
/// `zo vault path` prints the same answer on a pane.
#[tauri::command]
pub(crate) async fn second_brain_paths(
    state: State<'_, AppState>,
    path: Option<String>,
    sources: Option<bool>,
    from: String,
    to: String,
    k: Option<usize>,
) -> Result<zerocode_core::second_brain_paths::PathReport, String> {
    let saved = load_settings_resilient(state.settings())
        .document
        .second_brain_vault;
    tauri::async_runtime::spawn_blocking(move || {
        let root = graph_root(saved, path)?;
        let graph = scanned_graph(&root, sources.unwrap_or(false));
        zerocode_core::second_brain_paths::report(
            &graph,
            &from,
            &to,
            k.unwrap_or(zerocode_core::second_brain_paths::PATH_LIMITS.k_max),
        )
        .map_err(|refusal| refusal.to_string())
    })
    .await
    .map_err(|join| join.to_string())?
}

/// The receipt an export answers with: the gallery row it became.
#[derive(Clone, Serialize)]
pub(crate) struct SecondBrainExportReceipt {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) version: u32,
    pub(crate) bytes: u64,
    pub(crate) path: String,
    pub(crate) nodes: usize,
    pub(crate) edges: usize,
}

/// The folder under the artifact store where a vault's picture is written
/// before it is published — one file per vault, so every export of the same
/// vault is a new version of one gallery row rather than a new row.
const KNOWLEDGE_EXPORT_DIR: &str = "knowledge";
/// The gallery label every knowledge export wears.
const KNOWLEDGE_EXPORT_LABEL: &str = "knowledge-graph";

/// The picture the window is showing, as one self-contained HTML page in the
/// artifact store (t-5966 G4). Rendering is core's
/// (`zerocode_core::second_brain_export::render`, the size bound included);
/// this side writes the page beside the store and publishes it through the
/// same door an agent's page goes through (`Store::publish_page`), so the
/// gallery, its versions and its thumbnails need nothing new.
#[tauri::command]
pub(crate) async fn second_brain_export_html(
    input: zerocode_core::second_brain_export::ExportInput,
) -> Result<SecondBrainExportReceipt, String> {
    let store = artifact_runtime::store().ok_or("아티팩트 스토어가 아직 열리지 않았습니다")?;
    tauri::async_runtime::spawn_blocking(move || {
        let page = zerocode_core::second_brain_export::render(&input)
            .map_err(|refusal| refusal.to_string())?;
        let seat = store.root().join(KNOWLEDGE_EXPORT_DIR);
        std::fs::create_dir_all(&seat).map_err(|error| error.to_string())?;
        let file_path = seat.join(format!(
            "{}.html",
            &artifact_runtime::sha256_hex(input.vault.as_bytes())[..16]
        ));
        std::fs::write(&file_path, page.html.as_bytes()).map_err(|error| error.to_string())?;
        let meta = store.publish_page(
            &zerocode_core::artifact_publish::PublishInput {
                file_path,
                title: Some(input.title.clone()),
                description: Some(format!(
                    "{} · {} nodes · {} edges{}",
                    input.vault,
                    page.nodes,
                    page.edges,
                    if input.lenses.is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", input.lenses.join(" · "))
                    }
                )),
                favicon: None,
                label: Some(KNOWLEDGE_EXPORT_LABEL.to_string()),
            },
            zerocode_core::artifact::Origin::default(),
        )?;
        if let Some(app) = artifact_runtime::window_handle() {
            use tauri::Emitter as _;
            let _ = app.emit(artifact_runtime::CHANGED_EVENT, ());
        }
        Ok(SecondBrainExportReceipt {
            id: meta.id,
            title: meta.title,
            version: meta.version,
            bytes: meta.bytes,
            path: meta.path.to_string_lossy().into_owned(),
            nodes: page.nodes,
            edges: page.edges,
        })
    })
    .await
    .map_err(|join| join.to_string())?
}

/// Where one graph node's page lives, so the window can open it as a document.
///
/// The id came from the scan and the join is checked there
/// (`second_brain_graph::page_path`), so a ghost node — or a crafted id —
/// answers with an error rather than a path outside the vault.
#[tauri::command]
pub(crate) async fn second_brain_page(
    state: State<'_, AppState>,
    path: Option<String>,
    id: String,
) -> Result<String, String> {
    let saved = load_settings_resilient(state.settings())
        .document
        .second_brain_vault;
    tauri::async_runtime::spawn_blocking(move || {
        let root = graph_root(saved, path)?;
        let page = zerocode_core::second_brain_graph::page_path(&root, &id)
            .ok_or("볼트 안의 페이지가 아닙니다")?;
        if !page.is_file() {
            return Err("아직 없는 페이지입니다".to_string());
        }
        Ok(page.to_string_lossy().into_owned())
    })
    .await
    .map_err(|join| join.to_string())?
}

/// Write or take away one declared relation in a wiki page's frontmatter
/// (t-4140 S5). The road is `zerocode_core::second_brain_relate::relate`:
/// `wiki/` only, the file replaced whole, `remove` the same road backwards —
/// so the window's undo is this call again. The graph cache sees the page's
/// new mtime on the next scan and the watcher lane says the vault moved.
#[tauri::command]
pub(crate) async fn second_brain_relate(
    state: State<'_, AppState>,
    path: Option<String>,
    from: String,
    to: String,
    kind: String,
    remove: Option<bool>,
) -> Result<zerocode_core::second_brain_relate::RelationWrite, String> {
    let saved = load_settings_resilient(state.settings())
        .document
        .second_brain_vault;
    tauri::async_runtime::spawn_blocking(move || {
        let root = graph_root(saved, path)?;
        let kind = zerocode_core::second_brain_graph::EdgeKind::from_key(&kind)
            .ok_or("frontmatter 관계 키가 아닙니다")?;
        zerocode_core::second_brain_relate::relate(&root, &from, &to, kind, remove.unwrap_or(false))
    })
    .await
    .map_err(|join| join.to_string())?
}

/// The pages one seat was shown (`second_brain_live::seat_recalls`) — the task
/// board's 「참고한 지식」, the one proven edge between a task and the graph.
/// `session` is the agent's own session id as the window holds it
/// (`paneSessions`); `pane` the board's pane spelled as the hook spells it
/// (`term-<n>`). The session wins when both are given: a restart renumbers
/// panes, not conversations.
#[tauri::command]
pub(crate) async fn second_brain_seat_recalls(
    state: State<'_, AppState>,
    path: Option<String>,
    session: Option<String>,
    pane: Option<String>,
) -> Result<Vec<zerocode_core::second_brain_live::SeatRecall>, String> {
    let saved = load_settings_resilient(state.settings())
        .document
        .second_brain_vault;
    tauri::async_runtime::spawn_blocking(move || {
        let root = graph_root(saved, path)?;
        Ok(zerocode_core::second_brain_live::seat_recalls(
            &root,
            session.as_deref(),
            pane.as_deref(),
            &zerocode_core::second_brain_live::Limits::default(),
        ))
    })
    .await
    .map_err(|join| join.to_string())?
}

fn second_brain_quick_commands(path: &Path, agent: Option<&str>) -> [QuickCommand; 3] {
    let scope = path.to_string_lossy().into_owned();
    let stamp = zerocode_core::skill::path_id(path);
    let command = |suffix: &str, label: &str, body: &str| QuickCommand {
        id: format!("{QUICK_COMMAND_PREFIX}-{stamp}-{suffix}"),
        label: label.to_string(),
        workspace: Some(scope.clone()),
        body: body.to_string(),
        agent: agent.map(str::to_string),
        append_enter: agent.is_some(),
    };
    [
        command(
            "ingest",
            "raw 취합",
            "raw/에 있지만 wiki/에 아직 반영되지 않은 항목을 모두 취합하고 wiki/log.md에 기록해 줘.",
        ),
        command(
            "ask",
            "위키에 질문",
            "내가 질문할 내용을 먼저 물어본 다음 wiki/를 우선 검색하고, 부족할 때만 raw/를 검색해서 출처 링크와 함께 답해 줘.",
        ),
        command(
            "weekly",
            "주간 리뷰",
            "이번 주 취합 내용을 요약하고, 고아 wiki 페이지와 아직 취합되지 않은 raw 항목, 다음에 읽을 것을 찾아 줘.",
        ),
    ]
}

pub(crate) fn ensure_second_brain_quick_commands(
    config_root: &Path,
    path: &Path,
    agent: Option<&str>,
) -> Result<usize, String> {
    let mut rows = stored_quick_commands(config_root);
    let mut added = 0;
    for command in second_brain_quick_commands(path, agent) {
        if rows.iter().any(|held| held.id == command.id) {
            continue;
        }
        validate_quick_command(&command)?;
        rows.push(command);
        added += 1;
    }
    if added > 0 {
        write_quick_commands(config_root, &rows)?;
    }
    Ok(added)
}

/// Persist saved knowledge scenes/phrases per vault path as one JSON line in settings.
#[tauri::command]
pub(crate) async fn set_second_brain_scenes(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    vault: String,
    scenes: String,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::SECOND_BRAIN_SCENES],
        move |settings| {
            let trimmed = scenes.trim();
            if trimmed.is_empty() || trimmed == "[]" || trimmed == "{}" {
                settings.second_brain_scenes.remove(&vault);
            } else {
                settings
                    .second_brain_scenes
                    .insert(vault, trimmed.to_string());
            }
            Ok(())
        },
    )
}

/// Persist the knowledge graph's last exploration per vault path — mode,
/// centre, depth as one JSON line beside the scenes (t-4140 S2). An empty
/// line forgets the vault; the document never carries an empty table.
#[tauri::command]
pub(crate) async fn set_second_brain_explore(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    vault: String,
    explore: String,
) -> Result<SettingsSnapshot, String> {
    commit_setting(
        &app,
        &webview,
        &state,
        &[setting_key::SECOND_BRAIN_EXPLORE],
        move |settings| {
            let trimmed = explore.trim();
            if trimmed.is_empty() || trimmed == "{}" {
                settings.second_brain_explore.remove(&vault);
            } else {
                settings
                    .second_brain_explore
                    .insert(vault, trimmed.to_string());
            }
            Ok(())
        },
    )
}
