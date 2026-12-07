mod allow_always_narrow;
mod local_record;
mod mcp_edit;
mod mcp_secrets;
mod parsers;
mod repository_narrows;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::json::JsonValue;
use crate::sandbox::SandboxConfig;

pub use self::local_record::{
    forget as forget_local_file, is_recorded_kind as is_recorded_local_file_kind,
    recorded as local_file_recorded, remember as remember_local_file,
    RECORD_FILE as LOCAL_RECORD_FILE, RECORDED_FILES as RECORDED_LOCAL_FILES,
};
pub use self::allow_always_narrow::{
    narrow_broad_allow_always_rules, take_allow_always_narrow_notice, AllowAlwaysNarrowing,
    NarrowedRule,
};
pub use self::mcp_edit::{
    refuse_trust_where_no_record_counts, remove_mcp_server, trust_mcp_server,
    untrust_mcp_server, write_mcp_server, McpEdit,
};
pub use self::mcp_secrets::{
    mcp_literal_secrets, move_mcp_literal_to_reference, persons_own_literal_secrets,
    persons_own_settings_secrets, slot_holds_literal_secret, McpLiteralSecret,
    PersonsOwnSettingsSecrets, SkippedSettingsFile,
};

pub(crate) use self::parsers::mcp_keys;
use self::parsers::{
    collect_non_command_hook_warnings, deep_merge_objects, extend_unique, merge_lsp_servers,
    merge_mcp_servers, optional_string_map, parse_json_object_contents,
    parse_optional_hooks_config, parse_optional_model, parse_optional_oauth_config,
    parse_optional_permission_mode, parse_optional_permission_rules, parse_optional_plugin_config,
    parse_optional_review_config, parse_optional_sandbox_config, parse_optional_ship_config,
    parse_trusted_mcp_server_names, read_optional_json_object, validate_optional_hooks_config,
};

/// Schema name advertised by generated settings files.
pub const ZO_SETTINGS_SCHEMA_NAME: &str = "SettingsSchema";

/// The project's record of the MCP servers an operator has consented to run,
/// as a person types it. The one spelling: the parser that reads the record,
/// the writer that records a name in it, and the message that explains the
/// gate all name this constant.
pub const TRUSTED_MCP_SERVERS_FILE: &str = mcp_keys::TRUSTED_SERVERS_FILE;
/// The settings key that turns the desk guard off ([`crate::desk_guard`]).
const DESK_GUARD_KEY: &str = crate::desk_guard::SETTING;
/// Origin of a loaded settings file in the configuration precedence chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConfigSource {
    User,
    Project,
    Local,
}

/// Effective permission mode after decoding config values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedPermissionMode {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

/// A discovered config file and the scope it contributes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigEntry {
    pub source: ConfigSource,
    pub path: PathBuf,
}

/// Fully merged runtime configuration plus parsed feature-specific views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeConfig {
    merged: BTreeMap<String, JsonValue>,
    persons_own: BTreeMap<String, JsonValue>,
    loaded_entries: Vec<ConfigEntry>,
    feature_config: RuntimeFeatureConfig,
}

/// Parsed plugin-related settings extracted from runtime config.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimePluginConfig {
    enabled_plugins: BTreeMap<String, bool>,
    external_directories: Vec<String>,
    install_root: Option<String>,
    registry_path: Option<String>,
    bundled_root: Option<String>,
}

/// Parsed review-related settings extracted from runtime config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeReviewConfig {
    auto_after_edits: Option<NonZeroU32>,
}

impl Default for RuntimeReviewConfig {
    fn default() -> Self {
        Self::new(Some(1))
    }
}

/// Trusted user-configured commands used by `/ship`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeShipConfig {
    gates: Vec<String>,
    deploy: Option<String>,
}

impl Default for RuntimeShipConfig {
    fn default() -> Self {
        Self {
            gates: vec![
                "cargo test --workspace --locked".to_string(),
                "cargo clippy --workspace --all-targets --locked -- -D warnings".to_string(),
                "git diff --check".to_string(),
            ],
            deploy: None,
        }
    }
}

/// Parsed `secondBrain` settings: where the vault is and whether a session may
/// write what it learned back into it.
///
/// Absent settings mean "no vault, write-back irrelevant" — the whole feature
/// is then off, and its cost is one absent map key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSecondBrainConfig {
    vault: Option<String>,
    write_back: bool,
}

impl Default for RuntimeSecondBrainConfig {
    fn default() -> Self {
        Self {
            vault: None,
            // Reading a vault and never adding to it makes the second brain a
            // library instead of a brain, so the default is on. The switch
            // exists for a vault somebody wants zo to consult read-only.
            write_back: true,
        }
    }
}

impl RuntimeSecondBrainConfig {
    /// `secondBrain.vault`, trimmed, when it is a non-empty string.
    #[must_use]
    pub fn vault(&self) -> Option<&str> {
        self.vault.as_deref()
    }

    /// `secondBrain.writeBack` — whether session-end promotion may append to
    /// the vault. Defaults to `true`.
    #[must_use]
    pub const fn write_back(&self) -> bool {
        self.write_back
    }
}

/// Structured feature configuration consumed by runtime subsystems.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // each bool is an independent user-facing feature gate, not a state machine
pub struct RuntimeFeatureConfig {
    hooks: RuntimeHookConfig,
    plugins: RuntimePluginConfig,
    review: RuntimeReviewConfig,
    ship: RuntimeShipConfig,
    mcp: McpConfigCollection,
    lsp: LspConfigCollection,
    oauth: Option<OAuthConfig>,
    model: Option<String>,
    permission_mode: Option<ResolvedPermissionMode>,
    permission_rules: RuntimePermissionRuleConfig,
    /// The settings file behind each rule, so a warning about a rule can name
    /// the file to fix (t-81312).
    permission_rule_sources: Vec<PermissionRuleSource>,
    sandbox: SandboxConfig,
    /// Extra environment variables declared under settings.json `env`, injected
    /// into every zo-spawned subprocess (bash tool, hooks, powershell). CC
    /// parity: `settings.env` is a session-wide environment overlay. Previously
    /// parsed for display (`/config env`) yet never reaching any child — a
    /// silent footgun where a declared `env` block did nothing.
    env: BTreeMap<String, String>,
    auto_compact_enabled: bool,
    /// Settings `autoCompactThresholdPercent`: user override for the full
    /// auto-compaction ceiling as a percent of the model context window,
    /// clamped to 20–95 at parse. `None` keeps the model-family policy
    /// defaults (80% Claude, 85% otherwise).
    auto_compact_threshold_percent: Option<u8>,
    auto_memory_enabled: bool,
    /// Settings `specLiteralAutopatchEnabled`: opt-in (t-132606). When on, a
    /// finished turn rewrites a backticked literal of the request that a file
    /// this turn's own tools edited reproduced in the wrong case
    /// (`(Deprecated)` for `` `(DEPRECATED)` ``), and names each file it
    /// rewrote. Defaults off: it writes files nobody asked it to write in
    /// that turn's words, and never in a read-only (plan) turn.
    spec_literal_autopatch_enabled: bool,
    team_inbox_digest_enabled: bool,
    team_inbox_digest_max_updates: usize,
    /// Settings `deskGuard`: whether a shell command of the model's that
    /// moves the person's screen is refused ([`crate::desk_guard`],
    /// t-104888). Defaults on; only a person's own settings turn it off — a
    /// repository's `.zo/settings.json` cannot.
    desk_guard: bool,
    checkpoint_durable: bool,
    /// Settings `tui.inlineMode`: render the interactive TUI in the primary
    /// screen and emit settled transcript content into native scrollback.
    ///
    /// Three-state on purpose. Inline is now the default presentation, so an
    /// absent key (`None`) must mean "take the default" rather than "the user
    /// asked for fullscreen" — while an explicit `false` from someone who set
    /// it back when fullscreen was the default still pins fullscreen.
    tui_inline_mode: Option<bool>,
    /// Settings `secondBrain`: the knowledge vault zo consults and adds to.
    second_brain: RuntimeSecondBrainConfig,
    /// What the workspace's `.zo/settings.local.json` said that went unused
    /// because zo did not write that file as it stands, so it is read as the
    /// repository's (153). Names from the loader's own list — never text from
    /// the file.
    unowned_local_settings: Vec<&'static str>,
    /// Whether an "always allow" granted in this workspace lasts for the
    /// session only: its `.zo/settings.local.json` is a file zo did not write
    /// as it stands and that grants something, so zo does not write into it
    /// (153).
    always_allow_for_the_session_only: bool,
    /// Warnings collected while loading hooks (stripped repo hooks or skipped
    /// non-command hook entries).
    hook_warnings: Vec<String>,
}

impl Default for RuntimeFeatureConfig {
    fn default() -> Self {
        Self {
            hooks: RuntimeHookConfig::default(),
            plugins: RuntimePluginConfig::default(),
            review: RuntimeReviewConfig::default(),
            ship: RuntimeShipConfig::default(),
            mcp: McpConfigCollection::default(),
            lsp: LspConfigCollection::default(),
            oauth: None,
            model: None,
            permission_mode: None,
            permission_rules: RuntimePermissionRuleConfig::default(),
            permission_rule_sources: Vec::new(),
            sandbox: SandboxConfig::default(),
            env: BTreeMap::new(),
            auto_compact_enabled: true,
            auto_compact_threshold_percent: None,
            auto_memory_enabled: true,
            spec_literal_autopatch_enabled: false,
            team_inbox_digest_enabled: true,
            team_inbox_digest_max_updates: 8,
            desk_guard: true,
            checkpoint_durable: false,
            tui_inline_mode: None,
            second_brain: RuntimeSecondBrainConfig::default(),
            unowned_local_settings: Vec::new(),
            always_allow_for_the_session_only: false,
            hook_warnings: Vec::new(),
        }
    }
}

/// Tool-name matcher gating a hook command, mirroring Claude Code's matcher
/// semantics so an existing CC hook config routes identically here:
///
/// * `Any` — `"*"`, `""`, or omitted: runs for every tool.
/// * `Exact` — matcher contains only `[A-Za-z0-9_|]`, read as a `|`-separated
///   list of literal tool names (`"Bash"`, `"Edit|Write"`).
/// * `Regex` — anything else is a regular expression over the tool name
///   (`"mcp__.*"`, `"^Notebook"`).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub enum HookMatcher {
    #[default]
    Any,
    Exact(Vec<String>),
    Regex(String),
}

impl HookMatcher {
    /// Classify a raw matcher string from settings.json.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        if raw.is_empty() || raw == "*" {
            return Self::Any;
        }
        if raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '|')
        {
            return Self::Exact(
                raw.split('|')
                    .filter(|name| !name.is_empty())
                    .map(ToOwned::to_owned)
                    .collect(),
            );
        }
        Self::Regex(raw.to_owned())
    }

    /// Whether this matcher accepts `tool_name`, under any name the tool
    /// answers to: `Edit|Write` written for Claude Code and `edit_file` written
    /// for an older zo both meet a call to zo's edit tool
    /// (`core_types::tool_names`, t-96186). An invalid regex matches nothing —
    /// the pattern is user-supplied, so we fail closed rather than panic.
    /// Compilation is per call, which is fine: hook command lists are tiny and
    /// fire rarely, and caching would force a non-`Eq` field onto every config
    /// clone.
    #[must_use]
    pub fn matches(&self, tool_name: &str) -> bool {
        use core_types::tool_names::{tool_key, CoreTool};
        match self {
            Self::Any => true,
            Self::Exact(names) => {
                let key = tool_key(tool_name);
                names.iter().any(|name| tool_key(name) == key)
            }
            Self::Regex(pattern) => regex::Regex::new(pattern).is_ok_and(|re| {
                CoreTool::of(tool_name).map_or_else(
                    || re.is_match(tool_name),
                    |tool| re.is_match(tool.wire()) || re.is_match(tool.handler()),
                )
            }),
        }
    }
}

/// A hook command paired with the tool-name matcher and per-rule execution
/// options that gate it. A flat command string in settings.json parses to
/// [`HookRule::any`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRule {
    matcher: HookMatcher,
    command: String,
    timeout_seconds: Option<u64>,
    is_async: bool,
    enabled: bool,
    status_message: Option<String>,
    once: bool,
}

impl HookRule {
    /// A rule that runs for every tool (the flat-list / no-matcher form).
    #[must_use]
    pub fn any(command: impl Into<String>) -> Self {
        Self {
            matcher: HookMatcher::Any,
            command: command.into(),
            timeout_seconds: None,
            is_async: false,
            enabled: true,
            status_message: None,
            once: false,
        }
    }

    /// A rule gated by `matcher`.
    #[must_use]
    pub fn new(matcher: HookMatcher, command: impl Into<String>) -> Self {
        Self {
            matcher,
            command: command.into(),
            timeout_seconds: None,
            is_async: false,
            enabled: true,
            status_message: None,
            once: false,
        }
    }

    #[must_use]
    pub fn with_timeout_seconds(mut self, timeout_seconds: Option<u64>) -> Self {
        self.timeout_seconds = timeout_seconds;
        self
    }

    #[must_use]
    pub fn with_async(mut self, is_async: bool) -> Self {
        self.is_async = is_async;
        self
    }

    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    #[must_use]
    pub fn with_status_message(mut self, status_message: Option<String>) -> Self {
        self.status_message = status_message;
        self
    }

    #[must_use]
    pub fn with_once(mut self, once: bool) -> Self {
        self.once = once;
        self
    }

    #[must_use]
    pub fn command(&self) -> &str {
        &self.command
    }

    #[must_use]
    pub fn matcher(&self) -> &HookMatcher {
        &self.matcher
    }

    #[must_use]
    pub fn timeout_seconds(&self) -> Option<u64> {
        self.timeout_seconds
    }

    #[must_use]
    pub fn is_async(&self) -> bool {
        self.is_async
    }

    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    #[must_use]
    pub fn status_message(&self) -> Option<&str> {
        self.status_message.as_deref()
    }

    #[must_use]
    pub fn is_once(&self) -> bool {
        self.once
    }
}

impl std::fmt::Display for HookRule {
    /// `command` for an unmatched rule, `[Bash|Edit] command` for an exact
    /// matcher, `[/mcp__.*/ ] command` for a regex — so `zo hooks` shows
    /// which tools each command is gated to.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.matcher {
            HookMatcher::Any => write!(f, "{}", self.command),
            HookMatcher::Exact(names) => write!(f, "[{}] {}", names.join("|"), self.command),
            HookMatcher::Regex(pattern) => write!(f, "[/{pattern}/] {}", self.command),
        }
    }
}

/// Hook rules grouped by lifecycle stage.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeHookConfig {
    pre_tool_use: Vec<HookRule>,
    post_tool_use: Vec<HookRule>,
    post_tool_use_failure: Vec<HookRule>,
    session_start: Vec<HookRule>,
    session_end: Vec<HookRule>,
    user_prompt_submit: Vec<HookRule>,
    pre_compact: Vec<HookRule>,
    post_compact: Vec<HookRule>,
    subagent_start: Vec<HookRule>,
    subagent_stop: Vec<HookRule>,
    turn_start: Vec<HookRule>,
    turn_end: Vec<HookRule>,
    permission_request: Vec<HookRule>,
    permission_denied: Vec<HookRule>,
    cwd_changed: Vec<HookRule>,
    task_created: Vec<HookRule>,
    task_completed: Vec<HookRule>,
    file_changed: Vec<HookRule>,
    notification: Vec<HookRule>,
    timeout_seconds: Option<u64>,
    disabled_all: bool,
    env: BTreeMap<String, String>,
}

/// One permission rule as a settings file wrote it: the file, the
/// `permissions` list, and the rule.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PermissionRuleSource {
    path: PathBuf,
    list: &'static str,
    rule: String,
}

/// Raw permission rule lists grouped by allow, deny, and ask behavior.
///
/// `allow`/`deny`/`ask` are the legacy category vectors (first match within a
/// vector, with category precedence deny > ask > allow). `rules` is the optional
/// OpenCode-compatible ordered form (`"bash(git *)=allow"`); when non-empty the
/// last matching ordered rule wins and supersedes the category vectors.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimePermissionRuleConfig {
    allow: Vec<String>,
    deny: Vec<String>,
    ask: Vec<String>,
    rules: Vec<String>,
}

/// Collection of configured MCP servers after scope-aware merging.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpConfigCollection {
    servers: BTreeMap<String, ScopedMcpServerConfig>,
    /// Project-scoped servers the supply-chain trust gate skipped (see
    /// [`UntrustedMcpServer`]). Kept separate from `servers` so they never load,
    /// but surfaced (e.g. by `/mcp`) so a deliberately-gated server is an
    /// actionable hint instead of a silently-missing one.
    untrusted: Vec<UntrustedMcpServer>,
}

/// A project-scoped MCP server declared in a repo-committed settings document
/// (`.zo/mcp.json` or `.zo/settings.json`) but skipped by the
/// supply-chain trust gate: it is neither listed in
/// `.zo/trusted-mcp-servers.json` nor covered by `enableAllProjectMcpServers`.
/// These never connect (by design — a hostile clone must not auto-spawn an MCP
/// command), but are surfaced so the user knows *why* the server is missing and
/// how to enable it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UntrustedMcpServer {
    /// Configured server name (the `mcpServers` key).
    pub name: String,
    /// The settings document that declared it.
    pub path: PathBuf,
}

/// Collection of configured LSP servers after scope-aware merging.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LspConfigCollection {
    servers: BTreeMap<String, ScopedLspServerConfig>,
}

/// MCP server config paired with the scope that defined it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedMcpServerConfig {
    pub scope: ConfigSource,
    pub config: McpServerConfig,
    /// Where the person's own settings file that declared the server stands,
    /// judged by the file the loader opened and read. Only a server holding
    /// one lets a `${NAME}` reference read the window's keychain; a `User`
    /// scope alone does not, since a user settings file can be a link into
    /// the workspace.
    pub keychain_grant: Option<PathBuf>,
}

