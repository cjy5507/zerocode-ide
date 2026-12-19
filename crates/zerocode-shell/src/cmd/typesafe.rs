//! TypeSafe (Jev) settings IPC — the key and the one switch.
use crate::api_routers::{self, Keychain, RouterRefusal};
use crate::jev_scope;
use crate::typesafe_settings::{
    self, CustomDecisions, DayBudget, DecisionDraft, DecisionRefusal, DraftCheck, SummonRowRefusal,
    TypeSafeSettings,
};
use tauri::State;

use crate::*;

fn settings_path() -> Result<std::path::PathBuf, RouterRefusal> {
    api_routers::zo_settings_path()
        .ok_or_else(|| RouterRefusal::from("설정 경로를 찾을 수 없습니다".to_string()))
}

fn settings_now() -> Result<TypeSafeSettings, RouterRefusal> {
    let keychain = Keychain::of_this_machine();
    typesafe_settings::read_settings(&settings_path()?, &keychain, keychain.keeps_keys())
}

/// Whether a key could be kept here, whether one is saved, and the switch.
/// The worker rows say whether each agent could be summoned now, so the
/// agents a summons tunes are looked at first — at a look's freshness, the
/// picker's — and the answer peeks at what that look left.
#[tauri::command(async)]
pub(crate) fn typesafe_settings() -> Result<TypeSafeSettings, RouterRefusal> {
    for agent in crate::summon_lineup::tunable_agents() {
        let _ = crate::readiness_runtime::ensure(agent, zerocode_core::readiness::Purpose::Display);
    }
    settings_now()
}

/// Keep the key in the keychain item every zo reads.
#[tauri::command(async)]
pub(crate) fn save_typesafe_key(
    key: String,
    provider_identity: Option<String>,
) -> Result<TypeSafeSettings, RouterRefusal> {
    typesafe_settings::save_selected_key(
        &settings_path()?,
        provider_identity.as_deref(),
        &key,
        &Keychain::of_this_machine(),
    )?;
    super::managed_judgment::settings_changed();
    settings_now()
}

/// Forget the saved key.
#[tauri::command(async)]
pub(crate) fn remove_typesafe_key(
    provider_identity: Option<String>,
) -> Result<TypeSafeSettings, RouterRefusal> {
    typesafe_settings::remove_selected_key(
        &settings_path()?,
        provider_identity.as_deref(),
        &Keychain::of_this_machine(),
    )?;
    super::managed_judgment::settings_changed();
    settings_now()
}

/// The day's Jev requests from this machine against the person's limit, for
/// the dashboard's strip (t-6243 D1): a file's length and the settings file,
/// no keychain and no process, so it rides every refresh.
#[tauri::command(async)]
pub(crate) fn jev_day() -> Result<DayBudget, RouterRefusal> {
    Ok(typesafe_settings::read_day(&settings_path()?))
}

/// Read local review samples. Opening or refreshing this view never asks a model.
#[tauri::command(async)]
pub(crate) fn jev_review(
    state: State<'_, AppState>,
    seat: String,
    seed: Option<u64>,
    scope: Option<jev_scope::Scope>,
) -> Result<serde_json::Value, String> {
    use zerocode_core::jev::learning::{self, store::Store};
    let feature =
        zerocode_core::jev::jev_use(&seat).ok_or_else(|| "unknown Jev feature".to_string())?;
    let path = settings_path().map_err(|error| error.message)?;
    let home = path
        .parent()
        .ok_or_else(|| "settings file has no parent".to_string())?;
    let settings = serde_json::Value::Object(api_routers::read_zo_settings_root(&path)?);
    let workspace = zerocode_core::jev::door::resolved_path(&state.active_root());
    let every_project = matches!(scope, Some(jev_scope::Scope::Projects));
    let enabled = zerocode_core::jev::promote::label_drafts_wanted(&settings);
    let review = Store::at(home)
        .review(
            Some(&seat),
            (!every_project).then_some(workspace.as_str()),
            5,
            1,
            seed.unwrap_or(0),
        )
        .map_err(|error| error.to_string())?;
    let gate = zerocode_core::jev::door::JevSettings::from_root(&settings);
    Ok(serde_json::json!({"schemaVersion":1,"enabled":enabled,
        "captureEnabled":enabled && gate.enabled && gate.consents(&workspace) && feature.mode_in(&settings).asks(),
        "cases":review.cases,"invalid":review.invalid,"total":review.total,
        "capacity":learning::store::MAX_CASES,"samples":review.samples}))
}

