//! `PluginManager` — discovery + install/update/uninstall + state I/O.
//!
//! Owns the [`PluginManagerConfig`] and the cached [`PluginRegistry`]
//! (and a second one of the installed plugins alone). Every
//! observable change to `~/.zo/plugins/installed.json` or the
//! enabled-flag in `settings.json` flows through one of this type's
//! methods so the caches stay in sync.
//!
//! The manager composes helpers from the rest of the crate:
//! [`PluginDefinition::load`] resolves a discovered root,
//! [`install::*`] handles parsing + materialising + copying sources,
//! [`manifest_io::plugin_manifest_path`] locates `plugin.json`, and
//! [`path_validators::*`] (re-exported via the registered plugin) keeps
//! command paths valid at activation time.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use super::install::{
    copy_dir_all, discover_plugin_dirs, ensure_object, git_head_commit, hash_plugin_tree,
    materialize_source, parse_install_source, resolve_local_source, update_settings_json,
    write_atomic,
};
use super::manifest_io::plugin_manifest_path;
use super::registry::PluginDiscovery;
use super::util::{describe_install_source, plugin_id, sanitize_plugin_id, unix_time_ms};
use super::{
    load_plugin_from_directory, InstalledPluginRecord, InstalledPluginRegistry, PluginDefinition,
    PluginError, PluginHooks, PluginInstallSource, PluginLoadFailure, PluginManagerConfig,
    PluginManifest, PluginRegistry, PluginRegistryReport, PluginSummary, PluginTool,
    RegisteredPlugin,
};

pub(crate) const SETTINGS_FILE_NAME: &str = "settings.json";
pub(crate) const REGISTRY_FILE_NAME: &str = "installed.json";

#[derive(Debug, Clone)]
pub struct PluginManager {
    config: PluginManagerConfig,
    cache: Arc<Mutex<PluginManagerCache>>,
}

#[derive(Debug, Default)]
struct PluginManagerCache {
    registry: Option<PluginRegistry>,
    installed_registry: Option<PluginRegistry>,
}

impl PartialEq for PluginManager {
    fn eq(&self, other: &Self) -> bool {
        self.config == other.config
    }
}

impl Eq for PluginManager {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    pub plugin_id: String,
    pub version: String,
    pub install_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateOutcome {
    pub plugin_id: String,
    pub old_version: String,
    pub new_version: String,
    pub install_path: PathBuf,
}

impl PluginManager {
    #[must_use]
    pub fn new(config: PluginManagerConfig) -> Self {
        Self {
            config,
            cache: Arc::new(Mutex::new(PluginManagerCache::default())),
        }
    }

    #[must_use]
    pub fn install_root(&self) -> PathBuf {
        self.config
            .install_root
            .clone()
            .unwrap_or_else(|| self.config.config_home.join("plugins").join("installed"))
    }

    #[must_use]
    pub fn registry_path(&self) -> PathBuf {
        self.config.registry_path.clone().unwrap_or_else(|| {
            self.config
                .config_home
                .join("plugins")
                .join(REGISTRY_FILE_NAME)
        })
    }

    #[must_use]
    pub fn settings_path(&self) -> PathBuf {
        self.config.config_home.join(SETTINGS_FILE_NAME)
    }

    pub fn plugin_registry(&self) -> Result<PluginRegistry, PluginError> {
        if let Some(registry) = self.cached_registry() {
            return Ok(registry);
        }

        let registry = self.plugin_registry_report()?.into_registry()?;
        self.store_cached_registry(registry.clone());
        Ok(registry)
    }

    pub fn plugin_registry_report(&self) -> Result<PluginRegistryReport, PluginError> {
        if let Some(registry) = self.cached_registry() {
            return Ok(PluginRegistryReport::new(registry, Vec::new()));
        }

        self.forget_missing_plugins()?;
        let report = self.plugin_registry_report_read_only()?;
        if !report.has_failures() {
            self.store_cached_registry(report.registry().clone());
        }
        Ok(report)
    }