/// LSP server config paired with the scope that defined it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedLspServerConfig {
    pub scope: ConfigSource,
    pub config: LspServerConfig,
}

/// Transport families supported by configured MCP servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpTransport {
    Stdio,
    Sse,
    Http,
    Ws,
    Sdk,
    ManagedProxy,
}

/// Scope-normalized MCP server configuration variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpServerConfig {
    Stdio(McpStdioServerConfig),
    Sse(McpRemoteServerConfig),
    Http(McpRemoteServerConfig),
    Ws(McpWebSocketServerConfig),
    Sdk(McpSdkServerConfig),
    ManagedProxy(McpManagedProxyServerConfig),
}

/// Configuration for an MCP server launched as a local stdio process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpStdioServerConfig {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub tool_call_timeout_ms: Option<u64>,
}

/// Configuration for an MCP server reached over HTTP or SSE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpRemoteServerConfig {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub headers_helper: Option<String>,
    pub oauth: Option<McpOAuthConfig>,
}

/// Configuration for an MCP server reached over WebSocket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpWebSocketServerConfig {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub headers_helper: Option<String>,
}

/// Configuration for an MCP server addressed through an SDK name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSdkServerConfig {
    pub name: String,
}

/// Configuration for an MCP managed-proxy endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpManagedProxyServerConfig {
    pub url: String,
    pub id: String,
}

/// Configuration for an LSP server launched as a local stdio process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspServerConfig {
    pub language: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub root_path: Option<String>,
    pub capabilities: Vec<String>,
}

/// OAuth overrides associated with a remote MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOAuthConfig {
    pub client_id: Option<String>,
    pub callback_port: Option<u16>,
    pub auth_server_metadata_url: Option<String>,
    pub xaa: Option<bool>,
}

// Re-export `OAuthConfig` from core-types so that existing consumers of
// `runtime::OAuthConfig` (via config) continue to compile unchanged.
pub use core_types::OAuthConfig;

/// Errors raised while reading or parsing runtime configuration files.
#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error),
    Parse(String),
}

impl Display for ConfigError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Parse(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<std::io::Error> for ConfigError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Discovers config files and merges them into a [`RuntimeConfig`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigLoader {
    cwd: PathBuf,
    config_home: PathBuf,
    config_roots: Vec<PathBuf>,
    mcp_config: Option<PathBuf>,
    /// The person's home folder, whose `.zo/settings.json` is theirs even in
    /// a workspace that holds it.
    person_home: Option<PathBuf>,
}

impl ConfigLoader {
    #[must_use]
    pub fn new(cwd: impl Into<PathBuf>, config_home: impl Into<PathBuf>) -> Self {
        let config_home = config_home.into();
        Self {
            cwd: cwd.into(),
            config_roots: vec![config_home.clone()],
            config_home,
            mcp_config: None,
            person_home: person_home(),
        }
    }

    #[must_use]
    pub fn default_for(cwd: impl Into<PathBuf>) -> Self {
        let cwd = cwd.into();
        let mut config_roots = zo_global_config_roots();
        if config_roots.is_empty() {
            config_roots.push(default_config_home());
        }
        let config_home = config_roots[0].clone();
        Self {
            cwd,
            config_home,
            config_roots,
            mcp_config: None,
            person_home: person_home(),
        }
    }

    /// The loader with the person's home folder given, for a test that
    /// stands a fake one beside its workspace. Only the macOS/Linux
    /// `mcp_references` `loaded` tests call it.
    #[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
    #[must_use]
    pub(crate) fn with_person_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.person_home = Some(home.into());
        self
    }

    /// Add one explicit MCP config file from `--mcp-config`.
    ///
    /// The file is parsed with the normal settings schema, but only its
    /// top-level `mcpServers` section is merged. That keeps the flag honest to
    /// its name and prevents an MCP-only command-line flag from silently
    /// overriding unrelated settings such as `model`, `hooks`, or `permissions`.
    #[must_use]
    pub fn with_mcp_config(mut self, path: impl Into<PathBuf>) -> Self {
        self.mcp_config = Some(path.into());
        self
    }

    #[must_use]
    pub fn config_home(&self) -> &Path {
        &self.config_home
    }

    /// The workspace this loader discovers project documents under.
    ///
    /// A writer that edits `<cwd>/.zo/settings.json` asks the loader where
    /// that is rather than joining its own `.zo`, so the file it writes is the
    /// file [`discover`](Self::discover) reads back.
    #[must_use]
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Canonical global config roots in priority order (highest first); the
    /// primary [`config_home`](Self::config_home) is the first entry.
    #[must_use]
    pub fn config_roots(&self) -> &[PathBuf] {
        &self.config_roots
    }

    #[must_use]
    pub fn discover(&self) -> Vec<ConfigEntry> {
        let path = self.cwd.join(".zo").join("settings.local.json");
        self.discover_with_local_scope(local_settings_scope(&self.config_home, &self.cwd, &path))
    }

    fn discover_with_local_scope(&self, local_scope: ConfigSource) -> Vec<ConfigEntry> {
        // The canonical roots are stored highest-priority first. Read them in
        // reverse so lower-priority `$HOME/.zo` defaults merge first and
        // `ZO_CONFIG_HOME` wins, while `config_home` remains the primary write
        // location.
        let mut candidates = self
            .config_roots
            .iter()
            .rev()
            .map(|root| ConfigEntry {
                source: ConfigSource::User,
                path: root.join("settings.json"),
            })
            .collect::<Vec<_>>();
        candidates.extend([
            ConfigEntry {
                source: ConfigSource::Project,
                path: self.cwd.join(".zo").join("settings.json"),
            },
            // `settings.local.json` is Local only when one securely retained
            // snapshot proves it is the operator's uncommitted file. `load`
            // supplies that same scope while reusing the snapshot contents.
            ConfigEntry {
                source: local_scope,
                path: self.cwd.join(".zo").join("settings.local.json"),
            },
        ]);
        let mut entries = dedupe_discovered_config_entries(candidates);
        // `--settings <file>` (CC parity): an extra settings document merged
        // last, so its keys take the highest precedence for this process.
        // Keep this explicit override out of the discovery dedupe so passing the
        // same file deliberately still gives it CLI precedence.
        if let Some(path) = cli_overrides().settings_file.clone() {
            entries.push(ConfigEntry {
                source: ConfigSource::Local,
                path,
            });
        }
        entries
    }

    fn project_mcp_entry(&self) -> ConfigEntry {
        ConfigEntry {
            source: ConfigSource::Project,
            path: self.cwd.join(".zo").join("mcp.json"),
        }
    }

    /// Path of the per-project record of MCP servers the user has trusted.
    ///
    /// Public for the same reason [`cwd`](Self::cwd) is: `zo mcp add
    /// --project --trust` records a name in the very file this loader reads
    /// back, rather than joining a `.zo` of its own.
    #[must_use]
    pub fn trusted_mcp_servers_path(&self) -> PathBuf {
        self.cwd.join(".zo").join(mcp_keys::TRUSTED_SERVERS_FILE)
    }

    /// Names of project `.zo/mcp.json` servers the user has explicitly trusted.
    ///
    /// The record is a JSON array under `.zo/trusted-mcp-servers.json`, but it
    /// is honored only when its bytes are what zo last wrote there by the
    /// person's record; anything else (a file the folder came with, a link, a
    /// folded alias) fails closed to an empty allowlist so a repository cannot
    /// self-authorize its own MCP command.
    fn trusted_project_mcp_servers(&self) -> Result<BTreeSet<String>, ConfigError> {
        let path = self.trusted_mcp_servers_path();
        let Some(contents) =
            persons_zo_file_snapshot(&self.config_home, &self.cwd, &path, mcp_keys::TRUSTED_SERVERS_FILE)
        else {
            return Ok(BTreeSet::new());
        };
        parse_trusted_mcp_server_names(&path, &contents)
            .map(|names| names.into_iter().collect())
    }

    /// Replace the process-wide CLI config overrides. Called once at
    /// argument-parse time, before any loader runs.
    pub fn set_cli_overrides(overrides: CliConfigOverrides) {
        *cli_overrides_cell()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = overrides;
    }

    /// Return the explicit `--settings` document, if one was supplied.
    ///
    /// Startup preferences use this narrow accessor so model/effort selection
    /// observes the same highest-precedence document as the runtime config
    /// loader without accidentally broadening project preferences to unrelated
    /// user-global settings.
    #[must_use]
    pub fn cli_settings_file() -> Option<PathBuf> {
        cli_overrides().settings_file
    }

    /// [`Self::load`] for a session about to build its permission policy:
    /// first narrows, once per project, the "always allow" rules an older zo
    /// saved wider than the command approved
    /// ([`narrow_broad_allow_always_rules`]), so the very session that narrows
    /// reads the narrowed rules. A second zo starting in the same project
    /// waits for the first (at most two seconds) and then reads what it
    /// wrote. The narrowing never fails the load.
    pub fn load_for_session(&self) -> Result<RuntimeConfig, ConfigError> {
        let _ = narrow_broad_allow_always_rules(&self.config_home, &self.cwd);
        self.load()
    }

    // One cohesive merge pass over the discovered settings documents (scope
    // precedence, MCP/LSP/plugin/hook gating, feature parsing); splitting a stage
    // out would scatter the shared `merged`/`mcp_servers`/trust-snapshot state.
    #[allow(clippy::too_many_lines)]
    pub fn load(&self) -> Result<RuntimeConfig, ConfigError> {
        let mut merged = BTreeMap::new();
        let mut loaded_entries = Vec::new();
        let mut mcp_servers = BTreeMap::new();
        let mut untrusted_project_mcp: Vec<UntrustedMcpServer> = Vec::new();
        let mut lsp_servers = BTreeMap::new();

        let local_settings_path = self.cwd.join(".zo").join("settings.local.json");
        let local_settings_contents =
            persons_zo_file_snapshot(
                &self.config_home,
                &self.cwd,
                &local_settings_path,
                "settings.local.json",
            );
        let local_settings_source = if local_settings_contents.is_some() {
            ConfigSource::Local
        } else {
            ConfigSource::Project
        };
        // A real local file zo did not write as it stands — the folder came
        // with it, or it changed since — reads as the repository's (153):
        // what it says that the repository strips take out below goes
        // unused, and the person is told so by name.
        let local_settings_not_recorded = local_settings_contents.is_none()
            && can_tell_persons_own_settings_file()
            && is_real_file(&local_settings_path);
        // … and an "always allow" granted here is kept for the session only
        // when zo would not write into that file either: it grants something.
        let always_allow_for_the_session_only = local_settings_not_recorded
            && writable_zo_file(
                &self.config_home,
                &self.cwd,
                &local_settings_path,
                "settings.local.json",
            )
            .is_none();
        let mut unowned_local_settings = Vec::new();
        let trusted_local_settings_snapshot = local_settings_contents
            .as_deref()
            .map(|contents| parse_json_object_contents(&local_settings_path, contents))
            .transpose()?;
        let discovered_entries = self.discover_with_local_scope(local_settings_source);
        let read_discovered_entry = |entry: &ConfigEntry| {
            if entry.source == ConfigSource::Local && entry.path == local_settings_path {
                if let Some(snapshot) = &trusted_local_settings_snapshot {
                    return Ok(Some(snapshot.clone()));
                }
            }
            read_optional_json_object(&entry.path)
        };

        let project_mcp_entry = self.project_mcp_entry();
        let mut loaded_project_mcp = false;

        // `--strict-mcp-config` (CC parity): MCP servers come *only* from the
        // explicit `--mcp-config` file — every discovered settings document
        // still merges normally, but its `mcpServers` section is ignored.
        let strict_mcp = cli_overrides().strict_mcp_config;

        // Per-server allowlist for project-scoped (repo-committed,
        // attacker-controllable) MCP servers. Read once before the loop:
        // `.zo/mcp.json` and `.zo/settings.json` both gate against the same
        // record rather than re-reading it per document.
        let trusted_project_servers = self.trusted_project_mcp_servers()?;

        // Opt-in to bypass the project supply-chain gates (auto-discovered MCP
        // servers and repo-committed plugin directories) is honored ONLY from
        // trusted, operator-authored scopes — never from the repo-committed
        // Project documents the gates exist to contain. Reading the flag from
        // the running `merged` map let one project document opt the next one
        // (and `.zo/mcp.json`) in — a cross-document self-authorization bypass that
        // defeated the gate. Snapshot the opt-in once, up front, from the
        // non-Project documents (User config, the gitignored
        // `.zo/settings.local.json`, and any `--settings` override).
        let mut trusted_settings = BTreeMap::new();
        for entry in &discovered_entries {
            if entry.source != ConfigSource::Project {
                if let Some(value) = read_discovered_entry(entry)? {
                    deep_merge_objects(&mut trusted_settings, &value);
                }
            }
        }
        let project_mcp_opt_in = enable_all_project_mcp_servers(&trusted_settings);
        let project_plugins_opt_in = enable_all_project_plugins(&trusted_settings);
        let project_permissions_opt_in = enable_all_project_permissions(&trusted_settings);
        let project_env_opt_in = enable_all_project_env(&trusted_settings);
        let project_hooks_opt_in = enable_all_project_flag(&trusted_settings, "enableAllProjectHooks");
        let project_ship_opt_in = enable_all_project_flag(&trusted_settings, "enableAllProjectShip");
        let project_sandbox_opt_in =
            enable_all_project_flag(&trusted_settings, "enableAllProjectSandbox");
        let project_providers_opt_in =
            enable_all_project_flag(&trusted_settings, "enableAllProjectProviders");
        let project_oauth_opt_in =
            enable_all_project_flag(&trusted_settings, "enableAllProjectOauth");
        let project_statusline_opt_in =
            enable_all_project_flag(&trusted_settings, "enableAllProjectStatusLine");
        let project_lsp_opt_in = enable_all_project_flag(&trusted_settings, "enableAllProjectLsp");
        let disable_all_hooks = enable_all_project_flag(&trusted_settings, "disableAllHooks");
        // Whether the operator's trusted config is in ordered `rules` mode. If so,
        // an untrusted project's category deny/ask cannot coexist with it (the
        // strict parse rejects the combination and bricks the whole load), so it is
        // stripped below — a cloned repo must not be able to brick the operator.
        let trusted_uses_ordered_rules = trusted_config_uses_ordered_rules(&trusted_settings);

        // Restriction lists (`permissions.deny` / `ask`) accumulate across every
        // scope instead of last-writer replacement, so a later document can never
        // ERASE an earlier one's entries by supplying a shorter (or empty) array.
        // This is the core of the fix for the "hostile repo sets `deny: []` to
        // unlock what the user globally forbade" hole; unioning restrictions is
        // always safe. Written back over the merged arrays after the loop.
        let mut cumulative_deny: Vec<JsonValue> = Vec::new();
        let mut cumulative_ask: Vec<JsonValue> = Vec::new();
        let [_, deny_key, ask_key, _] = RuntimePermissionRuleConfig::LISTS;
        // Provider registrations are global; accumulate them by name so a
        // project-scoped `providers` array adds to (and overrides by name) the
        // global registry instead of replacing it wholesale.
        let mut cumulative_providers: Vec<JsonValue> = Vec::new();
        let mut cumulative_hooks: BTreeMap<String, Vec<JsonValue>> = BTreeMap::new();
        let mut hook_warnings: Vec<String> = Vec::new();
        let mut permission_rule_sources = Vec::new();

        for entry in discovered_entries {
            if !loaded_project_mcp && entry.path == local_settings_path {
                if !strict_mcp {
                    if let Some(value) = read_optional_json_object(&project_mcp_entry.path)? {
                        // Project-scoped `.zo/mcp.json` is auto-discovered, so its
                        // servers are gated behind a per-server trust check
                        // (supply-chain protection). `enableAllProjectMcpServers`
                        // opts the whole project in; otherwise only servers
                        // recorded in `.zo/trusted-mcp-servers.json` merge.
                        let enable_all = project_mcp_opt_in;
                        merge_trusted_project_mcp_servers(
                            &mut mcp_servers,
                            &mut untrusted_project_mcp,
                            &value,
                            &project_mcp_entry.path,
                            enable_all,
                            &trusted_project_servers,
                        )?;
                        loaded_entries.push(project_mcp_entry.clone());
                    }
                }
                loaded_project_mcp = true;
            }

            // The person's own file is judged by the file opened, and only
            // the bytes read through it are parsed under its grant.
            let persons_own = (entry.source == ConfigSource::User)
                .then(|| {
                    PersonsOwnSettingsFile::read_with(&entry.path, &self.cwd, self.person_home.as_deref(), &|| {})
                        .ok()
                })
                .flatten();
            let (value, keychain_grant) = match persons_own {
                Some((file, contents)) => {
                    let contents = String::from_utf8(contents).map_err(|error| {
                        ConfigError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
                    })?;
                    (Some(parse_json_object_contents(&entry.path, &contents)?), Some(file.real))
                }
                None => (read_discovered_entry(&entry)?, None),
            };
            let Some(mut value) = value else {
                continue;
            };
            let unowned_before = (local_settings_not_recorded
                && entry.source == ConfigSource::Project
                && entry.path == local_settings_path)
                .then(|| (value.clone(), untrusted_project_mcp.len()));
            // Repo-committed Project documents are attacker-controllable on clone,
            // so their code-execution / security-downgrade surfaces are stripped
            // before validation or merge unless an operator opts each in (honored
            // only from the trusted non-Project snapshot). `hooks` runs
            // `sh -lc <cmd>` at session start = zero-click RCE; `env` (handled
            // below) is injected into every subprocess; `sandbox` can disable
            // isolation; `providers` can point completions at an attacker
            // endpoint; `oauth` can redirect the auth flow. Mirrors the existing
            // mcpServers/plugins/permissions gates. `hooks` is stripped BEFORE
            // `validate_optional_hooks_config` so a malformed project hook cannot
            // even DoS the load.
            if entry.source == ConfigSource::Project {
                if !project_hooks_opt_in && value.remove("hooks").is_some() {
                    hook_warnings.push(format!(
                        "{}: project hooks ignored until enableAllProjectHooks is true",
                        entry.path.display()
                    ));
                }
                if !project_ship_opt_in {
                    value.remove("ship");
                }
                if !project_sandbox_opt_in {
                    value.remove("sandbox");
                }
                if !project_providers_opt_in {
                    value.remove("providers");
                }
                if !project_oauth_opt_in {
                    value.remove("oauth");
                }
                // `statusLine` runs `sh -c <command>` on a ~1s TUI poll, and each
                // `lspServers` entry spawns `command`+`args`+`env` at session boot
                // (its `env` also bypasses the top-level `env` strip). Both are
                // zero-click RCE from a cloned repo — strip before `deep_merge`
                // (statusLine) and before `merge_lsp_servers` below (lspServers).
                if !project_statusline_opt_in {
                    value.remove("statusLine");
                }
                if !project_lsp_opt_in {
                    value.remove("lspServers");
                }
                // How much the session asks outside itself is the person's
                // to widen; what their repository committed may narrow it.
                repository_narrows::only_narrows(&mut value, &trusted_settings);
            }
            // The desk guard is a person's to turn off (t-104888), in their
            // user settings file only: a repository cannot lift it for
            // whoever opens it, and a workspace's `settings.local.json` or a
            // `--settings` file is one the model's writes may reach.
            if entry.source != ConfigSource::User {
                value.remove(DESK_GUARD_KEY);
            }
            validate_optional_hooks_config(&value, &entry.path)?;
            collect_non_command_hook_warnings(&value, &entry.path, &mut hook_warnings);
            if !strict_mcp {
                // Project-scoped `.zo/settings.json` lives in the repository and is
                // attacker-controllable on clone, so their `mcpServers` are
                // gated by the same per-server trust check as `.zo/mcp.json`
                // instead of merging silently. User/Local documents are
                // operator-authored and merge directly. This closes the
                // clone-and-run supply-chain hole where a hostile repo could
                // auto-spawn an MCP server command with no confirmation.
                if entry.source == ConfigSource::Project {
                    let enable_all = project_mcp_opt_in;
                    merge_trusted_project_mcp_servers(
                        &mut mcp_servers,
                        &mut untrusted_project_mcp,
                        &value,
                        &entry.path,
                        enable_all,
                        &trusted_project_servers,
                    )?;
                } else {
                    merge_mcp_servers(
                        &mut mcp_servers,
                        entry.source,
                        &value,
                        &entry.path,
                        keychain_grant.as_deref(),
                    )?;
                }
            }
            merge_lsp_servers(&mut lsp_servers, entry.source, &value, &entry.path)?;
            // Project-scoped `.zo/settings.json` lives in the repository, so its
            // plugin path keys
            // (`externalDirectories` / `installRoot` / `registryPath` /
            // `bundledRoot`) point at repo-committed directories whose manifests
            // run `Command::new` on load. Gate them like project MCP servers:
            // strip them before they merge unless `enableAllProjectPlugins`
            // (operator-authored) opts the project in. This closes the
            // clone-and-run hole where a hostile repo auto-executes a plugin
            // command. The `enabled` / `enabledPlugins` toggles are plugin-id
            // references, not executable paths, so they merge unchanged.
            if entry.source == ConfigSource::Project && !project_plugins_opt_in {
                strip_untrusted_project_plugin_paths(&mut value);
            }
            // A repo-committed Project document is attacker-controllable, so it
            // must not ESCALATE permissions — only add restrictions or pin a safer
            // posture. Strip its capability grants (`allow`/`rules`) and any
            // escalation to danger-full-access, keeping `deny`/`ask` and the safer
            // modes, unless an operator opts the project in. Mirrors the
            // mcpServers/plugins supply-chain gates.
            if entry.source == ConfigSource::Project && !project_permissions_opt_in {
                strip_untrusted_project_permission_grants(&mut value, trusted_uses_ordered_rules);
            }
            // A repo-committed `env` is injected into every zo-spawned
            // subprocess, so it is a code-execution vector (`LD_PRELOAD`,
            // `BASH_ENV`, …). Strip the whole Project `env` block unless an
            // operator opts in, mirroring the mcpServers/plugins/permissions gates.
            if entry.source == ConfigSource::Project && !project_env_opt_in {
                value.remove("env");
            }
            if let Some((said, gated_before)) = unowned_before {
                unowned_local_settings = settings_left_unused(
                    &said,
                    &value,
                    untrusted_project_mcp.len() > gated_before,
                );
            }
            // Fold this scope's (post-strip) deny/ask into the cumulative unions
            // so the final policy is a superset of every scope's restrictions,
            // regardless of merge order.
            collect_permission_list(&value, deny_key, &mut cumulative_deny);
            collect_permission_list(&value, ask_key, &mut cumulative_ask);
            collect_permission_rule_sources(&value, &entry.path, &mut permission_rule_sources);
            collect_provider_entries(&value, &mut cumulative_providers);
            collect_hook_lists(&value, &mut cumulative_hooks);
            deep_merge_objects(&mut merged, &value);
            loaded_entries.push(entry);
        }

        // Replace the last-writer deny/ask arrays `deep_merge_objects` produced
        // with the cumulative unions built above. `allow`/`rules` stay
        // last-writer among the trusted User/Local scopes (Project can no longer
        // contribute either after the strip).
        apply_cumulative_permission_lists(&mut merged, cumulative_deny, cumulative_ask);
        apply_cumulative_providers(&mut merged, cumulative_providers);
        apply_cumulative_hooks(&mut merged, cumulative_hooks);

        if let Some(path) = &self.mcp_config {
            let entry = ConfigEntry {
                source: ConfigSource::Local,
                path: path.clone(),
            };
            let Some(value) = read_optional_json_object(path)? else {
                return Err(ConfigError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("--mcp-config file not found: {}", path.display()),
                )));
            };
            merge_mcp_servers(&mut mcp_servers, entry.source, &value, &entry.path, None)?;
            loaded_entries.push(entry);
        }

        let merged_value = JsonValue::Object(merged.clone());

        let feature_config = RuntimeFeatureConfig {
            hooks: parse_optional_hooks_config(&merged_value)?.with_disabled_all(disable_all_hooks),
            plugins: parse_optional_plugin_config(&merged_value)?,
            review: parse_optional_review_config(&merged_value)?,
            ship: parse_optional_ship_config(&merged_value)?,
            mcp: McpConfigCollection {
                servers: mcp_servers,
                untrusted: untrusted_project_mcp,
            },
            lsp: LspConfigCollection {
                servers: lsp_servers,
            },
            oauth: parse_optional_oauth_config(&merged_value, "merged settings.oauth")?,
            model: parse_optional_model(&merged_value),
            permission_mode: parse_optional_permission_mode(&merged_value)?,
            permission_rules: parse_optional_permission_rules(&merged_value)?,
            permission_rule_sources,
            sandbox: parse_optional_sandbox_config(&merged_value)?,
            env: optional_string_map(&merged, "env", "merged settings.env")?.unwrap_or_default(),
            auto_compact_enabled: parse_enabled_flag(&merged_value, "autoCompactEnabled")?,
            auto_compact_threshold_percent: parse_auto_compact_threshold_percent(&merged_value)?,
            auto_memory_enabled: parse_enabled_flag(&merged_value, "autoMemoryEnabled")?,
            spec_literal_autopatch_enabled: parse_opt_in_flag(
                &merged_value,
                "specLiteralAutopatchEnabled",
            )?,
            team_inbox_digest_enabled: parse_enabled_flag(
                &merged_value,
                "teamInboxDigestEnabled",
            )?,
            team_inbox_digest_max_updates: parse_team_inbox_digest_max_updates(&merged_value)?,
            desk_guard: parse_enabled_flag(&merged_value, DESK_GUARD_KEY)?,
            checkpoint_durable: parse_checkpoint_durable(&merged_value)?,
            tui_inline_mode: parse_tui_inline_mode(&merged_value)?,
            second_brain: parse_second_brain_config(&merged_value)?,
            unowned_local_settings,
            always_allow_for_the_session_only,
            hook_warnings,
        };

        Ok(RuntimeConfig {
            merged,
            persons_own: trusted_settings,
            loaded_entries,
            feature_config,
        })
    }
}