#[tauri::command(async)]
pub(crate) fn set_jev_review_enabled(on: bool) -> Result<(), String> {
    typesafe_settings::set_label_drafts(&settings_path().map_err(|error| error.message)?, on)
}

/// A person reviewed this exact case and question; the store validates both again.
#[tauri::command(async)]
pub(crate) fn jev_review_outcome(
    case_id: String,
    question: String,
    correct: bool,
    note: String,
) -> Result<(), String> {
    use zerocode_core::jev::learning::{Outcome, Reviewer, store::Store};
    let path = settings_path().map_err(|error| error.message)?;
    let home = path
        .parent()
        .ok_or_else(|| "settings file has no parent".to_string())?;
    Store::at(home)
        .outcome(Outcome {
            case_id,
            question,
            correct,
            note,
            reviewer: Reviewer::Human,
            at: crate::now_epoch_ms(),
        })
        .map_err(|error| error.to_string())
}

/// Turn Jev on or off — the one switch the card and the dashboard wear
/// (docs/design/jev-settings-20260917.md §6.1). On consents every folder and
/// preserves saved decisions and otherwise uses recommended modes; off sends nothing.
#[tauri::command(async)]
pub(crate) fn set_jev_enabled(
    on: bool,
    everywhere: Option<bool>,
) -> Result<TypeSafeSettings, RouterRefusal> {
    typesafe_settings::set_enabled(&settings_path()?, on, everywhere.unwrap_or(false))?;
    settings_now()
}

#[tauri::command(async)]
pub(crate) fn update_builtin_decision(
    id: String,
    action: String,
    expected: zerocode_core::jev::builtin::Decision,
    draft: Option<zerocode_core::jev::builtin::Decision>,
) -> Result<TypeSafeSettings, RouterRefusal> {
    use zerocode_core::jev::builtin;
    if action != "delete" {
        let row = builtin::seat(&id)
            .ok_or_else(|| RouterRefusal::from("builtin_decision_missing".to_string()))?;
        if !matches!(action.as_str(), "save" | "register")
            || (action == "save") != expected.registered(row)
        {
            return Err(RouterRefusal::from("builtin_decision_changed".to_string()));
        }
        let input = draft
            .as_ref()
            .ok_or_else(|| RouterRefusal::from("builtin_decision_draft".to_string()))?;
        builtin::validate_registration(&id, input, &load_builtin_definition(&id)?.0)
            .map_err(|error| RouterRefusal::from(error.to_string()))?;
    }
    typesafe_settings::update_builtin_decision(&settings_path()?, &id, &action, &expected, draft)?;
    settings_now()
}

#[tauri::command(async)]
pub(crate) fn builtin_decision_definition(
    id: String,
) -> Result<typesafe_settings::BuiltinDecisionEditor, RouterRefusal> {
    let (questions, suggested) = load_builtin_definition(&id)?;
    typesafe_settings::builtin_decision_editor(&settings_path()?, &id, questions, suggested)
        .map_err(RouterRefusal::from)
}

fn load_builtin_definition(
    id: &str,
) -> Result<
    (
        Vec<zerocode_core::jev::builtin::QuestionDefinition>,
        Option<zerocode_core::jev::builtin::Suggestion>,
    ),
    RouterRefusal,
