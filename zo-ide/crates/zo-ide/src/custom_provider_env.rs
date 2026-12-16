//! Ownership of the `ZO_CUSTOM_PROVIDERS` process bridge.
//!
//! The `api` crate cannot depend on runtime config, so the merged settings
//! `providers` array reaches it through one environment variable. That makes
//! the variable two different things depending on who wrote it:
//!
//! * **Operator-exported** — the user set it in their shell before launching
//!   zo. It is an explicit override and zo must never rewrite it; settings-side
//!   entries are only *added* for names the override does not mention.
//! * **Zo-seeded** — zo copied `settings.json` into it at boot. It is a cache
//!   of the settings file, so after any `/connect` or `/providers` mutation it
//!   must be re-published or the live catalog keeps serving the boot-time
//!   snapshot: newly merged models would stay invisible and deletes would not
//!   take effect until the next restart.
//!
//! Which of the two applies is decided **once**, from the value present before
//! zo writes anything, and latched for the process.

use std::sync::Mutex;

use serde_json::Value;

/// The exact string zo last wrote to `ZO_CUSTOM_PROVIDERS`, or `None` before it
/// has written any. Ownership is decided by comparing against this rather than
/// by a one-way "who got there first" flag: the comparison stays correct no
/// matter how many times the variable is set, cleared, or re-exported.
static ZO_PUBLISHED: Mutex<Option<String>> = Mutex::new(None);
static CONNECTION_SOURCE: Mutex<Option<String>> = Mutex::new(None);