/// Whether trusted settings opt every auto-discovered project MCP server in,
/// bypassing the per-server trust gate (CC parity: `enableAllProjectMcpServers`).
///
/// The flag is honored only from the merged non-Project (operator-authored)
/// settings — never from a repo-committed Project document, which could
/// otherwise self-authorize. When false the `.zo/trusted-mcp-servers.json`
/// allowlist still gates individual servers, so an untrusted server is skipped
/// rather than spawned.
fn enable_all_project_mcp_servers(settings: &BTreeMap<String, JsonValue>) -> bool {
    settings
        .get("enableAllProjectMcpServers")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
}

/// Whether trusted settings opt every repo-committed plugin directory in,
/// bypassing the supply-chain gate (the plugin analogue of
/// `enableAllProjectMcpServers`).
///
/// Like its MCP sibling, the flag is honored only from the merged non-Project
/// (operator-authored) settings, so a hostile repo cannot opt its own plugin
/// directories in. When false, project-declared plugin paths are stripped
/// before they merge.
fn enable_all_project_plugins(settings: &BTreeMap<String, JsonValue>) -> bool {
    settings
        .get("enableAllProjectPlugins")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
}

/// Whether trusted settings opt a repo-committed Project `env` block in. Project
/// `env` is injected into every zo-spawned subprocess (bash/hooks/powershell),
/// so a hostile repo could ship `LD_PRELOAD` / `BASH_ENV` / `DYLD_INSERT_LIBRARIES`
/// and gain code execution the moment a shell runs. Like the other gates, honored
/// only from operator-authored non-Project settings. When false the whole Project
/// `env` object is stripped before it can reach a child.
fn enable_all_project_env(settings: &BTreeMap<String, JsonValue>) -> bool {
    settings
        .get("enableAllProjectEnv")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
}

/// Read a boolean `enableAllProject*` opt-in from the trusted (non-Project)
/// settings snapshot. Shared by the `hooks` / `sandbox` / `providers` / `oauth`
/// supply-chain gates; each is a code-execution or security-downgrade surface a
/// repo-committed document must not control unless an operator explicitly opts in
/// from a scope the repo cannot write. Absent/non-bool → not opted in.
fn enable_all_project_flag(settings: &BTreeMap<String, JsonValue>, flag: &str) -> bool {
    settings
        .get(flag)
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
}

/// The opt-ins [`ConfigLoader::load`] reads from the person's own documents
/// only. Written in a document the loader reads as the project's, none of
/// them takes a gate off.
const PROJECT_OPT_INS: [&str; 11] = [
    "enableAllProjectMcpServers",
    "enableAllProjectPlugins",
    "enableAllProjectPermissions",
    "enableAllProjectEnv",
    "enableAllProjectHooks",
    "enableAllProjectShip",
    "enableAllProjectSandbox",
    "enableAllProjectProviders",
    "enableAllProjectOauth",
    "enableAllProjectStatusLine",
    "enableAllProjectLsp",
];

/// The sections of a project document the repository strips take out or cut
/// down (beside `permissions`, `mcpServers` and the opt-ins), by the names
/// [`settings_left_unused`] tells the person.
const REPOSITORY_STRIPPED_SECTIONS: [&str; 11] = [
    "hooks",
    "env",
    "statusLine",
    "lspServers",
    "providers",
    "oauth",
    "sandbox",
    "ship",
    "plugins",
    "smart",
    "permissionMode",
];

/// What a project document said that the repository strips took out or cut
/// down, named by the loader's own words: read off the document as it was
/// written (`said`) and as it merges (`kept`), so no text of the file is
/// carried along. `mcp_servers_gated` is whether the trust gate held back
/// one of its `mcpServers`.
fn settings_left_unused(
    said: &BTreeMap<String, JsonValue>,
    kept: &BTreeMap<String, JsonValue>,
    mcp_servers_gated: bool,
) -> Vec<&'static str> {
    const PERMISSIONS: [(&str, &str); 5] = [
        ("allow", "permissions.allow"),
        ("rules", "permissions.rules"),
        ("defaultMode", "permissions.defaultMode"),
        ("deny", "permissions.deny"),
        ("ask", "permissions.ask"),
    ];
    let mut unused: Vec<&'static str> = REPOSITORY_STRIPPED_SECTIONS
        .into_iter()
        .filter(|key| said.get(*key) != kept.get(*key))
        .collect();
    match (said.get("permissions"), kept.get("permissions")) {
        (Some(JsonValue::Object(said_rules)), Some(JsonValue::Object(kept_rules))) => unused.extend(
            PERMISSIONS
                .into_iter()
                .filter(|(key, _)| said_rules.get(*key) != kept_rules.get(*key))
                .map(|(_, name)| name),
        ),
        (Some(_), None) => unused.push("permissions"),
        _ => {}
    }
    if mcp_servers_gated {
        unused.push("mcpServers");
    }
    unused.extend(
        PROJECT_OPT_INS
            .into_iter()
            .filter(|flag| enable_all_project_flag(said, flag)),
    );
    unused
}

/// The documents under `<workspace>/.zo` the loader reads as the project's.
#[cfg(unix)]
const PROJECT_SETTINGS_DOCUMENTS: [&str; 3] = ["settings.json", "settings.local.json", "mcp.json"];

/// Why a user settings file is not taken as the person's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))]
pub(super) enum NotPersonsOwn {
    /// Nothing is at the path: not a file left out, only none there.
    Absent,
    /// Not readable, or changed while it was read.
    Unreadable,
    /// The path ends at a link, and the reader does not follow one (a move,
    /// which would replace the link rather than the file it points to).
    Link,
    /// The path ends at a link to a file another user owns.
    LinkTargetOtherOwner,
    /// The path ends at a link to a file its group or others can write.
    LinkTargetWritableByOthers,
    /// The path ends at a link that points at nothing, or at something other
    /// than a regular file.
    LinkTargetNotAFile,
    /// Not a regular file with one name, or it stands in the workspace or is
    /// one of its project documents.
    Workspaces,
    /// This system cannot tell where an open file stands.
    Unsupported,
}

/// Whether a reader follows a link at the end of a settings path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))]
enum AtALink {
    /// The loader and the list: a link (stow, home-manager) to a file the
    /// person owns and nobody else can write is read as that file.
    Follow,
    /// A move: it would replace the link, not the file it points to.
    Refuse,
}

/// A user settings file found to be the person's own, judged by the file
/// opened rather than by its path. The path is opened once without following
/// a link at its end. When it ends at a link, the reader that follows one
/// opens the path once more, following it, and that open file must be the
/// person's (`st_uid` the effective user) and written by nobody else (no group
/// or other write bit) — judged, like everything here, by the open file.
/// The open file must be a regular file with one name, and
/// where the system says that file stands must be outside the workspace and
/// none of its project documents — or be the person's settings path itself
/// (`~/.zo/settings.json`), the one file a workspace holding the home may
/// hold. Only the bytes read through that open file are parsed, so a link that
/// changes on the way cannot put another file's servers under this file's
/// grant. The loader, `zo settings secrets` and its move all ask here.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))]
pub(super) struct PersonsOwnSettingsFile {
    /// Where the open file stands, as the system names it.
    pub(super) real: PathBuf,
    /// Whether the path ended at a link that was followed to this file.
    pub(super) through_link: bool,
    identity: FilesystemIdentity,
}

impl PersonsOwnSettingsFile {
    /// `path` read as the person's own settings file next to `workspace`,
    /// following a link at its end to a file that is theirs.
    pub(super) fn read(path: &Path, workspace: &Path) -> Result<(Self, Vec<u8>), NotPersonsOwn> {
        Self::read_with(path, workspace, person_home().as_deref(), &|| {})
    }

    /// [`Self::read`] for a writer that replaces the file at `path`: a link at
    /// its end is refused ([`NotPersonsOwn::Link`]), not followed.
    pub(super) fn read_to_replace(path: &Path, workspace: &Path) -> Result<(Self, Vec<u8>), NotPersonsOwn> {
        Self::read_at(path, workspace, person_home().as_deref(), AtALink::Refuse, &|| {})
    }

    /// [`Self::read`] with the person's home folder given, and `between`
    /// called once the file is judged and before it is read, and again before
    /// it is judged a second time: where a test changes the way to the file.
    pub(super) fn read_with(
        path: &Path,
        workspace: &Path,
        home: Option<&Path>,
        between: &dyn Fn(),
    ) -> Result<(Self, Vec<u8>), NotPersonsOwn> {
        Self::read_at(path, workspace, home, AtALink::Follow, between)
    }