    pub fn plugin_registry_read_only(&self) -> Result<PluginRegistry, PluginError> {
        self.plugin_registry_report_read_only()?.into_registry()
    }

    pub fn plugin_registry_report_read_only(&self) -> Result<PluginRegistryReport, PluginError> {
        let mut discovery = self.discover_installed_plugins()?;
        let external = self.discover_external_directory_plugins(&discovery.plugins)?;
        discovery.extend(external);
        Ok(self.build_registry_report(discovery))
    }

    pub fn list_plugins(&self) -> Result<Vec<PluginSummary>, PluginError> {
        Ok(self.plugin_registry()?.summaries())
    }

    pub fn list_installed_plugins(&self) -> Result<Vec<PluginSummary>, PluginError> {
        Ok(self.installed_plugin_registry()?.summaries())
    }

    pub fn aggregated_hooks(&self) -> Result<PluginHooks, PluginError> {
        self.plugin_registry()?.aggregated_hooks()
    }

    pub fn aggregated_tools(&self) -> Result<Vec<PluginTool>, PluginError> {
        self.plugin_registry()?.aggregated_tools()
    }

    pub fn validate_plugin_source(&self, source: &str) -> Result<PluginManifest, PluginError> {
        let path = resolve_local_source(source)?;
        load_plugin_from_directory(&path)
    }

    pub fn install(&mut self, source: &str) -> Result<InstallOutcome, PluginError> {
        let install_source = parse_install_source(source)?;
        let temp_root = self.install_root().join(".tmp");
        let staged_source = materialize_source(&install_source, &temp_root)?;
        let is_git_source = matches!(install_source, PluginInstallSource::GitUrl { .. });
        let manifest = load_plugin_from_directory(&staged_source)?;
        // Record the exact commit checked out (provenance) before the staged
        // git tree is cleaned up.
        let resolved_commit = is_git_source
            .then(|| git_head_commit(&staged_source))
            .flatten();

        let plugin_id = plugin_id(&manifest.name);
        let install_path = self.install_root().join(sanitize_plugin_id(&plugin_id));
        if install_path.exists() {
            fs::remove_dir_all(&install_path)?;
        }
        copy_dir_all(&staged_source, &install_path)?;
        if is_git_source {
            let _ = fs::remove_dir_all(&staged_source);
        }
        // Integrity baseline over the materialised copy, checked on every load.
        let content_sha256 = Some(hash_plugin_tree(&install_path)?);

        let now = unix_time_ms();
        let record = InstalledPluginRecord {
            id: plugin_id.clone(),
            name: manifest.name,
            version: manifest.version.clone(),
            description: manifest.description,
            install_path: install_path.clone(),
            source: install_source,
            installed_at_unix_ms: now,
            updated_at_unix_ms: now,
            resolved_commit,
            content_sha256,
        };

        let mut registry = self.load_registry()?;
        registry.plugins.insert(plugin_id.clone(), record);
        self.store_registry(&registry)?;
        self.write_enabled_state(&plugin_id, Some(true))?;
        self.config.enabled_plugins.insert(plugin_id.clone(), true);
        self.invalidate_cache();

        Ok(InstallOutcome {
            plugin_id,
            version: manifest.version,
            install_path,
        })
    }

    pub fn enable(&mut self, plugin_id: &str) -> Result<(), PluginError> {
        self.ensure_known_plugin(plugin_id)?;
        self.write_enabled_state(plugin_id, Some(true))?;
        self.config
            .enabled_plugins
            .insert(plugin_id.to_string(), true);
        self.invalidate_cache();
        Ok(())
    }

    pub fn disable(&mut self, plugin_id: &str) -> Result<(), PluginError> {
        self.ensure_known_plugin(plugin_id)?;
        self.write_enabled_state(plugin_id, Some(false))?;
        self.config
            .enabled_plugins
            .insert(plugin_id.to_string(), false);
        self.invalidate_cache();
        Ok(())
    }

