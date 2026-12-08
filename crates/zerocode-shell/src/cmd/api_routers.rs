use crate::api_routers::{
    self, DiscoveredModel, ProviderEntry, ProviderModel, RouterAuth, RouterPreset, RouterRefusal,
};

#[tauri::command(async)]
pub(crate) fn api_router_presets() -> Result<Vec<RouterPreset>, String> {
    api_routers::load_presets()
}

/// Whether this machine keeps router keys (the macOS Keychain). The pane
/// words its hint and offers its key field by this, so a window with no
/// keychain never promises one; the save still refuses a key there.
#[tauri::command]
pub(crate) fn api_router_keys_kept() -> bool {
    let _crumb = crate::crumbs::Command::enter("api_router_keys_kept");
    api_routers::Keychain::of_this_machine().keeps_keys()
}

#[tauri::command(async)]
#[allow(clippy::too_many_arguments)] // Tauri command arguments are the public IPC wire.
pub(crate) async fn test_router_connection(
    source_id: Option<String>,
    expected_generation: Option<u64>,
    base_url: String,
    auth: RouterAuth,
    key: Option<String>,
    models_path: Option<String>,
    array_field: Option<String>,
    id_field: Option<String>,
    id_prefix_strip: Option<String>,
    context_field: Option<String>,
    client_fingerprint: Option<String>,
    headers: Option<std::collections::BTreeMap<String, String>>,
) -> Result<Vec<DiscoveredModel>, api_routers::ProbeFailure> {
    let key = if key.as_deref().is_none_or(|key| key.trim().is_empty()) {
        if let (Some(id), Some(generation)) = (source_id, expected_generation) {
            let base = base_url.clone();
            let auth = auth.clone();
            let fingerprint = client_fingerprint.clone();
            let headers = headers.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let path = api_routers::zo_settings_path().ok_or("provider_settings")?;
                api_routers::saved_probe_key(
                    &path,
                    &id,
                    generation,
                    &api_routers::RouterProbe {
                        base_url: &base,
                        auth: &auth,
                        key: None,
                        models_path: None,
                        array_field: None,
                        id_field: None,
                        id_prefix_strip: None,
                        context_field: None,
                        client_fingerprint: fingerprint.as_deref(),
                        headers: headers.as_ref(),
                    },
                    &api_routers::Keychain::of_this_machine(),
                )
            })
            .await
            .map_err(|error| error.to_string())??
        } else {
            key
        }
    } else {
        key
    };

    api_routers::test_router_endpoint(&api_routers::RouterProbe {
        base_url: &base_url,
        auth: &auth,
        key: key.as_deref(),
        models_path: models_path.as_deref(),
        array_field: array_field.as_deref(),
        id_field: id_field.as_deref(),
        id_prefix_strip: id_prefix_strip.as_deref(),
        context_field: context_field.as_deref(),
        client_fingerprint: client_fingerprint.as_deref(),
        headers: headers.as_ref(),
    })
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // Tauri command arguments are the public IPC wire.
pub(crate) async fn save_api_router(
    source_id: Option<String>,
    expected_generation: Option<u64>,
    auth: Option<judgment_provider::connections::Authentication>,
    judgment_protocol: Option<judgment_provider::Protocol>,
    roles: Option<Vec<String>>,
    preset_id: Option<String>,
    name: String,
    base_url: String,
    key: Option<String>,
    models: Vec<ProviderModel>,
    client_fingerprint: Option<String>,
    headers: Option<std::collections::BTreeMap<String, String>>,
) -> Result<Vec<ProviderEntry>, RouterRefusal> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = api_routers::zo_settings_path()
            .ok_or_else(|| RouterRefusal::from("설정 경로를 찾을 수 없습니다".to_string()))?;
        api_routers::save_router(
            &path,
            api_routers::RouterSave {
                source_id,
                expected_generation,
                auth,
                judgment_protocol,
                roles,
                preset_id,
                name,
                base_url,
                key,
                models,
                client_fingerprint,
                headers,
            },
            &api_routers::Keychain::of_this_machine(),
        )
        // A connection saved: zo lists other models, and the worker rows
        // offer them as soon as zo has said so.
        .inspect(|_| {
            crate::summon_lineup::refresh();
            super::managed_judgment::settings_changed();
        })
    })
    .await
    .map_err(|error| RouterRefusal::from(error.to_string()))?
}

/// A row is removed by its name; the key it read is found on the row itself.
#[tauri::command]
pub(crate) async fn remove_api_router(
    name: String,
    source_id: Option<String>,
    expected_generation: Option<u64>,
) -> Result<Vec<ProviderEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = api_routers::zo_settings_path().ok_or("설정 경로를 찾을 수 없습니다")?;
        let removed = match (source_id.as_deref(), expected_generation) {
            (Some(id), Some(generation)) => api_routers::remove_router_if_current(
                &path,
                &name,
                Some((id, generation)),
                &api_routers::Keychain::of_this_machine(),
            ),
            (None, None) => {
                api_routers::remove_router(&path, &name, &api_routers::Keychain::of_this_machine())
            }
            _ => Err("settings_changed".to_string()),
        };
        removed.inspect(|_| crate::summon_lineup::refresh())
    })
    .await
    .map_err(|error| error.to_string())?
}