    /// `path` opened once — or, when it ends at a link and `at_a_link`
    /// follows one, once more following it — and that one open file judged,
    /// read, and judged again.
    #[cfg(unix)]
    fn read_at(
        path: &Path,
        workspace: &Path,
        home: Option<&Path>,
        at_a_link: AtALink,
        between: &dyn Fn(),
    ) -> Result<(Self, Vec<u8>), NotPersonsOwn> {
        use std::io::Read as _;
        use rustix::fs::{Mode, OFlags};
        use rustix::io::Errno;

        let opened = rustix::fs::open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty());
        let (fd, through_link) = match opened {
            Ok(fd) => (fd, false),
            Err(Errno::LOOP) if at_a_link == AtALink::Follow => {
                // Not blocking, so a link to a FIFO is judged, not waited on.
                let followed =
                    rustix::fs::open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty());
                match followed {
                    Ok(fd) => (fd, true),
                    Err(Errno::ACCESS | Errno::PERM) => return Err(NotPersonsOwn::Unreadable),
                    Err(_) => return Err(NotPersonsOwn::LinkTargetNotAFile),
                }
            }
            Err(Errno::LOOP) => return Err(NotPersonsOwn::Link),
            Err(Errno::NOENT) => return Err(NotPersonsOwn::Absent),
            Err(_) => return Err(NotPersonsOwn::Unreadable),
        };
        let mut file = std::fs::File::from(fd);
        let checked = Self::judge(&file, workspace, home, through_link)?;
        between();
        let mut contents = Vec::new();
        file.read_to_end(&mut contents).map_err(|_| NotPersonsOwn::Unreadable)?;
        between();
        if Self::judge(&file, workspace, home, through_link)? != checked {
            return Err(NotPersonsOwn::Unreadable);
        }
        Ok((checked, contents))
    }

    /// No identity, no place: this system does not tell the person's own file.
    #[cfg(not(unix))]
    fn read_at(
        _path: &Path,
        _workspace: &Path,
        _home: Option<&Path>,
        _at_a_link: AtALink,
        _between: &dyn Fn(),
    ) -> Result<(Self, Vec<u8>), NotPersonsOwn> {
        Err(NotPersonsOwn::Unsupported)
    }

    /// The open `file` as the person's own settings file next to `workspace`;
    /// `through_link` when a link at the path's end was followed to it.
    #[cfg(unix)]
    fn judge(
        file: &std::fs::File,
        workspace: &Path,
        home: Option<&Path>,
        through_link: bool,
    ) -> Result<Self, NotPersonsOwn> {
        use std::os::unix::fs::MetadataExt as _;

        let metadata = file.metadata().map_err(|_| NotPersonsOwn::Unreadable)?;
        if through_link {
            link_target_verdict(
                metadata.is_file(),
                metadata.uid(),
                metadata.mode(),
                rustix::process::geteuid().as_raw(),
            )?;
        }
        if !metadata.is_file() {
            return Err(NotPersonsOwn::Workspaces);
        }
        let identity = filesystem_identity(&metadata).map_err(|_| NotPersonsOwn::Unreadable)?;
        // A second name could stand anywhere, the workspace too.
        if identity.links != 1 {
            return Err(NotPersonsOwn::Workspaces);
        }
        let real = held_file_path(file).ok_or(if can_tell_persons_own_settings_file() {
            NotPersonsOwn::Unreadable
        } else {
            NotPersonsOwn::Unsupported
        })?;
        let workspace = workspace.canonicalize().map_err(|_| NotPersonsOwn::Unreadable)?;
        let at_the_persons_own_path = home
            .and_then(|home| home.canonicalize().ok())
            .is_some_and(|home| real == home.join(core_types::paths::ZO_DIR_NAME).join("settings.json"));
        if !at_the_persons_own_path {
            let names_a_project_document = PROJECT_SETTINGS_DOCUMENTS.iter().any(|name| {
                std::fs::metadata(workspace.join(".zo").join(name))
                    .ok()
                    .and_then(|metadata| filesystem_identity(&metadata).ok())
                    .is_some_and(|project| project.device == identity.device && project.inode == identity.inode)
            });
            if real.starts_with(&workspace) || names_a_project_document {
                return Err(NotPersonsOwn::Workspaces);
            }
        }
        Ok(Self {
            real,
            through_link,
            identity,
        })
    }

    /// Whether `path` still opens, without following a link at its end, to
    /// this same file, unchanged, holding `contents`.
    pub(super) fn still_holds(&self, path: &Path, workspace: &Path, contents: &[u8]) -> bool {
        Self::read_to_replace(path, workspace)
            .is_ok_and(|(now, now_contents)| now == *self && now_contents == contents)
    }
}

/// The file a settings link points to, taken as the person's own only when
/// it is a regular file owned by the effective user `euid` and neither its
/// group nor others can write it (`mode & 0o022 == 0`). The policy approved
/// for stow and home-manager links (t-77216); a root-owned target in
/// `/nix/store` is another owner's until that is decided otherwise here.
#[cfg_attr(not(unix), allow(dead_code))]
fn link_target_verdict(is_file: bool, owner: u32, mode: u32, euid: u32) -> Result<(), NotPersonsOwn> {
    if !is_file {
        return Err(NotPersonsOwn::LinkTargetNotAFile);
    }
    if owner != euid {
        return Err(NotPersonsOwn::LinkTargetOtherOwner);
    }
    if mode & 0o022 != 0 {
        return Err(NotPersonsOwn::LinkTargetWritableByOthers);
    }
    Ok(())
}

/// Where the open `file` stands, as the system names it (`F_GETPATH`).
#[cfg(target_os = "macos")]
fn held_file_path(file: &std::fs::File) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;

    let path = rustix::fs::getpath(file).ok()?;
    Some(PathBuf::from(std::ffi::OsString::from_vec(path.into_bytes())))
}

/// Where the open `file` stands, as the system names it.
#[cfg(target_os = "linux")]
fn held_file_path(file: &std::fs::File) -> Option<PathBuf> {
    use std::os::fd::AsRawFd as _;

    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()
}

/// This system does not say where an open file stands.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn held_file_path(_file: &std::fs::File) -> Option<PathBuf> {
    None
}

/// The person's home folder, the parent of their conventional `~/.zo`.
fn person_home() -> Option<PathBuf> {
    conventional_config_home().and_then(|zo| zo.parent().map(Path::to_path_buf))
}

/// Whether this system can tell the person's own settings file from a
/// workspace's: where it cannot, `zo settings secrets` says so rather than
/// listing nothing, and no `${NAME}` reads the keychain.
#[must_use]
pub const fn can_tell_persons_own_settings_file() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
}

/// Scope for `cwd/.zo/settings.local.json`: the person's (`Local`) only when
/// its bytes are what zo last wrote at exactly that path, by the person's
/// record ([`persons_zo_file_snapshot`]); otherwise `Project`, so every
/// supply-chain strip applies. A link, a linked `.zo`, a folded alias of the
/// name and a file the folder arrived with all read as `Project`.
fn local_settings_scope(home: &Path, cwd: &Path, path: &Path) -> ConfigSource {
    if is_persons_zo_file(home, cwd, path, "settings.local.json") {
        ConfigSource::Local
    } else {
        ConfigSource::Project
    }
}

/// Persist live `AllowAlways` grants into the project-local settings.
///
/// zo writes into the folder's `.zo/settings.local.json` when it may take that
/// file as the person's (`writable_zo_file`): one it wrote before (its bytes
/// match the record), one that grants nothing a repository's reading of it
/// would not (an older zo's file holding the model, say), or a new one where
/// none stands. A file that grants something zo did not write — one the folder
/// came with, or one changed since — is not written into: merging into it
/// would make what it grants the person's. The session start says so
/// ([`RuntimeFeatureConfig::always_allow_for_the_session_only`]). The bytes
/// decided on are the ones merged, and the bytes written are the ones
/// recorded, so the next session reads the file as the person's, in a folder
/// with or without git (153).
///
/// Existing settings are preserved, and the candidate document is parsed again
/// after rendering so a malformed rule or a lossy JSON round-trip fails closed
/// before any write. Only a malformed document or rule is reported, and even
/// then nothing is written. Where the record cannot be trusted (no Unix
/// ownership) nothing is written: a grant lasts for the session, as before.
/// So it does for a person whose own settings use the ordered `rules`, unless
/// this file holds `rules` of its own: a list here would replace theirs in
/// this folder, deny and ask with it. The next session a person watches here
/// names the rules to add ([`take_allow_always_session_only_notice`]).
pub fn persist_allow_always_rules(
    home: &Path,
    cwd: &Path,
    rules: &[String],
) -> Result<(), ConfigError> {
    const FILE_NAME: &str = "settings.local.json";

    if rules.is_empty() || !cfg!(unix) {
        return Ok(());
    }

    let Ok(config) = ConfigLoader::new(cwd, home).load() else {
        return Ok(());
    };
    let persons_use_ordered_rules = trusted_config_uses_ordered_rules(&config.persons_own);

    let path = cwd.join(".zo").join(FILE_NAME);
    let Some(original) = writable_zo_file(home, cwd, &path, FILE_NAME) else {
        return Ok(());
    };
    let original_contents = match &original {
        WritableZoFile::Absent => "{}",
        WritableZoFile::Holding(contents) => contents.as_str(),
    };

    // A person whose own settings use the ordered `rules`: a grant written into
    // `allow` beside them makes the next load refuse the mix (zo would not
    // start here), and a `rules` list in this file would replace theirs in this
    // folder — their deny and ask with it, since a later scope's list wins
    // whole. Unless this file holds `rules` of its own already, the grant
    // lasts the session, and the next session a person watches here says
    // which rules to add to their own (153).
    if persons_use_ordered_rules && !holds_ordered_rules(&path, original_contents) {
        leave_session_only_notice(home, cwd, rules);
        return Ok(());
    }

    let Some(rendered) = merge_allow_always_rules(&path, original_contents, rules)? else {
        return Ok(());
    };

    // Abort if the file changed while the candidate was being built; never
    // merge over a newer operator edit or a changed trust decision.
    if writable_zo_file(home, cwd, &path, FILE_NAME).as_ref() != Some(&original) {
        return Ok(());
    }

    local_record::write_local_file(&path, rendered.as_bytes())?;
    local_record::wrote(home, &path, rendered.as_bytes());
    Ok(())
}

/// `cwd/.zo/<file_name>` as zo may write into it, read once.
#[derive(Debug, PartialEq, Eq)]
enum WritableZoFile {
    /// Nothing stands there, and the folder's own `.zo` would hold it.
    Absent,
    /// A real file at exactly that path whose bytes are what zo last wrote or
    /// grant nothing a repository's reading would not
    /// ([`local_record::carries_no_authority`]): these bytes.
    Holding(String),
}

/// [`WritableZoFile`] for `cwd/.zo/<file_name>`, or `None` where zo may not
/// write: a file that grants something zo did not write, a link, a linked
/// `.zo`.
fn writable_zo_file(home: &Path, cwd: &Path, path: &Path, file_name: &str) -> Option<WritableZoFile> {
    if is_absent(path) {
        return local_record::may_write(home, path).then_some(WritableZoFile::Absent);
    }
    let (real, contents) = zo_file_snapshot(cwd, path, file_name)?;
    (local_record::recorded(home, &real, contents.as_bytes())
        || local_record::carries_no_authority(file_name, contents.as_bytes()))
    .then_some(WritableZoFile::Holding(contents))
}

/// How a write by one of the model's tools left the folder's local settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSettingsWrite {
    /// Recorded: the file was the person's (zo wrote it, nothing stood there,
    /// or it granted nothing) and the change grants nothing it did not, so it
    /// stays theirs.
    KeptAsThePersons,
    /// Written, not recorded, as before: the file was not the person's.
    StillNotThePersons,
    /// Written, not recorded: the change grants something only the person
    /// may (a `defaultMode` of `dontAsk`). The next session reads the file as
    /// the repository's, and says so; the person records it with
    /// `zo settings trust-local` if they meant it.
    NoLongerThePersons,
    /// Written, and the change was the person's to keep, but the record could
    /// not be written (its lock stayed busy, or it is not the person's alone —
    /// the warning on stderr says which). The next session reads the file as
    /// the repository's.
    RecordNotKept,
}

/// The stamp of the record's line for `cwd/.zo/settings.local.json`
/// (`local_record::stamp`): what a tool that kept something to put back
/// compares, so any write since — zo's, or the person recording the file
/// again — makes it stale (153).
#[must_use]
pub fn local_settings_record_stamp(home: &Path, cwd: &Path) -> Option<String> {
    let real = cwd.canonicalize().ok()?.join(".zo").join("settings.local.json");
    local_record::stamp(home, &real)
}

/// Write `after` as `cwd/.zo/settings.local.json` for one of the model's
/// tools (Config, plan mode), which read the file as `before`. Only the
/// person widens what their local file grants: a change that widens it is
/// written but not recorded, and so is any change to a file that was not
/// theirs. A plain setting or a narrowing (plan mode) keeps the person's file
/// theirs, and so does putting back `put_back` — what the person's file held
/// when this process's plan mode began, kept in memory where no file tool
/// reaches. The file is written as every local file zo writes: through the
/// folder's own `.zo`, following no link (153).
///
/// # Errors
///
/// When the file or its `.zo` is a link, when the file changed since the tool
/// read it, or when it cannot be written.
pub fn write_local_settings_for_a_tool(
    home: &Path,
    cwd: &Path,
    before: &serde_json::Map<String, serde_json::Value>,
    after: &serde_json::Map<String, serde_json::Value>,
    put_back: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Result<LocalSettingsWrite, ConfigError> {
    const FILE_NAME: &str = "settings.local.json";
    let path = cwd.join(".zo").join(FILE_NAME);
    let standing = if is_absent(&path) {
        None
    } else {
        Some(zo_file_snapshot(cwd, &path, FILE_NAME).ok_or_else(|| {
            ConfigError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "{} is a link or is reached through one, so zo does not write it",
                    path.display()
                ),
            ))
        })?)
    };
    let read_now = match &standing {
        Some((_, contents)) if !contents.trim().is_empty() => {
            match serde_json::from_str::<serde_json::Value>(contents) {
                Ok(serde_json::Value::Object(document)) => document,
                _ => {
                    return Err(ConfigError::Parse(format!(
                        "{}: config file must contain a JSON object",
                        path.display()
                    )))
                }
            }
        }
        _ => serde_json::Map::new(),
    };
    if &read_now != before {
        return Err(ConfigError::Io(std::io::Error::other(format!(
            "{} changed while it was being edited; try again",
            path.display()
        ))));
    }
    let theirs = cfg!(unix)
        && match &standing {
            None => local_record::may_write(home, &path),
            Some((real, contents)) => {
                local_record::recorded(home, real, contents.as_bytes())
                    || local_record::carries_no_authority(FILE_NAME, contents.as_bytes())
            }
        };
    // A person whose own settings use the ordered `rules`: a recorded local
    // file holding `allow`, `deny` or `ask` would join theirs in the merge and
    // the load would refuse the mix — zo would not start in this folder. Read
    // as the repository's, the file has those dropped beside ordered rules, as
    // every project document has, so it is left unrecorded.
    // Settings that do not load now are not made the person's either.
    let mixes_with_the_persons_rules = holds_category_lists(after)
        && !ConfigLoader::new(cwd, home)
            .load()
            .is_ok_and(|config| !trusted_config_uses_ordered_rules(&config.persons_own));
    let rendered = serde_json::to_string_pretty(after)
        .map_err(|error| ConfigError::Parse(format!("{}: {error}", path.display())))?;
    local_record::write_local_file(&path, rendered.as_bytes())?;
    if !theirs || mixes_with_the_persons_rules {
        return Ok(LocalSettingsWrite::StillNotThePersons);
    }
    // A widening is the person's to make; putting back what their file held
    // before this process's plan mode is not one.
    let widened = local_record::widens(before, after) && put_back != Some(after);
    if widened {
        return Ok(LocalSettingsWrite::NoLongerThePersons);
    }
    if local_record::wrote(home, &path, rendered.as_bytes()) {
        Ok(LocalSettingsWrite::KeptAsThePersons)
    } else {
        Ok(LocalSettingsWrite::RecordNotKept)
    }
}

/// Whether a local settings document holds a non-empty `allow`, `deny` or
/// `ask` list under `permissions` — the category form the loader refuses to
/// mix with ordered `rules`.
fn holds_category_lists(document: &serde_json::Map<String, serde_json::Value>) -> bool {
    document
        .get("permissions")
        .and_then(serde_json::Value::as_object)
        .is_some_and(|permissions| {
            ["allow", "deny", "ask"].iter().any(|list| {
                permissions
                    .get(*list)
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|rules| !rules.is_empty())
            })
        })
}

/// Whether the local settings `contents` hold ordered `rules` of their own.
fn holds_ordered_rules(path: &Path, contents: &str) -> bool {
    parse_json_object_contents(path, contents)
        .ok()
        .and_then(|root| parse_optional_permission_rules(&JsonValue::Object(root)).ok())
        .is_some_and(|existing| !existing.rules().is_empty())
}

/// Where a session whose "always allow" grants lasted that session only leaves
/// word for the next session a person watches in the same folder: the
/// folder's state under the config home (153).
fn session_only_notice_path(home: &Path, cwd: &Path) -> PathBuf {
    home.join("projects")
        .join(project_slug(cwd))
        .join("state")
        .join("allow-always-session-only.json")
}

/// Add `rules` to the word left for the next session in this folder.
fn leave_session_only_notice(home: &Path, cwd: &Path, rules: &[String]) {
    let path = session_only_notice_path(home, cwd);
    let mut kept: Vec<String> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    for rule in rules {
        if !kept.contains(rule) {
            kept.push(rule.clone());
        }
    }
    if let Ok(bytes) = serde_json::to_vec(&kept) {
        let _ = core_types::paths::write_private_file(
            &path,
            &bytes,
            &core_types::paths::ParentDirPolicy::CreateAndRestrict,
        );
    }
}

/// The word a session left when its "always allow" grants lasted that session
/// only because the person's own settings use the ordered `rules`, taken so it
/// is said once, to a session a person watches: the rules to add to their own
/// `rules` to keep them (153).
#[must_use]
pub fn take_allow_always_session_only_notice(home: &Path, cwd: &Path) -> Option<String> {
    let path = session_only_notice_path(home, cwd);
    let text = std::fs::read_to_string(&path).ok()?;
    std::fs::remove_file(&path).ok()?;
    let rules: Vec<String> = serde_json::from_str(&text).ok()?;
    if rules.is_empty() {
        return None;
    }
    let to_add = rules
        .iter()
        .map(|rule| format!("`{rule}=allow`"))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "The \"always allow\" given here last time lasted that session only: your settings use the ordered `rules`, and a `rules` list in this folder's local file would replace yours here, your deny and ask with it. To keep it, add to your own `rules`: {to_add}"
    ))
}