    pub fn uninstall(&mut self, plugin_id: &str) -> Result<(), PluginError> {
        let mut registry = self.load_registry()?;
        let record = registry.plugins.remove(plugin_id).ok_or_else(|| {
            PluginError::NotFound(format!("plugin `{plugin_id}` is not installed"))
        })?;
        if record.install_path.exists() {
            fs::remove_dir_all(&record.install_path)?;
        }
        self.store_registry(&registry)?;
        self.write_enabled_state(plugin_id, None)?;
        self.config.enabled_plugins.remove(plugin_id);
        self.invalidate_cache();
        Ok(())
    }

    pub fn update(&mut self, plugin_id: &str) -> Result<UpdateOutcome, PluginError> {
        let mut registry = self.load_registry()?;
        let record = registry.plugins.get(plugin_id).cloned().ok_or_else(|| {
            PluginError::NotFound(format!("plugin `{plugin_id}` is not installed"))
        })?;

        let temp_root = self.install_root().join(".tmp");
        let staged_source = materialize_source(&record.source, &temp_root)?;
        let is_git_source = matches!(record.source, PluginInstallSource::GitUrl { .. });
        let manifest = load_plugin_from_directory(&staged_source)?;
        let resolved_commit = is_git_source
            .then(|| git_head_commit(&staged_source))
            .flatten();

        if record.install_path.exists() {
            fs::remove_dir_all(&record.install_path)?;
        }
        copy_dir_all(&staged_source, &record.install_path)?;
        if is_git_source {
            let _ = fs::remove_dir_all(&staged_source);
        }
        let content_sha256 = Some(hash_plugin_tree(&record.install_path)?);

        let updated_record = InstalledPluginRecord {
            version: manifest.version.clone(),
            description: manifest.description,
            updated_at_unix_ms: unix_time_ms(),
            resolved_commit,
            content_sha256,
            ..record.clone()
        };
        registry
            .plugins
            .insert(plugin_id.to_string(), updated_record);
        self.store_registry(&registry)?;
        self.invalidate_cache();

        Ok(UpdateOutcome {
            plugin_id: plugin_id.to_string(),
            old_version: record.version,
            new_version: manifest.version,
            install_path: record.install_path,
        })
    }

    /// Drops the records of plugins whose folder is gone.
    fn forget_missing_plugins(&self) -> Result<(), PluginError> {
        let mut registry = self.load_registry()?;
        let recorded = registry.plugins.len();
        registry
            .plugins
            .retain(|_, record| plugin_manifest_path(&record.install_path).is_ok());
        if registry.plugins.len() < recorded {
            self.store_registry(&registry)?;
        }
        Ok(())
    }

    /// The plugins of the install folders, the main one first: of one id, the
    /// first folder's copy loads. The other folders are never written, but
    /// what an install recorded there says as much about a copy as here.
    fn discover_installed_plugins(&self) -> Result<PluginDiscovery, PluginError> {
        let mut discovery = PluginDiscovery::default();
        let mut seen_ids = BTreeSet::new();
        let mut seen_paths = BTreeSet::new();
        let others = self.config.discovery_install_roots.iter();
        let roots = std::iter::once((self.install_root(), self.registry_path()))
            .chain(others.map(|root| (root.clone(), secondary_registry_path(root))));
        for (install_root, registry_path) in roots {
            let registry = load_registry_at(&registry_path)?;
            for (install_path, record) in plugin_folders(&install_root, &registry)? {
                if !seen_paths.insert(install_path.clone()) {
                    continue;
                }
                let source = record.map_or_else(
                    || install_path.display().to_string(),
                    |record| describe_install_source(&record.source),
                );
                // Before a copy loads, it must stand inside its install folder
                // and hold the bytes its install recorded.
                let loaded = validate_installed_plugin_path(&install_root, &install_path)
                    .and_then(|()| match record {
                        Some(record) => verify_plugin_integrity(record, &install_path),
                        None => Ok(()),
                    })
                    .and_then(|()| PluginDefinition::load(&install_path, source.clone()));
                match loaded {
                    Ok(mut plugin) => {
                        plugin.metadata.install_record = record.is_some();
                        if seen_ids.insert(plugin.metadata.id.clone()) {
                            discovery.push_plugin(plugin);
                        }
                    }
                    Err(error) => {
                        // A recorded plugin keeps its id even when it fails, so
                        // a copy in a later folder does not take its place.
                        seen_ids.extend(record.map(|record| record.id.clone()));
                        discovery.push_failure(PluginLoadFailure::new(install_path, source, error));
                    }
                }
            }
        }
        Ok(discovery)
    }