> {
    use zerocode_core::jev::builtin;
    builtin::seat(id).ok_or_else(|| RouterRefusal::from("builtin_decision_missing".to_string()))?;
    if let Some(questions) = builtin::default_questions(id) {
        let suggested = builtin::Suggestion::of(id, &questions);
        return Ok((questions, suggested));
    }
    let unavailable = || RouterRefusal::from("builtin_decision_definition_unavailable".to_string());
    let home = dirs::home_dir().ok_or_else(unavailable)?;
    let bin = crate::zo_companion::zo_path_under(&home);
    let output = crate::proc::quiet_command(&bin)
        .args(["jev", "definition", id, "--json"])
        .output()
        .map_err(|_| unavailable())?;
    let body: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|_| unavailable())?;
    if !output.status.success() {
        return Err(unavailable());
    }
    // An older companion's fingerprint is not a question definition.
    typesafe_settings::companion_definition(id, &body).ok_or_else(unavailable)
}

/// Move the routing classifier — the gate in front of the routing seat. Its
/// own door, because it is zo's routing setting rather than a row of the use
/// table, and its words are the classifier's own.
#[tauri::command(async)]
pub(crate) fn set_route_classifier(mode: String) -> Result<TypeSafeSettings, RouterRefusal> {
    typesafe_settings::set_classifier(&settings_path()?, &mode)?;
    settings_now()
}

/// Write one agent's worker model at one difficulty — a field left empty
/// follows the lineup, both empty clear the row — checked against the
/// lineup this window holds; the answer's row is what the next summons runs.
#[tauri::command(async)]
pub(crate) fn set_summon_profile(
    agent: String,
    difficulty: String,
    model: Option<String>,
    effort: Option<String>,
) -> Result<TypeSafeSettings, SummonRowRefusal> {
    let word = |value: Option<String>| {
        value
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let written = zerocode_core::summon_difficulty::Written {
        model: word(model),
        effort: word(effort),
    };
    let lineup = crate::summon_lineup::snapshot();
    typesafe_settings::set_summon_profile(
        &settings_path()?,
        &agent,
        &difficulty,
        &written,
        lineup.lineups.get(&agent),
    )?;
    Ok(settings_now()?)
}

/// Read every agent's lineup again now, zo asked afresh, and answer with
/// what that read holds: the worker rows' 「목록 새로고침」.
#[tauri::command(async)]
pub(crate) fn refresh_summon_lineup() -> Result<TypeSafeSettings, RouterRefusal> {
    crate::summon_lineup::refresh_and_wait();
    settings_now()
}

/// zo's config home, where a person's own decisions are kept beside zo's
/// settings file — the home zo reads them from.
fn decisions_home() -> Result<std::path::PathBuf, RouterRefusal> {
    settings_path()?
        .parent()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| RouterRefusal::from("설정 경로를 찾을 수 없습니다".to_string()))
}

/// The window's start pass over the decision store: what a delete left behind
/// is removed ([`typesafe_settings::tidy_decision_store`]). Blocking file work,
/// so the caller runs it off the interface thread; a home it cannot find, or a
/// store it cannot tidy, never stops the start.
pub(crate) fn tidy_decision_store_at_start() {
    if let Ok(home) = decisions_home() {
        typesafe_settings::tidy_decision_store(&home);
    }
}

fn decisions_now() -> Result<CustomDecisions, DecisionRefusal> {
    let root =
        api_routers::read_zo_settings_root(&settings_path()?).map_err(RouterRefusal::from)?;
    Ok(typesafe_settings::custom_decisions_at(
        &decisions_home()?,
        &serde_json::Value::Object(root),
    )?)
}

/// The decisions a person made and the folders a decision may be narrowed
/// to (t-62170 stage 3).
#[tauri::command(async)]
pub(crate) fn list_custom_decisions() -> Result<CustomDecisions, DecisionRefusal> {
    decisions_now()
}

/// Core's check of a draft, with nothing kept.
#[tauri::command(async)]
pub(crate) fn check_custom_decision(draft: DecisionDraft) -> DraftCheck {
    typesafe_settings::check_custom_decision(draft)
}