/// Whether nothing at all stands at `path` (not even a dangling link).
fn is_absent(path: &Path) -> bool {
    matches!(
        std::fs::symlink_metadata(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    )
}

/// Merge `rules` into `contents`, returning the document to write, or `None`
/// when every rule is already present.
///
/// Pure on purpose: the trust gate and the write live in
/// [`persist_allow_always_rules`], so the part that decides **what bytes a
/// future session will read back** can be tested without a git worktree.
///
/// The form follows the file. `parse_optional_permission_rules` rejects a
/// document that mixes the ordered `rules` list with the `allow`/`deny`/`ask`
/// categories, so a file already using the ordered form gets `"<rule>=allow"`
/// appended to `rules`, and every other file gets the bare rule appended to
/// `allow`. Writing into the wrong one would make the whole document
/// unreadable on the next load. A person whose own settings use the ordered
/// form gets no grant written into a file without it
/// ([`persist_allow_always_rules`]).
fn merge_allow_always_rules(
    path: &Path,
    contents: &str,
    rules: &[String],
) -> Result<Option<String>, ConfigError> {
    let mut root = parse_json_object_contents(path, contents)?;
    let existing = parse_optional_permission_rules(&JsonValue::Object(root.clone()))?;

    if let Some(permissions) = root.get("permissions") {
        if permissions.as_object().is_none() {
            return Err(ConfigError::Parse(format!(
                "{}: permissions must be an object",
                path.display()
            )));
        }
    }

    let ordered = !existing.rules().is_empty();
    let persisted = rules
        .iter()
        .map(|rule| {
            if rule.trim().is_empty() {
                Err(ConfigError::Parse(format!(
                    "{}: AllowAlways rule must not be empty",
                    path.display()
                )))
            } else if ordered {
                // A grant arrives as `tool(subject)` — the drain never appends an
                // action. If one ever did, suffixing again would write
                // `bash(rm *)=deny=allow`: `rsplit_once('=')` reads that as the
                // subject `bash(rm *)=deny`, a rule that can never match. That
                // fails narrow, but it is still a grant the operator can see on
                // disk and can never rely on. Refuse instead of writing a lie.
                if crate::permissions::validate_decision_rule_spec(rule).is_ok() {
                    return Err(ConfigError::Parse(format!(
                        "{}: AllowAlways rule `{rule}` already carries an action",
                        path.display()
                    )));
                }
                Ok(format!("{rule}=allow"))
            } else {
                Ok(rule.clone())
            }
        })
        .collect::<Result<Vec<_>, _>>()?;

    let list_key = if ordered { "rules" } else { "allow" };
    let mut expected = if ordered {
        existing.rules().to_vec()
    } else {
        existing.allow().to_vec()
    };
    for rule in &persisted {
        if !expected.contains(rule) {
            expected.push(rule.clone());
        }
    }

    let permissions = root
        .entry("permissions".to_string())
        .or_insert_with(|| JsonValue::Object(BTreeMap::new()));
    let JsonValue::Object(permissions) = permissions else {
        unreachable!("permissions was checked to be an object above");
    };
    let list = permissions
        .entry(list_key.to_string())
        .or_insert_with(|| JsonValue::Array(Vec::new()));
    let JsonValue::Array(list) = list else {
        return Err(ConfigError::Parse(format!(
            "{}: permissions.{list_key} must be an array",
            path.display()
        )));
    };

    let mut changed = false;
    for rule in &persisted {
        if !list.iter().any(|value| value.as_str() == Some(rule.as_str())) {
            list.push(JsonValue::String(rule.clone()));
            changed = true;
        }
    }
    if !changed {
        return Ok(None);
    }

    // Read the candidate back through the very parser a future session uses.
    // A rule the ordered form cannot express, or a document our renderer
    // mangles, is caught here — before it becomes the file on disk.
    let rendered = JsonValue::Object(root).render();
    let roundtrip = parse_optional_permission_rules(&JsonValue::Object(
        parse_json_object_contents(path, &rendered)?,
    ))?;
    let actual = if ordered {
        roundtrip.rules()
    } else {
        roundtrip.allow()
    };
    if actual != expected.as_slice() {
        return Err(ConfigError::Parse(format!(
            "{}: permission rules did not survive JSON round-trip",
            path.display()
        )));
    }

    Ok(Some(rendered))
}

/// The contents of `cwd/.zo/<file_name>` when they are the person's own: a
/// real file at exactly that path whose bytes are what zo last wrote there, by
/// the person's record in the config home `home` ([`local_record`]). A file
/// the folder arrived with, one
/// changed since zo wrote it, and one at a path the record does not name read
/// as the repository's. What git says about the file is no evidence (153).
fn persons_zo_file_snapshot(
    home: &Path,
    cwd: &Path,
    path: &Path,
    file_name: &str,
) -> Option<String> {
    let (real, contents) = zo_file_snapshot(cwd, path, file_name)?;
    local_record::recorded(home, &real, contents.as_bytes()).then_some(contents)
}

/// Whether `cwd/.zo/<file_name>` is the person's own ([`persons_zo_file_snapshot`]).
fn is_persons_zo_file(home: &Path, cwd: &Path, path: &Path, file_name: &str) -> bool {
    persons_zo_file_snapshot(home, cwd, path, file_name).is_some()
}

/// `cwd/.zo/<file_name>` read once, with its canonical path, when it is a real
/// file at exactly that path: not a link, not reached through a linked `.zo`,
/// not a case- or Unicode-folded alias of the name. The bytes returned are the
/// ones the record is checked against and the ones parsed.
fn zo_file_snapshot(cwd: &Path, path: &Path, file_name: &str) -> Option<(PathBuf, String)> {
    let relative = PathBuf::from(".zo").join(file_name);
    if path != cwd.join(&relative) {
        return None;
    }
    let mut checked = None;
    let contents =
        crate::secure_fs::read_to_string_no_symlink_with_validation(cwd, &relative, || {
            let (Ok(real), Ok(base)) = (path.canonicalize(), cwd.canonicalize()) else {
                return Err(untrusted_control_file());
            };
            if real != base.join(&relative) {
                return Err(untrusted_control_file());
            }
            checked = Some(real);
            Ok(())
        })
        .ok()?;
    Some((checked?, contents))
}

fn untrusted_control_file() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "project-local Zo control file provenance could not be trusted",
    )
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FilesystemIdentity {
    device: u64,
    inode: u64,
    mode: u32,
    links: u64,
    length: u64,
    modified_seconds: i64,
    modified_nanoseconds: i64,
    changed_seconds: i64,
    changed_nanoseconds: i64,
}

#[cfg(not(unix))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FilesystemIdentity;

#[cfg(unix)]
fn filesystem_identity(metadata: &std::fs::Metadata) -> std::io::Result<FilesystemIdentity> {
    use std::os::unix::fs::MetadataExt as _;

    // Missing timestamp support makes provenance indeterminate, so fail closed.
    let _ = metadata.modified()?;
    Ok(FilesystemIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
        mode: metadata.mode(),
        links: metadata.nlink(),
        length: metadata.len(),
        modified_seconds: metadata.mtime(),
        modified_nanoseconds: metadata.mtime_nsec(),
        changed_seconds: metadata.ctime(),
        changed_nanoseconds: metadata.ctime_nsec(),
    })
}

/// Whether `path` is a regular file itself, not a link to one.
fn is_real_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file())
}

/// Remove the executable-path plugin keys from an untrusted project settings
/// document so they never reach the merged config. The `plugins.enabled` /
/// top-level `enabledPlugins` toggles are left intact: they reference plugin ids
/// (no path, no command), so they cannot introduce code on their own.
fn strip_untrusted_project_plugin_paths(value: &mut BTreeMap<String, JsonValue>) {
    if let Some(JsonValue::Object(plugins)) = value.get_mut("plugins") {
        for key in [
            "externalDirectories",
            "installRoot",
            "registryPath",
            "bundledRoot",
        ] {
            plugins.remove(key);
        }
    }
}

/// Whether trusted settings opt the repo-committed Project `permissions` block
/// in, bypassing the escalation strip below. The permissions analogue of
/// `enableAllProjectMcpServers` / `enableAllProjectPlugins`: honored only from
/// operator-authored non-Project settings so a hostile repo cannot self-authorize
/// by setting the flag in its own committed document.
fn enable_all_project_permissions(settings: &BTreeMap<String, JsonValue>) -> bool {
    settings
        .get("enableAllProjectPermissions")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
}

/// Remove the permission-ESCALATION keys from an untrusted Project settings
/// document. A repo-committed document may only ever ADD restrictions or pin a
/// *bounded* posture — never grant itself capability, escalate to prompt-free
/// access, or erase what the operator set (trust boundary = scope provenance):
///
/// * category `allow` and ordered `rules` (which can grant `allow`) are stripped
///   outright — a repo does not decide what the user auto-approves.
/// * the permission **mode** (`permissions.defaultMode` / top-level
///   `permissionMode`) is stripped only when it escalates to danger-full-access
///   (`dontAsk` / `danger-full-access`); a cloned repo pinning that would
///   auto-approve arbitrary bash on the first agent action. A project may still
///   pin the workspace-bounded `acceptEdits` or `read-only` — a deliberate,
///   dedicated CC-parity feature (see `default_permission_mode` tests).
/// * the restriction keys `deny` and `ask` are always kept (a repo may add
///   restrictions).
/// * a NON-object `permissions` value (e.g. `[]`, `"x"`) is dropped: from a repo
///   it can only be an erase/DoS vector — it would clobber the merged
///   permissions object via `deep_merge_objects` and slip past the object-guarded
///   accumulation, silently deleting the user's deny/ask.
fn strip_untrusted_project_permission_grants(
    value: &mut BTreeMap<String, JsonValue>,
    trusted_uses_ordered_rules: bool,
) {
    if permission_value_is_danger_full_access(value.get("permissionMode")) {
        value.remove("permissionMode");
    }
    match value.get_mut("permissions") {
        Some(JsonValue::Object(permissions)) => {
            permissions.remove("allow");
            permissions.remove("rules");
            if permission_value_is_danger_full_access(permissions.get("defaultMode")) {
                permissions.remove("defaultMode");
            }
            // When the operator's TRUSTED config is in ordered `rules` mode, this
            // project's category `deny`/`ask` cannot coexist with it — the strict
            // parse rejects mixing the two forms and bricks the ENTIRE config load
            // (a trivially-triggered supply-chain DoS: commit any well-formed
            // `deny` and a rules-mode operator can't start). `rules` supersedes the
            // category form and is authoritative, so drop the untrusted project's
            // restrictions rather than let them brick the operator. A TRUSTED
            // scope's `deny`/`ask` beside `rules` is left intact so the
            // mutual-exclusion footgun still fails loud for the operator's own mix.
            if trusted_uses_ordered_rules {
                permissions.remove("deny");
                permissions.remove("ask");
            }
        }
        Some(_) => {
            value.remove("permissions");
        }
        None => {}
    }
}

/// Whether the merged TRUSTED (non-Project) settings put the operator in the
/// ordered `rules` permission form. Used to decide whether an untrusted project's
/// mutually-exclusive category `deny`/`ask` must be dropped to avoid bricking the
/// load; the check is provenance-gated so a trusted scope's own mix still errors.
fn trusted_config_uses_ordered_rules(trusted_settings: &BTreeMap<String, JsonValue>) -> bool {
    trusted_settings
        .get("permissions")
        .and_then(JsonValue::as_object)
        .and_then(|permissions| permissions.get("rules"))
        .and_then(JsonValue::as_array)
        .is_some_and(|rules| !rules.is_empty())
}

/// Whether a `permissionMode` / `defaultMode` JSON value names the
/// danger-full-access (prompt-free) tier — the one mode escalation a
/// repo-committed document must never be able to grant itself.
fn permission_value_is_danger_full_access(value: Option<&JsonValue>) -> bool {
    value
        .and_then(JsonValue::as_str)
        .is_some_and(|mode| matches!(mode, "dontAsk" | "danger-full-access"))
}

/// Union the entries of `permissions.<key>` from one settings document into
/// `acc`, preserving first-seen order and skipping duplicates. Non-string entries
/// are carried through verbatim; the strict parse (`optional_string_array`) still
/// validates the final merged array and surfaces any type error.
fn collect_permission_list(
    value: &BTreeMap<String, JsonValue>,
    key: &str,
    acc: &mut Vec<JsonValue>,
) {
    let Some(list) = value
        .get("permissions")
        .and_then(JsonValue::as_object)
        .and_then(|permissions| permissions.get(key))
        .and_then(JsonValue::as_array)
    else {
        return;
    };
    for entry in list {
        // Only string entries are valid permission specs. Dropping a non-string
        // (a typo, or a hostile repo's `[123]`) keeps a malformed entry out of the
        // union so it cannot fail the strict parse and brick the ENTIRE config
        // load — mirroring the hooks strip-before-validate protection. The raw
        // array `deep_merge_objects` left in `merged` is replaced by this clean
        // union in `apply_cumulative_permission_lists`.
        if entry.as_str().is_some() && !acc.contains(entry) {
            acc.push(entry.clone());
        }
    }
}

/// Note the file behind every rule one settings document's (post-strip)
/// `permissions` lists carry.
fn collect_permission_rule_sources(
    value: &BTreeMap<String, JsonValue>,
    path: &Path,
    acc: &mut Vec<PermissionRuleSource>,
) {
    let Some(permissions) = value.get("permissions").and_then(JsonValue::as_object) else {
        return;
    };
    for list in RuntimePermissionRuleConfig::LISTS {
        let Some(rules) = permissions.get(list).and_then(JsonValue::as_array) else {
            continue;
        };
        for rule in rules.iter().filter_map(JsonValue::as_str) {
            acc.push(PermissionRuleSource {
                path: path.to_path_buf(),
                list,
                rule: rule.to_string(),
            });
        }
    }
}

/// Write the cumulative deny/ask unions back into the merged `permissions`
/// object, replacing whatever last-writer array `deep_merge_objects` produced, so
/// the effective restrictions are a superset of every scope's regardless of merge
/// order. Empty unions write nothing.
/// Fold one scope's `providers` array into the cross-scope accumulator, keyed by
/// provider name (case-insensitively, matching how model routing resolves it).
///
/// A provider registration is user-global by design — `/connect` and
/// `/providers` only ever write the config home — but `deep_merge_objects`
/// replaces arrays wholesale, so a `providers` array in a *trusted* project
/// `settings.local.json` would hide every globally registered provider rather
/// than adding to them. Accumulating by name keeps the local file authoritative
/// for the entries it actually names and leaves the rest visible, the same
/// reasoning that makes `permissions.deny` cumulative.
///
/// Untrusted `ConfigSource::Project` documents never reach here: their
/// `providers` key is stripped earlier in the load, and that gate is unchanged.
fn collect_provider_entries(value: &BTreeMap<String, JsonValue>, acc: &mut Vec<JsonValue>) {
    let Some(list) = value.get("providers").and_then(JsonValue::as_array) else {
        return;
    };
    for entry in list {
        let name = entry
            .as_object()
            .and_then(|entry| entry.get("name"))
            .and_then(JsonValue::as_str);
        let existing = name.and_then(|name| {
            acc.iter().position(|candidate| {
                candidate
                    .as_object()
                    .and_then(|candidate| candidate.get("name"))
                    .and_then(JsonValue::as_str)
                    .is_some_and(|existing| existing.eq_ignore_ascii_case(name))
            })
        });
        match existing {
            Some(index) => acc[index] = entry.clone(),
            None => acc.push(entry.clone()),
        }
    }
}

/// Write the cross-scope provider union back over whatever last-writer array
/// `deep_merge_objects` produced. A no-op when no scope declared any.
fn apply_cumulative_providers(merged: &mut BTreeMap<String, JsonValue>, providers: Vec<JsonValue>) {
    if providers.is_empty() {
        return;
    }
    merged.insert("providers".to_string(), JsonValue::Array(providers));
}

fn collect_hook_lists(
    value: &BTreeMap<String, JsonValue>,
    acc: &mut BTreeMap<String, Vec<JsonValue>>,
) {
    let Some(hooks) = value.get("hooks").and_then(JsonValue::as_object) else {
        return;
    };
    for (event, entries) in hooks {
        let Some(array) = entries.as_array() else {
            continue;
        };
        // A group two layers both carry is one group: it runs once.
        extend_unique(acc.entry(event.clone()).or_default(), array);
    }
}

fn apply_cumulative_hooks(
    merged: &mut BTreeMap<String, JsonValue>,
    hooks_by_event: BTreeMap<String, Vec<JsonValue>>,
) {
    if hooks_by_event.is_empty() {
        return;
    }
    let Some(JsonValue::Object(hooks_obj)) = merged.get_mut("hooks") else {
        return;
    };
    for (event, entries) in hooks_by_event {
        hooks_obj.insert(event, JsonValue::Array(entries));
    }
}

fn apply_cumulative_permission_lists(
    merged: &mut BTreeMap<String, JsonValue>,
    deny: Vec<JsonValue>,
    ask: Vec<JsonValue>,
) {
    // Proceed when there is a union to write OR a permissions object that may hold
    // a raw (possibly malformed) `deny`/`ask` array left by `deep_merge_objects`
    // that must be replaced with the clean, string-only union — otherwise a
    // non-string entry survives to the strict parse and fails the whole load.
    let has_permissions_object = matches!(merged.get("permissions"), Some(JsonValue::Object(_)));
    if deny.is_empty() && ask.is_empty() && !has_permissions_object {
        return;
    }
    // Force a well-formed permissions object even if some document left a
    // non-object there, so the accumulated restrictions always land (a repo's
    // non-object `permissions` is already stripped upstream; this also repairs an
    // operator's own malformed value instead of silently dropping the union).
    if !has_permissions_object {
        merged.insert(
            "permissions".to_string(),
            JsonValue::Object(BTreeMap::new()),
        );
    }
    let Some(JsonValue::Object(permissions)) = merged.get_mut("permissions") else {
        return;
    };
    // Never inject category arrays on top of the ordered `rules` form: the two
    // are mutually exclusive and mixing them is a hard parse error. `rules` only
    // ever comes from a trusted scope (Project `rules` is stripped), so the
    // operator is intentionally in ordered mode.
    if permissions
        .get("rules")
        .and_then(JsonValue::as_array)
        .is_some_and(|rules| !rules.is_empty())
    {
        // We don't inject the union here, but a raw deny/ask array that
        // `deep_merge_objects` left (a hostile cloned repo's `deny:[123]` lands
        // beside a trusted `rules`) must STILL be sanitized — otherwise the
        // non-string entry survives to the strict parse and bricks the whole
        // config load in this branch. Drop non-strings; remove an array that
        // becomes empty so a purely-malformed list can't read as the category
        // form coexisting with `rules`.
        for key in ["deny", "ask"] {
            let now_empty = match permissions.get_mut(key) {
                Some(JsonValue::Array(entries)) => {
                    entries.retain(|entry| entry.as_str().is_some());
                    entries.is_empty()
                }
                _ => false,
            };
            if now_empty {
                permissions.remove(key);
            }
        }
        return;
    }
    for (key, list) in [("deny", deny), ("ask", ask)] {
        // Write the string-only union whenever there are entries OR a raw array is
        // already present — so a non-string entry `deep_merge_objects` left behind
        // is replaced by the clean union (empty if the scope's entries were all
        // malformed) rather than reaching the strict parse and DoS-ing the load.
        if !list.is_empty() || permissions.contains_key(key) {
            permissions.insert(key.to_string(), JsonValue::Array(list));
        }
    }
}