fn env_value() -> Option<String> {
    std::env::var(api::CUSTOM_PROVIDERS_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

fn remember_published(value: &str) {
    if let Ok(mut slot) = ZO_PUBLISHED.lock() {
        *slot = Some(value.to_string());
    }
}

/// Whether the value currently in `ZO_CUSTOM_PROVIDERS` came from the operator
/// rather than from zo's own settings mirror.
///
/// A non-empty value zo did not write is an override; anything else (absent, or
/// byte-identical to zo's last publish) means zo owns the variable.
pub(crate) fn operator_override_active() -> bool {
    let Some(current) = env_value() else {
        return false;
    };
    ZO_PUBLISHED
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .is_none_or(|published| published != current)
}

/// Make `settings_json` (the merged global `providers` array) the live catalog.
///
/// Under an operator override the export stays byte-identical and settings
/// entries are merged in only for names it does not already declare — an
/// override is a decision, not a suggestion. Otherwise the variable is
/// re-seeded from settings, which is what makes a `/connect` merge or a
/// `/providers` delete visible in the same session.
pub(crate) fn publish(settings_json: &str) -> Result<(), String> {
    let mut source = CONNECTION_SOURCE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(override_json) = env_value().filter(|_| operator_override_active()) {
        let merged = merge_operator_override(&override_json, settings_json).inspect_err(|_| {
            // Settings whose `providers` is not a list cannot be laid under
            // the override, and never reach the reader that way. They are
            // handed to it as they stand: it refuses them, leaves the catalog
            // as the override filled it, and notes that the person's
            // providers could not be read — a model only they declared is
            // not opened as a name nothing knows.
            if parse_array("settings.providers", settings_json).is_err() {
                let _ = api::refresh_custom_providers_from_json(settings_json);
            }
        })?;
        api::refresh_custom_providers_from_json(&merged).map_err(|error| error.to_string())?;
    } else {
        if env_value().as_deref() != Some(settings_json) {
            std::env::set_var(api::CUSTOM_PROVIDERS_ENV, settings_json);
        }
        remember_published(settings_json);
        api::refresh_custom_providers_from_json(settings_json).map_err(|error| error.to_string())?;
    }
    if source.as_deref().is_some_and(|previous| previous != settings_json) { api::note_provider_reload(); }
    *source = Some(settings_json.to_string());
    Ok(())
}

/// [`publish`] where a session is opened.
///
/// An operator's export that is not a list has nothing for the settings to be
/// laid under. `api` reads the variable itself, as every open under an export
/// did before the settings were laid under one: it says so in its own words
/// and notes the providers unread, and nothing is said of the settings.
/// [`publish`] itself is asked at every request ([`refresh_for_turn`]), where
/// reading the variable again would say so again at each one.
pub(crate) fn publish_at_open(settings_json: &str) -> Result<(), String> {
    let exported = env_value().filter(|_| operator_override_active());
    if exported.is_some_and(|exported| parse_array(api::CUSTOM_PROVIDERS_ENV, &exported).is_err()) {
        api::refresh_custom_providers_from_env();
        return Ok(());
    }
    publish(settings_json)
}

/// Layer settings entries under an operator override: the override wins every
/// name it declares, settings contribute the rest. A name is one name however
/// it is cased, as the settings and the catalog read it.
fn merge_operator_override(env_json: &str, settings_json: &str) -> Result<String, String> {
    let mut entries = parse_array(api::CUSTOM_PROVIDERS_ENV, env_json)?;
    for entry in parse_array("settings.providers", settings_json)? {
        let Some(name) = entry.get("name").and_then(Value::as_str) else {
            entries.push(entry);
            continue;
        };
        if !entries.iter().any(|existing| {
            existing.get("name").and_then(Value::as_str).is_some_and(|existing| existing.eq_ignore_ascii_case(name))
        }) {
            entries.push(entry);
        }
    }
    serde_json::to_string(&Value::Array(entries)).map_err(|error| error.to_string())
}

fn parse_array(label: &str, raw: &str) -> Result<Vec<Value>, String> {
    match serde_json::from_str::<Value>(raw).map_err(|error| error.to_string())? {
        Value::Array(entries) => Ok(entries),
        _ => Err(format!("{label} must be a JSON array")),
    }
}

/// Observe settings at a request boundary, including zo launched from an ordinary terminal.
/// A file change never changes the session's chosen model.
pub(crate) fn refresh_for_turn(cwd: &std::path::Path) -> Result<u64, &'static str> {
    let config = runtime::ConfigLoader::default_for(cwd).load().map_err(|_| "settings could not be read")?;
    let raw = config.custom_providers_json().unwrap_or_else(|| "[]".to_string());
    publish(&raw).map_err(|_| "the provider catalog could not be refreshed")?;
    Ok(api::provider_reload_generation())
}

#[cfg(test)]
mod tests {
    use super::merge_operator_override;

    
    const SETTINGS: &str = r#"[{"name":"deepseek","base_url":"https://api.deepseek.com","models":["deepseek-chat"],"requires_auth":false}]"#;


    #[test]
    fn the_override_wins_a_name_collision() {
        let env_json = r#"[{"name":"deepseek","base_url":"http://pinned/v1","models":["pinned"]}]"#;
        let merged = merge_operator_override(env_json, SETTINGS).expect("merge");
        let entries: Vec<serde_json::Value> = serde_json::from_str(&merged).expect("array");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["base_url"], "http://pinned/v1");
    }

    /// A provider's name is one name however it is cased, as the settings
    /// read it: the override's `DeepSeek` is the settings' `deepseek`, and
    /// wins it rather than standing beside it.
    #[test]
    fn the_override_wins_a_name_that_differs_only_in_its_case() {
        let env_json = r#"[{"name":"DeepSeek","base_url":"http://pinned/v1","models":["pinned"]}]"#;
        let merged = merge_operator_override(env_json, SETTINGS).expect("merge");
        let entries: Vec<serde_json::Value> = serde_json::from_str(&merged).expect("array");
        assert_eq!(entries.len(), 1, "{merged}");
        assert_eq!(entries[0]["base_url"], "http://pinned/v1");
    }

    #[test]
    fn a_non_array_override_is_reported_rather_than_silently_dropped() {
        let error = merge_operator_override("{}", SETTINGS).expect_err("rejected");
        assert!(error.contains("must be a JSON array"), "{error}");
    }

    /// An operator's export that is not a list. Where a session is opened
    /// `api` reads it and notes the providers unread, and nothing is reported
    /// of the settings, which are not laid under it. At a request it stays
    /// the refusal it was: shown once there, with nothing read again.
    #[test]
    fn an_export_that_is_not_a_list_is_read_by_api_at_an_open_and_refused_at_a_request() {
        let _lock = crate::test_env_lock();
        let export = crate::support::EnvVarGuard::set(api::CUSTOM_PROVIDERS_ENV, Some(r#"{"name":"zqobject"}"#));
        assert!(super::operator_override_active(), "premise: the export is the operator's, not zo's copy");
        let settings = r#"[{"name":"zqopen","base_url":"https://zqopen.invalid/v1","models":["zq-open-model"],"requires_auth":false}]"#;

        let refused = super::publish(settings).expect_err("a request's refresh is refused");
        assert!(refused.contains("must be a JSON array"), "{refused}");

        super::publish_at_open(settings).expect("nothing is reported of the settings");
        assert!(api::custom_providers_unreadable().is_some(), "the export was not said to be unread");
        assert!(api::custom_provider_for_model("zq-open-model").is_none(), "settings were laid under an export that is no list");

        drop(export);
        api::refresh_custom_providers_from_env();
        api::refresh_custom_providers_from_json("[]").expect("clear");
        assert_eq!(api::custom_providers_unreadable(), None);
    }

    /// Under an operator's export, settings whose `providers` is not a list
    /// are never merged — and are still said to be unread: the model only
    /// they declared must not be opened as a name nothing knows. The
    /// override's own providers stay as they were.
    #[test]
    fn settings_that_are_not_a_list_are_unread_under_an_operators_export_too() {
        let _lock = crate::test_env_lock();
        let _export = crate::support::EnvVarGuard::set(
            api::CUSTOM_PROVIDERS_ENV,
            Some(r#"[{"name":"zqpinned","base_url":"https://zqpinned.invalid/v1","models":["zq-pinned"],"requires_auth":false}]"#),
        );
        api::refresh_custom_providers_from_env();
        assert!(super::operator_override_active(), "premise: the export is the operator's, not zo's copy");
        assert_eq!(api::custom_providers_unreadable(), None);

        let not_a_list = r#"{"name":"zqhost","base_url":"https://zqhost.invalid/v1","models":["zq-unmerged"]}"#;
        let refused = super::publish(not_a_list).expect_err("merged");
        assert!(refused.contains("must be a JSON array"), "{refused}");
        assert!(api::custom_providers_unreadable().is_some(), "the settings were not said to be unread");
        assert!(api::custom_provider_for_model("zq-pinned").is_some(), "the override's provider stands");

        // The settings mended: merged under the export, and read.
        super::publish(SETTINGS).expect("merged");
        assert_eq!(api::custom_providers_unreadable(), None);
        api::refresh_custom_providers_from_json("[]").expect("clear");
    }
}
