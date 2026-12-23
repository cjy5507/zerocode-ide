//! One plugin read from its folder: what its manifest declares, every path
//! made absolute against that folder.

use std::path::Path;

use super::manifest_io::{resolve_hooks, resolve_lifecycle, resolve_tools};
use super::path_validators::{
    run_lifecycle_commands, validate_hook_paths, validate_lifecycle_paths, validate_tool_paths,
};
use super::util::plugin_id;
use super::{
    load_plugin_from_directory, PluginCommandManifest, PluginError, PluginHooks, PluginLifecycle,
    PluginMetadata, PluginTool,
};

#[derive(Debug, Clone, PartialEq)]
pub struct PluginDefinition {
    pub(crate) metadata: PluginMetadata,
    pub(crate) hooks: PluginHooks,
    pub(crate) lifecycle: PluginLifecycle,
    pub(crate) tools: Vec<PluginTool>,
    /// Top-level slash commands this plugin contributes. Each entry's
    /// `command` is a script path relative to the plugin root.
    pub(crate) commands: Vec<PluginCommandManifest>,
}

impl PluginDefinition {
    /// Reads the plugin in `root`; `source` is where a person got it from.
    pub(crate) fn load(root: &Path, source: String) -> Result<Self, PluginError> {
        let manifest = load_plugin_from_directory(root)?;
        let metadata = PluginMetadata {
            id: plugin_id(&manifest.name),
            name: manifest.name,
            version: manifest.version,
            description: manifest.description,
            source,
            root: Some(root.to_path_buf()),
            install_record: false,
        };
        Ok(Self {
            hooks: resolve_hooks(root, &manifest.hooks),
            lifecycle: resolve_lifecycle(root, &manifest.lifecycle),
            tools: resolve_tools(root, &metadata.id, &metadata.name, &manifest.tools),
            commands: manifest.commands,
            metadata,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), PluginError> {
        let root = self.metadata.root.as_deref();
        validate_hook_paths(root, &self.hooks)?;
        validate_lifecycle_paths(root, &self.lifecycle)?;
        validate_tool_paths(root, &self.tools)
    }

    pub(crate) fn initialize(&self) -> Result<(), PluginError> {
        run_lifecycle_commands(&self.metadata, &self.lifecycle, "init", &self.lifecycle.init)
    }

    pub(crate) fn shutdown(&self) -> Result<(), PluginError> {
        run_lifecycle_commands(&self.metadata, &self.lifecycle, "shutdown", &self.lifecycle.shutdown)
    }
}