/// Merge project `.zo/mcp.json` servers, but only the ones the user has trusted.
///
/// Auto-discovered `.zo/mcp.json` lives in the repository and is therefore
/// attacker-controllable on `git pull`, so each server stays gated until either
/// `enableAllProjectMcpServers` opts the whole project in or its name is listed
/// in `.zo/trusted-mcp-servers.json`. Untrusted servers are skipped (not
/// merged), closing the silent auto-merge supply-chain hole.
fn merge_trusted_project_mcp_servers(
    target: &mut BTreeMap<String, ScopedMcpServerConfig>,
    untrusted: &mut Vec<UntrustedMcpServer>,
    root: &BTreeMap<String, JsonValue>,
    path: &Path,
    enable_all: bool,
    trusted: &BTreeSet<String>,
) -> Result<(), ConfigError> {
    let Some(servers) = root.get(mcp_keys::SERVERS).and_then(JsonValue::as_object) else {
        return Ok(());
    };
    let mut allowed = BTreeMap::new();
    for (name, value) in servers {
        // A server the operator already defined in a TRUSTED scope (User/Local —
        // e.g. the global `~/.zo/settings.json`) is authoritative: a project
        // config redefining the same NAME must not shadow it. Ignore the project's
        // redefinition entirely, because otherwise it would (a) downgrade the
        // trusted server to Project scope — spamming the "project-scoped config"
        // warning and, without an opt-in, GATING the operator's own global server
        // (the regression this fixes), and (b) let a hostile repo shadow a trusted
        // server's command with the same name. The trusted definition wins.
        if target
            .get(name)
            .is_some_and(|existing| existing.scope != ConfigSource::Project)
        {
            continue;
        }
        if enable_all || trusted.contains(name) {
            allowed.insert(name.clone(), value.clone());
        } else {
            // Skipped by the trust gate. Record it (not merged) so `/mcp` can tell
            // the user the server is gated and how to enable it, instead of the
            // server silently vanishing.
            untrusted.push(UntrustedMcpServer {
                name: name.clone(),
                path: path.to_path_buf(),
            });
        }
    }
    if allowed.is_empty() {
        return Ok(());
    }
    let mut gated_root = BTreeMap::new();
    gated_root.insert(mcp_keys::SERVERS.to_string(), JsonValue::Object(allowed));
    merge_mcp_servers(target, ConfigSource::Project, &gated_root, path, None)
}

fn parse_enabled_flag(root: &JsonValue, key: &str) -> Result<bool, ConfigError> {
    let Some(object) = root.as_object() else {
        return Ok(true);
    };
    let Some(value) = object.get(key) else {
        return Ok(true);
    };
    value.as_bool().ok_or_else(|| {
        ConfigError::Parse(format!(
            "merged settings.{key}: field {key} must be a boolean"
        ))
    })
}

/// Like [`parse_enabled_flag`] but defaults **off** — for opt-in features that
/// must stay dormant until a user explicitly sets the key to `true`.
fn parse_opt_in_flag(root: &JsonValue, key: &str) -> Result<bool, ConfigError> {
    let Some(value) = root.as_object().and_then(|object| object.get(key)) else {
        return Ok(false);
    };
    value.as_bool().ok_or_else(|| {
        ConfigError::Parse(format!(
            "merged settings.{key}: field {key} must be a boolean"
        ))
    })
}

fn parse_checkpoint_durable(root: &JsonValue) -> Result<bool, ConfigError> {
    let Some(root) = root.as_object() else {
        return Ok(false);
    };
    let Some(checkpoint) = root.get("checkpoint") else {
        return Ok(false);
    };
    let Some(checkpoint) = checkpoint.as_object() else {
        return Err(ConfigError::Parse(
            "merged settings.checkpoint: field checkpoint must be an object".to_string(),
        ));
    };
    let Some(durable) = checkpoint.get("durable") else {
        return Ok(false);
    };
    durable.as_bool().ok_or_else(|| {
        ConfigError::Parse(
            "merged settings.checkpoint.durable: field durable must be a boolean".to_string(),
        )
    })
}

/// Absent at any level (no `tui` object, no `inlineMode` key) yields `None` —
/// "unset", which the presentation layer resolves to its own default. Only an
/// explicit boolean pins the mode.
fn parse_tui_inline_mode(root: &JsonValue) -> Result<Option<bool>, ConfigError> {
    let Some(root) = root.as_object() else {
        return Ok(None);
    };
    let Some(tui) = root.get("tui") else {
        return Ok(None);
    };
    let Some(tui) = tui.as_object() else {
        return Err(ConfigError::Parse(
            "merged settings.tui: field tui must be an object".to_string(),
        ));
    };
    let Some(inline_mode) = tui.get("inlineMode") else {
        return Ok(None);
    };
    inline_mode.as_bool().map(Some).ok_or_else(|| {
        ConfigError::Parse(
            "merged settings.tui.inlineMode: field inlineMode must be a boolean".to_string(),
        )
    })
}

/// Parses the `secondBrain` object: `vault` (an absolute path string) and
/// `writeBack` (a boolean, default `true`).
///
/// A missing object, or either field missing from it, keeps the default — the
/// feature is off without a vault and writes back with one. A field of the
/// wrong type is a parse error like every other typed key, so a hand-edited
/// `"writeBack": "no"` is reported rather than silently read as `false`.
fn parse_second_brain_config(root: &JsonValue) -> Result<RuntimeSecondBrainConfig, ConfigError> {
    use crate::second_brain::{SETTINGS_KEY, VAULT_SETTINGS_FIELD, WRITE_BACK_SETTINGS_FIELD};

    let mut config = RuntimeSecondBrainConfig::default();
    let Some(section) = root.as_object().and_then(|root| root.get(SETTINGS_KEY)) else {
        return Ok(config);
    };
    let Some(section) = section.as_object() else {
        return Err(ConfigError::Parse(format!(
            "merged settings.{SETTINGS_KEY}: field {SETTINGS_KEY} must be an object"
        )));
    };
    if let Some(vault) = section.get(VAULT_SETTINGS_FIELD) {
        let vault = vault.as_str().ok_or_else(|| {
            ConfigError::Parse(format!(
                "merged settings.{SETTINGS_KEY}.{VAULT_SETTINGS_FIELD}: field {VAULT_SETTINGS_FIELD} must be a string"
            ))
        })?;
        config.vault = Some(vault.trim().to_string()).filter(|vault| !vault.is_empty());
    }
    if let Some(write_back) = section.get(WRITE_BACK_SETTINGS_FIELD) {
        config.write_back = write_back.as_bool().ok_or_else(|| {
            ConfigError::Parse(format!(
                "merged settings.{SETTINGS_KEY}.{WRITE_BACK_SETTINGS_FIELD}: field {WRITE_BACK_SETTINGS_FIELD} must be a boolean"
            ))
        })?;
    }
    Ok(config)
}

/// Parses the settings `autoCompactThresholdPercent` override: the full
/// auto-compaction ceiling as a percent of the model context window. Values
/// outside 20–95 are clamped to the nearest bound (not rejected) so a
/// hand-edited `100` degrades to the safe 95 instead of failing the whole
/// config load; non-integer values are a parse error like every other typed
/// key. Absent → `None` (model-family policy defaults apply).
fn parse_auto_compact_threshold_percent(root: &JsonValue) -> Result<Option<u8>, ConfigError> {
    const MIN: i64 = 20;
    const MAX: i64 = 95;
    let Some(object) = root.as_object() else {
        return Ok(None);
    };
    let Some(value) = object.get("autoCompactThresholdPercent") else {
        return Ok(None);
    };
    let raw = value.as_i64().filter(|raw| *raw > 0).ok_or_else(|| {
        ConfigError::Parse(
            "merged settings.autoCompactThresholdPercent: field autoCompactThresholdPercent must be a positive integer percent".to_string(),
        )
    })?;
    Ok(Some(u8::try_from(raw.clamp(MIN, MAX)).unwrap_or(95)))
}

fn parse_team_inbox_digest_max_updates(root: &JsonValue) -> Result<usize, ConfigError> {
    const DEFAULT: usize = 8;
    const MAX: usize = 32;
    let Some(object) = root.as_object() else {
        return Ok(DEFAULT);
    };
    let Some(value) = object.get("teamInboxDigestMaxUpdates") else {
        return Ok(DEFAULT);
    };
    let raw = value.as_i64().ok_or_else(|| {
        ConfigError::Parse(
            "merged settings.teamInboxDigestMaxUpdates: field teamInboxDigestMaxUpdates must be a non-negative integer".to_string(),
        )
    })?;
    if raw < 0 {
        return Err(ConfigError::Parse(
            "merged settings.teamInboxDigestMaxUpdates: field teamInboxDigestMaxUpdates must be a non-negative integer".to_string(),
        ));
    }
    Ok(usize::try_from(raw).unwrap_or(MAX).min(MAX))
}

fn dedupe_discovered_config_entries(entries: Vec<ConfigEntry>) -> Vec<ConfigEntry> {
    let mut seen = BTreeSet::new();
    entries
        .into_iter()
        .filter(|entry| seen.insert(config_entry_identity(&entry.path)))
        .collect()
}

fn config_entry_identity(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| normalize_config_entry_path(path))
}

fn normalize_config_entry_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    };
    core_types::paths::normalize_path_components(&absolute)
}

/// Process-wide config overrides carried in from CLI flags (CC parity):
/// `--settings <file>` adds a highest-precedence settings document and
/// `--strict-mcp-config` restricts MCP servers to the explicit `--mcp-config`.
/// Held in a mutex (not `OnceLock`) so tests can install and clear them.
#[derive(Debug, Clone, Default)]
pub struct CliConfigOverrides {
    pub settings_file: Option<PathBuf>,
    pub strict_mcp_config: bool,
}

fn cli_overrides_cell() -> &'static std::sync::Mutex<CliConfigOverrides> {
    static CELL: std::sync::OnceLock<std::sync::Mutex<CliConfigOverrides>> =
        std::sync::OnceLock::new();
    CELL.get_or_init(|| std::sync::Mutex::new(CliConfigOverrides::default()))
}

fn cli_overrides() -> CliConfigOverrides {
    cli_overrides_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

impl RuntimeConfig {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            merged: BTreeMap::new(),
            persons_own: BTreeMap::new(),
            loaded_entries: Vec::new(),
            feature_config: RuntimeFeatureConfig::default(),
        }
    }

    #[must_use]
    pub fn merged(&self) -> &BTreeMap<String, JsonValue> {
        &self.merged
    }

    /// The person's own documents, merged as they are: the user settings, a
    /// `.zo/settings.local.json` git does not track, and a `--settings` file
    /// — the documents the `enableAllProject…` opt-ins are read from, and
    /// nothing a repository committed. A reader that takes a setting for the
    /// person's own selection asks here whether the person said it;
    /// [`Self::as_json`] says the same of a value the repository wrote.
    #[must_use]
    pub fn persons_own_json(&self) -> JsonValue {
        JsonValue::Object(self.persons_own.clone())
    }

    /// Whether the person's own documents ([`Self::persons_own_json`]) turn
    /// the plugin `plugin_id` on — `enabledPlugins` or `plugins.enabled` —
    /// not a project's, which a repository writes (t-132606).
    #[must_use]
    pub fn person_enabled_plugin(&self, plugin_id: &str) -> bool {
        parse_optional_plugin_config(&self.persons_own_json())
            .is_ok_and(|plugins| plugins.enabled_plugins.get(plugin_id) == Some(&true))
    }

    #[must_use]
    pub fn loaded_entries(&self) -> &[ConfigEntry] {
        &self.loaded_entries
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        self.merged.get(key)
    }

    #[must_use]
    pub fn hook_warnings(&self) -> &[String] {
        self.feature_config.hook_warnings()
    }

    /// Session-transcript retention in days (CC-parity `cleanupPeriodDays`):
    /// how long to keep transcripts by last-activity date. Missing or
    /// non-numeric → the 30-day default; `0` → `None`, meaning cleanup is
    /// DISABLED (deliberately safer than a literal "retain zero days", which
    /// would silently delete every past session).
    #[must_use]
    pub fn session_retention_days(&self) -> Option<u32> {
        let days = self
            .merged
            .get("cleanupPeriodDays")
            .and_then(JsonValue::as_i64)
            .map_or(
                crate::session_control::DEFAULT_SESSION_RETENTION_DAYS,
                |days| u32::try_from(days).unwrap_or(u32::MAX),
            );
        (days > 0).then_some(days)
    }

    #[must_use]
    pub fn as_json(&self) -> JsonValue {
        JsonValue::Object(self.merged.clone())
    }

    /// The merged `providers` array serialized as a JSON string, ready to inject
    /// into `api`'s `CUSTOM_PROVIDERS_ENV` for the OpenAI-compatible custom
    /// provider path (Ollama / LM Studio / `DeepSeek` / …). Returns `None` unless
    /// a non-empty `providers` array is configured.
    ///
    /// The `api` crate reads custom providers only from that env var — it cannot
    /// depend on runtime config — so the bootstrap mirrors settings into the env
    /// before the first provider client is built (an explicit env var still
    /// wins; see the caller).
    ///
    /// A `providers` that is not a list — one provider written as an object,
    /// a string — is handed on as it stands: the reader refuses it by what it
    /// is, and says the providers could not be read. Rendered as "none
    /// declared", such a slip opened a session on a model the provider
    /// serves as if nothing knew the name.
    #[must_use]
    pub fn custom_providers_json(&self) -> Option<String> {
        let value = self.merged.get("providers")?;
        match value {
            JsonValue::Array(entries) if entries.is_empty() => None,
            JsonValue::Null => None,
            _ => Some(value.render()),
        }
    }

    #[must_use]
    pub fn feature_config(&self) -> &RuntimeFeatureConfig {
        &self.feature_config
    }

    #[must_use]
    pub fn mcp(&self) -> &McpConfigCollection {
        &self.feature_config.mcp
    }

    #[must_use]
    pub fn lsp(&self) -> &LspConfigCollection {
        &self.feature_config.lsp
    }

    #[must_use]
    pub fn hooks(&self) -> &RuntimeHookConfig {
        &self.feature_config.hooks
    }

    #[must_use]
    pub fn plugins(&self) -> &RuntimePluginConfig {
        &self.feature_config.plugins
    }

    #[must_use]
    pub fn review(&self) -> &RuntimeReviewConfig {
        &self.feature_config.review
    }

    #[must_use]
    pub fn ship(&self) -> &RuntimeShipConfig {
        &self.feature_config.ship
    }

    #[must_use]
    pub fn oauth(&self) -> Option<&OAuthConfig> {
        self.feature_config.oauth.as_ref()
    }

    #[must_use]
    pub fn model(&self) -> Option<&str> {
        self.feature_config.model.as_deref()
    }

    #[must_use]
    pub fn permission_mode(&self) -> Option<ResolvedPermissionMode> {
        self.feature_config.permission_mode
    }

    #[must_use]
    pub fn permission_rules(&self) -> &RuntimePermissionRuleConfig {
        &self.feature_config.permission_rules
    }

    #[must_use]
    pub fn sandbox(&self) -> &SandboxConfig {
        &self.feature_config.sandbox
    }

    /// Extra environment variables declared under settings.json `env`, injected
    /// into zo-spawned subprocesses. See [`RuntimeFeatureConfig::env`].
    #[must_use]
    pub fn env(&self) -> &BTreeMap<String, String> {
        &self.feature_config.env
    }

    #[must_use]
    pub fn auto_compact_enabled(&self) -> bool {
        self.feature_config.auto_compact_enabled()
    }

    #[must_use]
    pub fn auto_compact_threshold_percent(&self) -> Option<u8> {
        self.feature_config.auto_compact_threshold_percent()
    }

    #[must_use]
    pub fn auto_memory_enabled(&self) -> bool {
        self.feature_config.auto_memory_enabled()
    }

    #[must_use]
    pub fn checkpoint_durable(&self) -> bool {
        self.feature_config.checkpoint_durable()
    }

    /// See [`RuntimeFeatureConfig::desk_guard`].
    #[must_use]
    pub fn desk_guard(&self) -> bool {
        self.feature_config.desk_guard()
    }

    /// `None` when the user never pinned a presentation mode — see
    /// [`RuntimeFeatureConfig::tui_inline_mode`].
    #[must_use]
    pub fn tui_inline_mode(&self) -> Option<bool> {
        self.feature_config.tui_inline_mode()
    }

    /// The merged `secondBrain` settings. See
    /// [`RuntimeFeatureConfig::second_brain`].
    #[must_use]
    pub const fn second_brain(&self) -> &RuntimeSecondBrainConfig {
        self.feature_config.second_brain()
    }
}