/// Keep a draft: a new decision recording before anything acts on it, an
/// edit as its next version with its mode kept. The store checks it again
/// under its lock. With `ask_when`, what the drawer says of when it asks is
/// kept beside it by the store's own writer — refused, with nothing kept,
/// where the draft's point does not take it.
#[tauri::command(async)]
pub(crate) fn save_custom_decision(
    draft: DecisionDraft,
    ask_when: Option<zerocode_core::jev::custom::AskWhen>,
) -> Result<CustomDecisions, DecisionRefusal> {
    typesafe_settings::save_custom_decision_told_at(
        &decisions_home()?,
        draft,
        ask_when.as_ref(),
        crate::now_epoch_ms(),
    )?;
    crate::pane_guard::decisions_moved();
    decisions_now()
}

/// Set the bound every decision shares in an hour, through the settings
/// writer every Jev switch takes (t-108071).
#[tauri::command(async)]
pub(crate) fn set_custom_hourly_all(most: u64) -> Result<TypeSafeSettings, RouterRefusal> {
    typesafe_settings::set_custom_hourly_all(&settings_path()?, most)?;
    settings_now()
}

/// Delete a decision for good: nothing keeps it to be brought back.
#[tauri::command(async)]
pub(crate) fn delete_custom_decision(id: String) -> Result<CustomDecisions, DecisionRefusal> {
    typesafe_settings::delete_custom_decision_at(&decisions_home()?, &id)?;
    crate::pane_guard::decisions_moved();
    decisions_now()
}

/// Move a decision to another of the modes a decision offers.
#[tauri::command(async)]
pub(crate) fn set_custom_decision_mode(
    id: String,
    mode: String,
) -> Result<CustomDecisions, DecisionRefusal> {
    typesafe_settings::set_custom_decision_mode_at(
        &decisions_home()?,
        &id,
        &mode,
        crate::now_epoch_ms(),
    )?;
    crate::pane_guard::decisions_moved();
    decisions_now()
}

/// Select `provider`. With `expected_provider_identity` the write lands only
/// while the settings still select that provider — what a preflight's
/// `activeProviderIdentity` names — and is refused as `settings_changed`
/// with nothing written otherwise; without it, it lands as it always did.
#[tauri::command(async)]
pub(crate) fn set_judgment_provider(
    provider: judgment_provider::Provider,
    expected_provider_identity: Option<String>,
    key: Option<String>,
) -> Result<TypeSafeSettings, RouterRefusal> {
    let path = settings_path()?;
    match (
        expected_provider_identity.as_deref(),
        key.as_deref().map(str::trim).filter(|key| !key.is_empty()),
    ) {
        (Some(expected), Some(key)) => {
            typesafe_settings::set_provider_with_key_if_identity(
                &path,
                provider,
                expected,
                key,
                &Keychain::of_this_machine(),
            )?;
        }
        (None, Some(_)) => return Err("settings_changed".to_string().into()),
        (Some(expected), None) => {
            typesafe_settings::set_provider_if_identity(&path, provider, expected, None)?;
        }
        (None, None) => typesafe_settings::set_provider(&path, provider)?,
    }
    super::managed_judgment::settings_changed();
    settings_now()
}

/// What this machine's records say of the selected judgment model's real
/// use: the newest request a feature put to the client the settings select
/// now ([`crate::systemone::latest::read`], t-53792). Reads the records'
/// newest bytes; sends nothing and moves no setting.
#[tauri::command(async)]
pub(crate) fn judgment_latest_request() -> crate::systemone::latest::LatestRequest {
    crate::systemone::latest::read(
        &crate::systemone::Wire::of_this_machine(),
        crate::now_epoch_ms(),
    )
}