    fn discover_external_directory_plugins(
        &self,
        existing_plugins: &[PluginDefinition],
    ) -> Result<PluginDiscovery, PluginError> {
        let mut discovery = PluginDiscovery::default();

        for directory in &self.config.external_dirs {
            for root in discover_plugin_dirs(directory)? {
                let source = root.display().to_string();
                match PluginDefinition::load(&root, source.clone()) {
                    Ok(plugin) => {
                        if existing_plugins
                            .iter()
                            .chain(discovery.plugins.iter())
                            .all(|existing| existing.metadata.id != plugin.metadata.id)
                        {
                            discovery.push_plugin(plugin);
                        }
                    }
                    Err(error) => {
                        discovery.push_failure(PluginLoadFailure::new(root, source, error));
                    }
                }
            }
        }

        Ok(discovery)
    }

    pub fn installed_plugin_registry_report(&self) -> Result<PluginRegistryReport, PluginError> {
        if let Some(registry) = self.cached_installed_registry() {
            return Ok(PluginRegistryReport::new(registry, Vec::new()));
        }

        self.forget_missing_plugins()?;
        let report = self.build_registry_report(self.discover_installed_plugins()?);
        if !report.has_failures() {
            self.store_cached_installed_registry(report.registry().clone());
        }
        Ok(report)
    }

    fn ensure_known_plugin(&self, plugin_id: &str) -> Result<(), PluginError> {
        if self.plugin_registry()?.contains(plugin_id) {
            Ok(())
        } else {
            Err(PluginError::NotFound(format!(
                "plugin `{plugin_id}` is not installed or discoverable"
            )))
        }
    }

    pub(crate) fn load_registry(&self) -> Result<InstalledPluginRegistry, PluginError> {
        load_registry_at(&self.registry_path())
    }

    pub(crate) fn store_registry(
        &self,
        registry: &InstalledPluginRegistry,
    ) -> Result<(), PluginError> {
        let path = self.registry_path();
        write_atomic(&path, serde_json::to_string_pretty(registry)?.as_bytes())?;
        Ok(())
    }

    pub(crate) fn write_enabled_state(
        &self,
        plugin_id: &str,
        enabled: Option<bool>,
    ) -> Result<(), PluginError> {
        update_settings_json(&self.settings_path(), |root| {
            let enabled_plugins = ensure_object(root, "enabledPlugins");
            match enabled {
                Some(value) => {
                    enabled_plugins.insert(plugin_id.to_string(), Value::Bool(value));
                }
                None => {
                    enabled_plugins.remove(plugin_id);
                }
            }
        })
    }

    fn installed_plugin_registry(&self) -> Result<PluginRegistry, PluginError> {
        if let Some(registry) = self.cached_installed_registry() {
            return Ok(registry);
        }

        let registry = self.installed_plugin_registry_report()?.into_registry()?;
        self.store_cached_installed_registry(registry.clone());
        Ok(registry)
    }

    fn build_registry_report(&self, discovery: PluginDiscovery) -> PluginRegistryReport {
        PluginRegistryReport::new(
            PluginRegistry::new(
                discovery
                    .plugins
                    .into_iter()
                    .map(|plugin| {
                        let turned_on = self.config.enabled_plugins.get(&plugin.metadata.id);
                        let enabled = turned_on.copied().unwrap_or(false);
                        RegisteredPlugin::new(plugin, enabled)
                    })
                    .collect(),
            ),
            discovery.failures,
        )
    }