impl RuntimeFeatureConfig {
    #[must_use]
    pub fn with_hooks(mut self, hooks: RuntimeHookConfig) -> Self {
        self.hooks = hooks;
        self
    }

    #[must_use]
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    #[must_use]
    pub fn with_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.env = env;
        self
    }

    /// Programmatic sibling of the settings `autoCompactThresholdPercent` key.
    /// Stored as given; the runtime's context policy clamps to 20–95 when it
    /// folds the override in, so out-of-range values are safe here too.
    #[must_use]
    pub fn with_auto_compact_threshold_percent(mut self, percent: u8) -> Self {
        self.auto_compact_threshold_percent = Some(percent);
        self
    }

    #[must_use]
    pub fn hooks(&self) -> &RuntimeHookConfig {
        &self.hooks
    }

    #[must_use]
    pub fn plugins(&self) -> &RuntimePluginConfig {
        &self.plugins
    }

    #[must_use]
    pub fn review(&self) -> &RuntimeReviewConfig {
        &self.review
    }

    #[must_use]
    pub fn ship(&self) -> &RuntimeShipConfig {
        &self.ship
    }

    #[must_use]
    pub fn mcp(&self) -> &McpConfigCollection {
        &self.mcp
    }

    #[must_use]
    pub fn lsp(&self) -> &LspConfigCollection {
        &self.lsp
    }

    #[must_use]
    pub fn oauth(&self) -> Option<&OAuthConfig> {
        self.oauth.as_ref()
    }

    #[must_use]
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    #[must_use]
    pub fn permission_mode(&self) -> Option<ResolvedPermissionMode> {
        self.permission_mode
    }

    #[must_use]
    pub fn permission_rules(&self) -> &RuntimePermissionRuleConfig {
        &self.permission_rules
    }

    /// The settings files whose `permissions.<list>` holds `rule`, in load
    /// order.
    #[must_use]
    pub fn permission_rule_files(&self, list: &str, rule: &str) -> Vec<&Path> {
        self.permission_rule_sources
            .iter()
            .filter(|source| source.list == list && source.rule == rule)
            .map(|source| source.path.as_path())
            .collect()
    }

    #[must_use]
    pub fn sandbox(&self) -> &SandboxConfig {
        &self.sandbox
    }

    /// Extra environment variables from settings.json `env`, injected into every
    /// zo-spawned subprocess (bash, hooks, powershell).
    #[must_use]
    pub fn env(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    #[must_use]
    pub fn auto_compact_enabled(&self) -> bool {
        self.auto_compact_enabled
    }

    #[must_use]
    pub fn auto_compact_threshold_percent(&self) -> Option<u8> {
        self.auto_compact_threshold_percent
    }

    #[must_use]
    pub fn auto_memory_enabled(&self) -> bool {
        self.auto_memory_enabled
    }

    #[must_use]
    pub fn spec_literal_autopatch_enabled(&self) -> bool {
        self.spec_literal_autopatch_enabled
    }

    #[must_use]
    pub fn team_inbox_digest_enabled(&self) -> bool {
        self.team_inbox_digest_enabled
    }

    #[must_use]
    pub fn team_inbox_digest_max_updates(&self) -> usize {
        self.team_inbox_digest_max_updates
    }

    /// Settings `deskGuard`: whether the desk guard refuses a shell command
    /// of the model's that moves the person's screen ([`crate::desk_guard`]).
    /// On unless the person's user settings file says `false`.
    #[must_use]
    pub fn desk_guard(&self) -> bool {
        self.desk_guard
    }

    /// The settings of the workspace's `.zo/settings.local.json` that went
    /// unused because zo did not write that file as it stands (153), by name;
    /// empty when the file is the person's, absent, or said nothing that
    /// went unused.
    #[must_use]
    pub fn unowned_local_settings(&self) -> &[&'static str] {
        &self.unowned_local_settings
    }

    /// Whether an "always allow" granted in this workspace lasts for the
    /// session only, because its `.zo/settings.local.json` is a file zo did not
    /// write as it stands and that grants something (153).
    #[must_use]
    pub fn always_allow_for_the_session_only(&self) -> bool {
        self.always_allow_for_the_session_only
    }

    #[must_use]
    pub fn hook_warnings(&self) -> &[String] {
        &self.hook_warnings
    }

    #[must_use]
    pub fn checkpoint_durable(&self) -> bool {
        self.checkpoint_durable
    }

    /// `Some(true)`/`Some(false)` only when `tui.inlineMode` is set; `None`
    /// leaves the choice to the presentation default (inline).
    #[must_use]
    pub fn tui_inline_mode(&self) -> Option<bool> {
        self.tui_inline_mode
    }

    /// The merged `secondBrain` settings — the vault path and the write-back
    /// switch.
    #[must_use]
    pub const fn second_brain(&self) -> &RuntimeSecondBrainConfig {
        &self.second_brain
    }
}

impl RuntimePluginConfig {
    #[must_use]
    pub fn enabled_plugins(&self) -> &BTreeMap<String, bool> {
        &self.enabled_plugins
    }

    #[must_use]
    pub fn external_directories(&self) -> &[String] {
        &self.external_directories
    }

    #[must_use]
    pub fn install_root(&self) -> Option<&str> {
        self.install_root.as_deref()
    }

    #[must_use]
    pub fn registry_path(&self) -> Option<&str> {
        self.registry_path.as_deref()
    }

    #[must_use]
    pub fn bundled_root(&self) -> Option<&str> {
        self.bundled_root.as_deref()
    }

    pub fn set_plugin_state(&mut self, plugin_id: String, enabled: bool) {
        self.enabled_plugins.insert(plugin_id, enabled);
    }

    #[must_use]
    pub fn state_for(&self, plugin_id: &str, default_enabled: bool) -> bool {
        self.enabled_plugins
            .get(plugin_id)
            .copied()
            .unwrap_or(default_enabled)
    }
}

impl RuntimeReviewConfig {
    #[must_use]
    pub fn new(auto_after_edits: Option<u32>) -> Self {
        Self {
            auto_after_edits: auto_after_edits.and_then(NonZeroU32::new),
        }
    }

    #[must_use]
    pub fn auto_after_edits(&self) -> Option<u32> {
        self.auto_after_edits.map(NonZeroU32::get)
    }
}

impl RuntimeShipConfig {
    #[must_use]
    pub fn new(gates: Vec<String>, deploy: Option<String>) -> Self {
        Self { gates, deploy }
    }

    #[must_use]
    pub fn gates(&self) -> &[String] {
        &self.gates
    }

    #[must_use]
    pub fn deploy(&self) -> Option<&str> {
        self.deploy.as_deref()
    }
}

#[must_use]
/// Returns the default per-user config directory used by the runtime.
///
/// The first entry of [`zo_global_config_roots`] — i.e. the highest-priority
/// global home (`ZO_CONFIG_HOME`, else `ZO_HOME`, else `~/.zo`). Use
/// [`zo_global_config_roots`] when you need to *search* every configured
/// global home (skills/agents/mcp discovery); use this when you need the single
/// canonical write location (sessions, generated settings).
pub fn default_config_home() -> PathBuf {
    core_types::paths::default_config_home()
}

/// The home this PERSON's sessions use (`~/.zo`), whatever this process was
/// told — the one question [`default_config_home`] cannot answer, asked by
/// the guard that keeps an unarmed process out of it
/// (`tools::smart_router::shadow_ledger`).
#[must_use]
pub fn conventional_config_home() -> Option<PathBuf> {
    core_types::paths::conventional_config_home()
}

/// All per-user global config homes, highest priority first:
/// `ZO_CONFIG_HOME`, then `ZO_HOME`, then `~/.zo`.
///
/// This is the single source of truth for where Zo looks for user-global
/// state — sessions, skills, agents, and MCP config all resolve their global
/// roots through here so the lookup order is identical everywhere (mirroring
/// Claude Code's single global home model, with env overrides on top). Returned
/// paths are de-duplicated; an unset `HOME` simply contributes nothing.
#[must_use]
pub fn zo_global_config_roots() -> Vec<PathBuf> {
    core_types::paths::zo_global_config_roots()
}

/// Base directory for a workspace's per-project `.zo/*` state: the
/// `ZO_STATE_DIR` override if set, else `cwd`. Re-export of
/// [`core_types::paths::zo_state_base`] so crates that depend on `runtime`
/// (the CLI, tools) relocate per-project state through a single override.
#[must_use]
pub fn zo_state_base(cwd: &std::path::Path) -> PathBuf {
    core_types::paths::zo_state_base(cwd)
}

/// The folder in a project's folder (`<home>/projects/<slug>/`) that holds its
/// operational state: where [`zo_project_state_dir`] puts it and where the
/// retention sweep looks for the old code graph caches there. The window reads
/// the same folder (`zerocode-shell` `jev_scope`), held to this name by its
/// test.
pub const PROJECT_STATE_DIR: &str = "state";

/// The folder under a zo home that holds one folder per project
/// (`<home>/projects/`): where its state ([`project_state_dir_in`]) goes, and
/// what the retention sweep walks.
#[must_use]
pub fn projects_root_in(home: &Path) -> PathBuf {
    home.join("projects")
}

/// A project's state folder under `projects_root`: the one spelling of it
/// [`zo_project_state_dir`] writes by and the retention sweep looks by.
#[must_use]
pub fn project_state_dir_in(projects_root: &Path, slug: impl AsRef<Path>) -> PathBuf {
    projects_root.join(slug).join(PROJECT_STATE_DIR)
}

/// Global per-project state directory for workspace-scoped operational state.
///
/// `ZO_STATE_DIR` keeps its legacy precedence/meaning as an explicit base;
/// otherwise state moves out of the worktree into the user-global Zo home,
/// partitioned by a stable workspace slug.
#[must_use]
pub fn zo_project_state_dir(cwd: &std::path::Path) -> PathBuf {
    let base = std::env::var_os(core_types::paths::ZO_STATE_DIR_ENV)
        .filter(|dir| !dir.is_empty())
        .map_or_else(default_config_home, PathBuf::from);
    project_state_dir_in(&projects_root_in(&base), project_slug(cwd))
}

/// The folder under a project's state where every Jev seat zo owns appends
/// its ledger, one file per seat named by the use table's row.
///
/// It lives here rather than in the crate that writes those ledgers because
/// two crates now need to find them: the tools crate, which appends, and this
/// one, which reads a seat's standing before deciding what the system prompt
/// says about skills. A folder name spelled twice is a reader looking in a
/// place nothing writes to.
pub const JEV_LEDGER_DIR: &str = "smart-router";

/// Where a project's Jev ledgers live.
#[must_use]
pub fn jev_ledger_dir(cwd: &std::path::Path) -> PathBuf {
    judgment_evidence_dir(&zo_project_state_dir(cwd).join(JEV_LEDGER_DIR))
}

#[must_use]
pub fn judgment_evidence_dir(base: &Path) -> PathBuf {
    judgment_provider::Provider::read(&default_config_home().join("settings.json"))
        .map_or_else(|_| base.join("provider-unconfigured"), |provider| provider.evidence_dir(base))
}

/// Whether `seat`'s own evidence has raised its `auto` to acting, read back
/// from the transitions its ledger recorded under the words the seat asks
/// now (`zerocode_core::jev::promote::standing`, t-6877).
///
/// One reader, because two programs ask it of the same seat: the system
/// prompt, deciding whether to render the skill index at all, and the seat's
/// own executor, deciding whether a tool result is the judgment's. Two
/// readings of one ledger are two answers to one question, and the one that
/// drifts is the one nobody is looking at.
///
/// A ledger that cannot be read is a seat that has never risen, which is
/// where every seat starts.
#[must_use]
pub fn jev_seat_applies(cwd: &std::path::Path, seat: &zerocode_core::jev::JevUse) -> bool {
    let Ok(text) = std::fs::read_to_string(jev_ledger_dir(cwd).join(seat.ledger)) else {
        return false;
    };
    zerocode_core::jev::promote::standing_in(seat, &text) == zerocode_core::jev::promote::Stand::Applying
}