/// Ask a provider the person has not applied yet the preflight's three
/// questions, with the key its own endpoint keeps, and change nothing
/// ([`typesafe_settings::preflight_provider`]). An answer is a connection
/// that speaks the native schema, not a measure of accuracy.
#[tauri::command]
pub(crate) async fn preflight_judgment_provider(
    provider: judgment_provider::Provider,
    expected_provider_identity: String,
    key: Option<String>,
) -> Result<typesafe_settings::ProviderPreflight, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = settings_path().map_err(|error| error.message)?;
        let keys = Keychain::of_this_machine();
        let wire = crate::systemone::Wire::of_this_machine();
        match key.as_deref() {
            Some(key) => typesafe_settings::preflight_provider_with_key(
                &path,
                provider,
                &expected_provider_identity,
                &keys,
                &wire,
                Some(key),
            ),
            None => typesafe_settings::preflight_provider(
                &path,
                provider,
                &expected_provider_identity,
                &keys,
                &wire,
            ),
        }
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Ask the installed zo what every seat's ledger says: `zo jev summary
/// --json` (docs/design/jev-settings-20260917.md §5). A zo too old to know
/// the verb answers nothing this reader understands, and the card draws its
/// switches without numbers rather than refusing to draw at all.
///
/// `recent` asks for each seat's last that many requests as well — the
/// dashboard's list under the table; the card leaves it out and the answer
/// carries none.
///
/// `scope` is which numbers (t-9091): the checkout the person is looking at
/// — the default — or every project with zo records, summed
/// ([`jev_scope::read`]). Either way the answer names what it counted, and
/// where else records are when the checkout has none.
#[tauri::command]
pub(crate) async fn jev_summary(
    state: State<'_, AppState>,
    recent: Option<usize>,
    scope: Option<jev_scope::Scope>,
) -> Result<jev_scope::JevReading, String> {
    // The screen seats append beside each walk's evidence under this
    // window's Computer Use sessions, not under a root zo knows; handed over
    // on the exec boundary so one counter counts every seat.
    let sessions = state
        .local_data_root()
        .join(crate::computer_use::evidence::SESSIONS_DIR);
    // The project whose ledgers are counted: zo's routing and recall seats
    // append under the project's own state directory, so the card asks about
    // the checkout the person is looking at, not the window's cwd.
    let workspace = state.active_root();
    // The folders the window knows: a checkout whose zo state only its
    // panes' rows filled has no zo session naming it (t-11349).
    let here = state.active();
    let mut known = vec![here.root.clone()];
    // zo's home, where every project's records are: the settings file's
    // folder, the same one `jev_day` counts the day in.
    let zo_home = settings_path()
        .map_err(|refusal| refusal.message)?
        .parent()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| "zo's settings file has no folder".to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(listed) = here
            .orchestrator
            .as_ref()
            .and_then(|orchestrator| orchestrator.list().ok())
        {
            known.extend(listed.into_iter().map(|worktree| worktree.path));
        }
        let home = dirs::home_dir().ok_or_else(|| "no home directory".to_string())?;
        let bin = crate::zo_companion::zo_path_under(&home);
        if !bin.exists() {
            return Err(format!("zo not installed at {}", bin.display()));
        }
        let ask = |project: &std::path::Path| -> Result<typesafe_settings::ZoSummary, String> {
            let mut command = crate::proc::quiet_command(&bin);
            command
                .args(typesafe_settings::ZO_JEV_SUMMARY_ARGS)
                .arg(typesafe_settings::ZO_JEV_SUMMARY_CWD_FLAG)
                .arg(project)
                .arg(typesafe_settings::ZO_JEV_SUMMARY_SESSIONS_FLAG)
                .arg(&sessions);
            if let Some(count) = recent.filter(|count| *count > 0) {
                command
                    .arg(typesafe_settings::ZO_JEV_SUMMARY_RECENT_FLAG)
                    .arg(count.to_string());
            }
            let output = command.output().map_err(|error| error.to_string())?;
            typesafe_settings::read_zo_summary(&output.stdout).ok_or_else(|| {
                format!(
                    "zo {} exited {}: {}",
                    typesafe_settings::ZO_JEV_SUMMARY_ARGS.join(" "),
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                )
            })
        };
        let places = jev_scope::Places {
            zo_home,
            sessions: sessions.clone(),
            temporary: jev_scope::temporary_roots(),
            known,
        };
        jev_scope::read(
            &ask,
            &places,
            &workspace,
            scope.unwrap_or_default(),
            crate::now_epoch_ms(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}