    fn cached_registry(&self) -> Option<PluginRegistry> {
        self.cache
            .lock()
            // Poison policy: recover — the cache is two independent
            // Option<PluginRegistry> memo fields (single-value writes); a
            // poisoned holder leaves at worst a stale/None entry that the
            // next load recomputes. (plugins deliberately has no api dep,
            // so the shared lock_recovered helper is out of reach here.)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .registry
            .clone()
    }

    fn store_cached_registry(&self, registry: PluginRegistry) {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .registry = Some(registry);
    }

    fn cached_installed_registry(&self) -> Option<PluginRegistry> {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .installed_registry
            .clone()
    }

    fn store_cached_installed_registry(&self, registry: PluginRegistry) {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .installed_registry = Some(registry);
    }

    fn invalidate_cache(&self) {
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.registry = None;
        cache.installed_registry = None;
    }
}

/// The plugin folders of `install_root`, each with the record its install left,
/// then the recorded ones: one of them may stand outside the folder.
fn plugin_folders<'a>(
    install_root: &Path,
    registry: &'a InstalledPluginRegistry,
) -> Result<Vec<(PathBuf, Option<&'a InstalledPluginRecord>)>, PluginError> {
    let records = registry.plugins.values();
    let mut folders = Vec::new();
    for path in discover_plugin_dirs(install_root)? {
        let record = records.clone().find(|record| record.install_path == path);
        folders.push((path, record));
    }
    folders.extend(
        records
            .filter(|record| plugin_manifest_path(&record.install_path).is_ok())
            .map(|record| (record.install_path.clone(), Some(record))),
    );
    Ok(folders)
}

fn load_registry_at(path: &Path) -> Result<InstalledPluginRegistry, PluginError> {
    match fs::read_to_string(path) {
        Ok(contents) if contents.trim().is_empty() => Ok(InstalledPluginRegistry::default()),
        Ok(contents) => Ok(serde_json::from_str(&contents)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(InstalledPluginRegistry::default())
        }
        Err(error) => Err(PluginError::Io(error)),
    }
}

fn secondary_registry_path(install_root: &Path) -> PathBuf {
    install_root
        .parent()
        .map_or_else(|| install_root.join(REGISTRY_FILE_NAME), |parent| {
            parent.join(REGISTRY_FILE_NAME)
        })
}

fn validate_installed_plugin_path(install_root: &Path, install_path: &Path) -> Result<(), PluginError> {
    let metadata = fs::symlink_metadata(install_path)?;
    if metadata.file_type().is_symlink() {
        return Err(PluginError::InvalidManifest(format!(
            "installed plugin directory `{}` must not be a symlink",
            install_path.display(),
        )));
    }

    let canonical_root = install_root.canonicalize().map_err(|error| {
        PluginError::InvalidManifest(format!(
            "configured install root `{}` could not be resolved for containment check: {error}",
            install_root.display(),
        ))
    })?;
    let canonical_path = install_path.canonicalize().map_err(|error| {
        PluginError::InvalidManifest(format!(
            "installed plugin directory `{}` could not be resolved for containment check: {error}",
            install_path.display(),
        ))
    })?;
    if !canonical_path.starts_with(&canonical_root) {
        return Err(PluginError::InvalidManifest(format!(
            "installed plugin directory `{}` resolves outside configured install root `{}`",
            install_path.display(),
            install_root.display(),
        )));
    }
    Ok(())
}

/// Verify that an installed plugin's on-disk tree still matches the SHA-256
/// recorded at install time. Records without a stored digest (installed before
/// supply-chain checks existed) pass unconditionally.
fn verify_plugin_integrity(
    record: &InstalledPluginRecord,
    install_path: &Path,
) -> Result<(), PluginError> {
    let Some(expected) = record.content_sha256.as_deref() else {
        return Ok(());
    };
    let actual = hash_plugin_tree(install_path)?;
    if actual == expected {
        Ok(())
    } else {
        Err(PluginError::IntegrityMismatch(format!(
            "plugin `{}` failed its integrity check: contents at {} no longer match the digest recorded at install time",
            record.id,
            install_path.display(),
        )))
    }
}