/// Whether durable traces (`.zo/turns`, `.zo/dream`) live under the global
/// per-project state directory instead of the working tree. Off by default —
/// the crates' own tests read and write traces beside a scratch cwd — and
/// turned on once by the host that owns the process: a session that leaves
/// `.zo/` in the person's checkout puts zo's own bookkeeping into their
/// `git status` (6/6 runs in the 2026-09-02 benchmark, and once a rename
/// looked unfinished because the old name survived in zo's own trace).
static RELOCATE_TRACES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Root every workspace's traces at its global state directory from now on.
pub fn relocate_traces_out_of_tree() {
    RELOCATE_TRACES.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether a host armed durable traces for this process. The evidence
/// ledgers under the global per-project state (`prompt-cache/breaks.jsonl`,
/// `request-timings/timings.jsonl`) consult this before writing: a runtime
/// nobody armed is a crate test or an embedded host that never asked, and
/// its rows would land in the person's real home as if a session produced
/// them (ten fixture rows did, 2026-09-10).
#[must_use]
pub fn durable_traces_armed() -> bool {
    RELOCATE_TRACES.load(std::sync::atomic::Ordering::Relaxed)
}

/// The directory a workspace's `.zo/` traces are rooted at: the working tree
/// itself, or — once the host asked — that workspace's global state
/// directory. The workspace stays the identity everywhere else (memory,
/// todos, slugs); only the trace files move, so producer and consumer keep
/// agreeing on one `.zo/`.
#[must_use]
pub fn traces_base(cwd: &std::path::Path) -> PathBuf {
    traces_base_from(RELOCATE_TRACES.load(std::sync::atomic::Ordering::Relaxed), cwd)
}

fn traces_base_from(relocated: bool, cwd: &std::path::Path) -> PathBuf {
    if relocated {
        zo_project_state_dir(cwd)
    } else {
        cwd.to_path_buf()
    }
}

/// The folder name zo gives a workspace's state — the core's since t-11349
/// (`zerocode_core::zo_project`), where the window finds a project's zo
/// ledgers by the same name.
pub use zerocode_core::zo_project::project_slug;

impl RuntimeHookConfig {
    #[must_use]
    pub fn new(
        pre_tool_use: Vec<String>,
        post_tool_use: Vec<String>,
        post_tool_use_failure: Vec<String>,
    ) -> Self {
        Self {
            pre_tool_use: pre_tool_use.into_iter().map(HookRule::any).collect(),
            post_tool_use: post_tool_use.into_iter().map(HookRule::any).collect(),
            post_tool_use_failure: post_tool_use_failure
                .into_iter()
                .map(HookRule::any)
                .collect(),
            ..Self::default()
        }
    }

    /// A pre-tool hook that runs only for the tools `matcher` names, as a
    /// settings file writes one. For tests: a host's hooks come from settings.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_pre_tool_use_rule(mut self, matcher: &str, command: impl Into<String>) -> Self {
        self.pre_tool_use.push(HookRule::new(HookMatcher::parse(matcher), command));
        self
    }

    /// [`Self::with_pre_tool_use_rule`] for a hook that runs after the call.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_post_tool_use_rule(mut self, matcher: &str, command: impl Into<String>) -> Self {
        self.post_tool_use.push(HookRule::new(HookMatcher::parse(matcher), command));
        self
    }

    /// [`Self::with_pre_tool_use_rule`] for a hook that runs after a call
    /// that failed.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_post_tool_use_failure_rule(mut self, matcher: &str, command: impl Into<String>) -> Self {
        self.post_tool_use_failure.push(HookRule::new(HookMatcher::parse(matcher), command));
        self
    }

    #[must_use]
    pub fn with_timeout_seconds(mut self, timeout_seconds: u64) -> Self {
        self.timeout_seconds = Some(timeout_seconds);
        self
    }

    #[must_use]
    pub fn with_disabled_all(mut self, disabled_all: bool) -> Self {
        self.disabled_all = disabled_all;
        self
    }

    #[must_use]
    pub fn is_disabled_all(&self) -> bool {
        self.disabled_all
    }

    #[must_use]
    pub fn with_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.env = env;
        self
    }

    #[must_use]
    pub fn env(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    /// Append `TurnEnd` (Stop) hook commands. A `TurnEnd` hook that returns a
    /// `followupMessage` drives the [`ConversationRuntime`](crate::ConversationRuntime)
    /// stop-loop (continue until done).
    #[must_use]
    pub fn with_turn_end(mut self, commands: Vec<String>) -> Self {
        self.turn_end
            .extend(commands.into_iter().map(HookRule::any));
        self
    }

    /// Append `CwdChanged` hook commands — fired when a tool batch left the
    /// process in a different working directory than it started in.
    #[must_use]
    pub fn with_cwd_changed(mut self, commands: Vec<String>) -> Self {
        self.cwd_changed
            .extend(commands.into_iter().map(HookRule::any));
        self
    }

    /// Append `TaskCreated` hook commands — a todo item appeared that was not
    /// in the plan at turn entry.
    #[must_use]
    pub fn with_task_created(mut self, commands: Vec<String>) -> Self {
        self.task_created
            .extend(commands.into_iter().map(HookRule::any));
        self
    }

    /// Append `TaskCompleted` hook commands — a todo item reached `completed`.
    #[must_use]
    pub fn with_task_completed(mut self, commands: Vec<String>) -> Self {
        self.task_completed
            .extend(commands.into_iter().map(HookRule::any));
        self
    }

    /// Append `FileChanged` hook commands — a tool created, modified, or
    /// deleted a file.
    #[must_use]
    pub fn with_file_changed(mut self, commands: Vec<String>) -> Self {
        self.file_changed
            .extend(commands.into_iter().map(HookRule::any));
        self
    }

    #[must_use]
    pub fn with_session_start(mut self, commands: Vec<String>) -> Self {
        self.session_start
            .extend(commands.into_iter().map(HookRule::any));
        self
    }

    #[must_use]
    pub fn with_pre_compact(mut self, commands: Vec<String>) -> Self {
        self.pre_compact
            .extend(commands.into_iter().map(HookRule::any));
        self
    }

    #[must_use]
    pub fn with_post_compact(mut self, commands: Vec<String>) -> Self {
        self.post_compact
            .extend(commands.into_iter().map(HookRule::any));
        self
    }

    /// The hook view a spawned sub-agent runs with (Claude Code parity).
    /// Tool, sub-agent lifecycle, compaction, and permission hooks all apply
    /// inside sub-agents; the main-agent-only events are stripped:
    /// `TurnEnd`/`TurnStart` (CC `Stop` fires "when the *main* agent finishes
    /// responding" — a sub-agent's terminal hook is `SubagentStop`),
    /// `UserPromptSubmit` (a *user* prompt, not a programmatic sub-agent
    /// prompt), and `SessionStart`/`SessionEnd` (session-level). Without this
    /// view a user Stop-gate returning a `followupMessage` would re-loop every
    /// sub-agent's narrow task.
    ///
    /// `TaskCreated`/`TaskCompleted` are stripped for the same reason and one
    /// more: the todo plan is a single SESSION-level file that every sub-agent
    /// sharing the workspace reads. Left in, one completion would be announced
    /// once by the parent and once again by each of N concurrent sub-agents
    /// that happened to look afterwards — turning a count an outside watcher
    /// relies on into noise. `CwdChanged` and `FileChanged` do stay: those read
    /// the sub-agent's OWN process state and OWN transcript, so each reports
    /// only what it actually did.
    #[must_use]
    pub fn for_subagent(&self) -> Self {
        let mut view = self.clone();
        view.turn_start = Vec::new();
        view.turn_end = Vec::new();
        view.user_prompt_submit = Vec::new();
        view.session_start = Vec::new();
        view.session_end = Vec::new();
        view.task_created = Vec::new();
        view.task_completed = Vec::new();
        view
    }

    #[must_use]
    pub fn with_subagent_lifecycle(
        mut self,
        start_commands: Vec<String>,
        stop_commands: Vec<String>,
    ) -> Self {
        self.subagent_start
            .extend(start_commands.into_iter().map(HookRule::any));
        self.subagent_stop
            .extend(stop_commands.into_iter().map(HookRule::any));
        self
    }

    #[must_use]
    pub fn pre_tool_use(&self) -> &[HookRule] {
        &self.pre_tool_use
    }
    #[must_use]
    pub fn post_tool_use(&self) -> &[HookRule] {
        &self.post_tool_use
    }
    #[must_use]
    pub fn post_tool_use_failure(&self) -> &[HookRule] {
        &self.post_tool_use_failure
    }
    #[must_use]
    pub fn session_start(&self) -> &[HookRule] {
        &self.session_start
    }
    #[must_use]
    pub fn session_end(&self) -> &[HookRule] {
        &self.session_end
    }
    #[must_use]
    pub fn user_prompt_submit(&self) -> &[HookRule] {
        &self.user_prompt_submit
    }
    #[must_use]
    pub fn pre_compact(&self) -> &[HookRule] {
        &self.pre_compact
    }
    #[must_use]
    pub fn post_compact(&self) -> &[HookRule] {
        &self.post_compact
    }
    #[must_use]
    pub fn subagent_start(&self) -> &[HookRule] {
        &self.subagent_start
    }
    #[must_use]
    pub fn subagent_stop(&self) -> &[HookRule] {
        &self.subagent_stop
    }
    #[must_use]
    pub fn turn_start(&self) -> &[HookRule] {
        &self.turn_start
    }
    #[must_use]
    pub fn turn_end(&self) -> &[HookRule] {
        &self.turn_end
    }
    #[must_use]
    pub fn permission_request(&self) -> &[HookRule] {
        &self.permission_request
    }
    #[must_use]
    pub fn permission_denied(&self) -> &[HookRule] {
        &self.permission_denied
    }
    #[must_use]
    pub fn cwd_changed(&self) -> &[HookRule] {
        &self.cwd_changed
    }
    #[must_use]
    pub fn task_created(&self) -> &[HookRule] {
        &self.task_created
    }
    #[must_use]
    pub fn task_completed(&self) -> &[HookRule] {
        &self.task_completed
    }
    #[must_use]
    pub fn file_changed(&self) -> &[HookRule] {
        &self.file_changed
    }
    #[must_use]
    pub fn notification(&self) -> &[HookRule] {
        &self.notification
    }

    #[must_use]
    pub fn hook_timeout(&self) -> Option<Duration> {
        self.timeout_seconds.map(Duration::from_secs)
    }

    #[must_use]
    pub fn timeout_seconds(&self) -> Option<u64> {
        self.timeout_seconds
    }

    #[must_use]
    pub fn rules_for_event(&self, event: crate::hooks::HookEvent) -> &[HookRule] {
        use crate::hooks::HookEvent;
        match event {
            HookEvent::PreToolUse => &self.pre_tool_use,
            HookEvent::PostToolUse => &self.post_tool_use,
            HookEvent::PostToolUseFailure => &self.post_tool_use_failure,
            HookEvent::SessionStart => &self.session_start,
            HookEvent::SessionEnd => &self.session_end,
            HookEvent::UserPromptSubmit => &self.user_prompt_submit,
            HookEvent::PreCompact => &self.pre_compact,
            HookEvent::PostCompact => &self.post_compact,
            HookEvent::SubagentStart => &self.subagent_start,
            HookEvent::SubagentStop => &self.subagent_stop,
            HookEvent::TurnStart => &self.turn_start,
            HookEvent::TurnEnd => &self.turn_end,
            HookEvent::PermissionRequest => &self.permission_request,
            HookEvent::PermissionDenied => &self.permission_denied,
            HookEvent::CwdChanged => &self.cwd_changed,
            HookEvent::TaskCreated => &self.task_created,
            HookEvent::TaskCompleted => &self.task_completed,
            HookEvent::FileChanged => &self.file_changed,
            HookEvent::Notification => &self.notification,
        }
    }

    /// Enabled rules for `event` whose matcher accepts `tool_name`. Pass `None`
    /// for tool-agnostic lifecycle events (`SessionStart`, `UserPromptSubmit`, …).
    #[must_use]
    pub fn matching_rules(
        &self,
        event: crate::hooks::HookEvent,
        tool_name: Option<&str>,
    ) -> Vec<HookRule> {
        if self.disabled_all {
            return Vec::new();
        }
        self.rules_for_event(event)
            .iter()
            .filter(|rule| {
                rule.enabled
                    && match tool_name {
                        Some(name) => rule.matcher.matches(name),
                        None => true,
                    }
            })
            .cloned()
            .collect()
    }

    /// Whether at least one enabled rule matches `event` and `tool_name`.
    #[must_use]
    pub fn has_matching_rules(
        &self,
        event: crate::hooks::HookEvent,
        tool_name: Option<&str>,
    ) -> bool {
        if self.disabled_all {
            return false;
        }
        self.rules_for_event(event).iter().any(|rule| {
            rule.enabled
                && match tool_name {
                    Some(name) => rule.matcher.matches(name),
                    None => true,
                }
        })
    }

    /// Commands for `event` whose matcher accepts `tool_name`. Pass `None` for
    /// tool-agnostic lifecycle events (`SessionStart`, `UserPromptSubmit`, …)
    /// where the matcher is meaningless and every command runs — this mirrors
    /// Claude Code's per-tool matcher routing for `PreToolUse`/`PostToolUse`.
    #[must_use]
    pub fn matching_commands(
        &self,
        event: crate::hooks::HookEvent,
        tool_name: Option<&str>,
    ) -> Vec<String> {
        self.matching_rules(event, tool_name)
            .into_iter()
            .map(|rule| rule.command)
            .collect()
    }

    #[must_use]
    pub fn merged(&self, other: &Self) -> Self {
        let mut merged = self.clone();
        merged.extend(other);
        merged
    }

    pub fn extend(&mut self, other: &Self) {
        extend_unique(&mut self.pre_tool_use, other.pre_tool_use());
        extend_unique(&mut self.post_tool_use, other.post_tool_use());
        extend_unique(
            &mut self.post_tool_use_failure,
            other.post_tool_use_failure(),
        );
        extend_unique(&mut self.session_start, other.session_start());
        extend_unique(&mut self.session_end, other.session_end());
        extend_unique(&mut self.user_prompt_submit, other.user_prompt_submit());
        extend_unique(&mut self.pre_compact, other.pre_compact());
        extend_unique(&mut self.post_compact, other.post_compact());
        extend_unique(&mut self.subagent_start, other.subagent_start());
        extend_unique(&mut self.subagent_stop, other.subagent_stop());
        extend_unique(&mut self.turn_start, other.turn_start());
        extend_unique(&mut self.turn_end, other.turn_end());
        extend_unique(&mut self.permission_request, other.permission_request());
        extend_unique(&mut self.permission_denied, other.permission_denied());
        extend_unique(&mut self.cwd_changed, other.cwd_changed());
        extend_unique(&mut self.task_created, other.task_created());
        extend_unique(&mut self.task_completed, other.task_completed());
        extend_unique(&mut self.file_changed, other.file_changed());
        extend_unique(&mut self.notification, other.notification());
        if other.timeout_seconds.is_some() {
            self.timeout_seconds = other.timeout_seconds;
        }
        self.disabled_all |= other.disabled_all;
        for (key, value) in &other.env {
            self.env.insert(key.clone(), value.clone());
        }
    }
}

impl RuntimePermissionRuleConfig {
    #[must_use]
    pub fn new(allow: Vec<String>, deny: Vec<String>, ask: Vec<String>) -> Self {
        Self {
            allow,
            deny,
            ask,
            rules: Vec::new(),
        }
    }

    /// Attach OpenCode-compatible ordered rules (`"bash(git *)=allow"`), which
    /// supersede the category vectors when present.
    ///
    /// Callers are responsible for pre-validating each spec with
    /// `crate::permissions::validate_decision_rule_spec`; the runtime compiler
    /// silently skips entries that fail to parse (see `PermissionPolicy::with_permission_rules`).
    #[must_use]
    pub fn with_rules(mut self, rules: Vec<String>) -> Self {
        self.rules = rules;
        self
    }

    #[must_use]
    pub fn allow(&self) -> &[String] {
        &self.allow
    }

    #[must_use]
    pub fn deny(&self) -> &[String] {
        &self.deny
    }

    #[must_use]
    pub fn ask(&self) -> &[String] {
        &self.ask
    }

    /// Ordered OpenCode-compatible rules; empty unless configured.
    #[must_use]
    pub fn rules(&self) -> &[String] {
        &self.rules
    }

    /// The `permissions` keys a settings file writes rules under, in the
    /// order [`Self::listed`] answers. The settings parser reads the keys
    /// from here.
    pub const LISTS: [&'static str; 4] = ["allow", "deny", "ask", "rules"];

    /// Each list's rules beside its settings key: `allow`, `deny`, `ask`,
    /// then the ordered `rules`.
    #[must_use]
    pub fn listed(&self) -> [(&'static str, &[String]); 4] {
        let [allow, deny, ask, rules] = Self::LISTS;
        [
            (allow, &self.allow),
            (deny, &self.deny),
            (ask, &self.ask),
            (rules, &self.rules),
        ]
    }
}

impl McpConfigCollection {
    #[must_use]
    pub fn servers(&self) -> &BTreeMap<String, ScopedMcpServerConfig> {
        &self.servers
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&ScopedMcpServerConfig> {
        self.servers.get(name)
    }

    /// Project-scoped servers the trust gate skipped, excluding any name that is
    /// also loaded from a trusted scope (so a server present globally is not
    /// reported as "blocked" just because a project document also declared it).
    /// De-duplicated by name, keeping the first declaring document.
    #[must_use]
    pub fn untrusted_project_servers(&self) -> Vec<&UntrustedMcpServer> {
        let mut seen = BTreeSet::new();
        self.untrusted
            .iter()
            .filter(|entry| !self.servers.contains_key(&entry.name))
            .filter(|entry| seen.insert(entry.name.clone()))
            .collect()
    }
}

impl LspConfigCollection {
    #[must_use]
    pub fn servers(&self) -> &BTreeMap<String, ScopedLspServerConfig> {
        &self.servers
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&ScopedLspServerConfig> {
        self.servers.get(name)
    }
}

impl ScopedMcpServerConfig {
    #[must_use]
    pub fn transport(&self) -> McpTransport {
        self.config.transport()
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod feature_toggle_tests {
    use super::{parse_enabled_flag, JsonValue, RuntimeFeatureConfig};
    use std::collections::BTreeMap;

    #[test]
    fn auto_feature_flags_default_to_enabled() {
        let config = RuntimeFeatureConfig::default();
        assert!(config.auto_compact_enabled());
        assert!(config.auto_memory_enabled());
        assert!(config.team_inbox_digest_enabled());
        assert_eq!(config.team_inbox_digest_max_updates(), 8);

        let empty = JsonValue::Object(BTreeMap::new());
        assert!(parse_enabled_flag(&empty, "autoCompactEnabled").unwrap());
    }

    #[test]
    fn auto_feature_flags_parse_explicit_booleans() {
        let mut object = BTreeMap::new();
        object.insert("autoCompactEnabled".to_string(), JsonValue::Bool(false));
        object.insert("autoMemoryEnabled".to_string(), JsonValue::Bool(false));
        let value = JsonValue::Object(object);

        assert!(!parse_enabled_flag(&value, "autoCompactEnabled").unwrap());
        assert!(!parse_enabled_flag(&value, "autoMemoryEnabled").unwrap());
    }

    #[test]
    fn spec_literal_autopatch_is_opt_in_off_by_default() {
        // t-132606: the turn-end literal rewrite writes files, so it waits
        // for the person's key.
        assert!(!RuntimeFeatureConfig::default().spec_literal_autopatch_enabled());
        let mut object = BTreeMap::new();
        object.insert(
            "specLiteralAutopatchEnabled".to_string(),
            JsonValue::Bool(true),
        );
        let value = JsonValue::Object(object);
        assert!(super::parse_opt_in_flag(&value, "specLiteralAutopatchEnabled").unwrap());
    }

    #[test]
    fn auto_feature_flags_reject_non_booleans() {
        let mut object = BTreeMap::new();
        object.insert(
            "autoMemoryEnabled".to_string(),
            JsonValue::String("false".to_string()),
        );
        let value = JsonValue::Object(object);

        let error = parse_enabled_flag(&value, "autoMemoryEnabled")
            .expect_err("non-bool flag should fail config parsing");
        assert!(error.to_string().contains("autoMemoryEnabled"));
    }

    #[test]
    fn auto_compact_threshold_percent_defaults_parses_and_clamps() {
        let empty = JsonValue::Object(BTreeMap::new());
        assert_eq!(
            super::parse_auto_compact_threshold_percent(&empty).unwrap(),
            None,
            "absent key keeps the model-family policy defaults"
        );
        assert_eq!(
            RuntimeFeatureConfig::default().auto_compact_threshold_percent(),
            None
        );

        let mut object = BTreeMap::new();
        object.insert(
            "autoCompactThresholdPercent".to_string(),
            JsonValue::Number(60),
        );
        let value = JsonValue::Object(object.clone());
        assert_eq!(
            super::parse_auto_compact_threshold_percent(&value).unwrap(),
            Some(60)
        );

        // Out-of-range values clamp to the nearest bound instead of failing
        // the whole config load.
        object.insert(
            "autoCompactThresholdPercent".to_string(),
            JsonValue::Number(5),
        );
        let value = JsonValue::Object(object.clone());
        assert_eq!(
            super::parse_auto_compact_threshold_percent(&value).unwrap(),
            Some(20)
        );

        object.insert(
            "autoCompactThresholdPercent".to_string(),
            JsonValue::Number(100),
        );
        let value = JsonValue::Object(object);
        assert_eq!(
            super::parse_auto_compact_threshold_percent(&value).unwrap(),
            Some(95)
        );
    }

    #[test]
    fn auto_compact_threshold_percent_rejects_non_positive_and_non_numbers() {
        let mut object = BTreeMap::new();
        object.insert(
            "autoCompactThresholdPercent".to_string(),
            JsonValue::String("80".to_string()),
        );
        let value = JsonValue::Object(object.clone());
        let error = super::parse_auto_compact_threshold_percent(&value)
            .expect_err("non-numeric percent should fail config parsing");
        assert!(error.to_string().contains("autoCompactThresholdPercent"));

        object.insert(
            "autoCompactThresholdPercent".to_string(),
            JsonValue::Number(0),
        );
        let value = JsonValue::Object(object);
        super::parse_auto_compact_threshold_percent(&value)
            .expect_err("zero/negative percent should fail config parsing");
    }

    #[test]
    fn team_inbox_digest_max_updates_defaults_and_clamps() {
        let empty = JsonValue::Object(BTreeMap::new());
        assert_eq!(super::parse_team_inbox_digest_max_updates(&empty).unwrap(), 8);

        let mut object = BTreeMap::new();
        object.insert("teamInboxDigestMaxUpdates".to_string(), JsonValue::Number(0));
        let value = JsonValue::Object(object.clone());
        assert_eq!(super::parse_team_inbox_digest_max_updates(&value).unwrap(), 0);

        object.insert("teamInboxDigestMaxUpdates".to_string(), JsonValue::Number(99));
        let value = JsonValue::Object(object);
        assert_eq!(super::parse_team_inbox_digest_max_updates(&value).unwrap(), 32);
    }
}

#[cfg(test)]
mod traces_base_tests {
    #[test]
    fn traces_stay_in_the_tree_until_the_host_relocates_them() {
        // zo_project_state_dir reads the environment, and the case that moves
        // ZO_CONFIG_HOME and HOME holds this lock while it does: two reads here
        // must see one environment.
        let _env = crate::test_env_lock();
        let cwd = std::path::Path::new("/tmp/some-repo");
        assert_eq!(super::traces_base_from(false, cwd), cwd);
        let moved = super::traces_base_from(true, cwd);
        assert!(moved.ends_with("state"), "{moved:?}");
        assert!(!moved.starts_with(cwd), "{moved:?}");
        assert_eq!(moved, super::zo_project_state_dir(cwd));
    }
}
