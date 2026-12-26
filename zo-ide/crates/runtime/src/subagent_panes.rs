//! zo's sub-agents as PANES of the pane that started them.
//!
//! ## What the person asked for
//!
//! "zo도 에이전트가 소환되면 \[Claude처럼\] 쪼개지거나 하면 좋을 것 같아."
//! In the `ZeroCode` window a Claude leader that starts three helpers ends up
//! beside three real panes, each running a visible CLI, with the lineage drawn
//! in the sidebar. zo, asked for the same three helpers, ran them inside its
//! own process: the only trace was a status line, and nobody could open a
//! child to see what it was reading.
//!
//! ## The road, and why it is a fake tmux
//!
//! The window already knows how to cut a pane for an agent, and the way it is
//! asked is **tmux**: a leader launched in panes mode finds a fake `tmux` at
//! the front of its `PATH`, and every `split-window` it runs becomes a real
//! leaf beside it (`zerocode_core::agent_teams`, `crates/zerocode-shell/src/
//! agent_teams.rs`). That road was built for Claude's Agent Teams, and it is
//! not Claude-shaped: it answers argv, not a vendor. So zo reaches its panes
//! by speaking the same three verbs — `split-window`, `kill-pane`,
//! `list-panes` — instead of inventing a protocol the window would also have
//! to learn.
//!
//! ## The two files, and why they are files
//!
//! A pane is a process, so parent and child cannot share a channel the way two
//! threads do. They share a DIRECTORY: the parent writes `brief.json` (what to
//! do), the child writes `result.json` (what happened), and both are written
//! to a temporary name and renamed, so a reader never sees half a file. The
//! parent used to wait by stat'ing for the result every 250ms and asking tmux
//! whether the pane still stood — four process spawns a second for each child
//! for as long as it worked, which is what a `kqueue` watch on the directory
//! buys back (t-17057): the rename that publishes the answer wakes the wait
//! itself, and a child's death is learned from its channel closing
//! ([`ChildWatch`]) instead of from a spawn. Where there is no such watch
//! ([`WaitClock::listens`]) the wait still looks every 250ms, and asks tmux only
//! every few seconds.
//!
//! A third file is left when a split fails: `split-given-up`
//! ([`SPLIT_GIVEN_UP_FILE`], t-19898). A `split-window` that tmux does not
//! answer within [`TMUX_SPLIT_BOUND`] is ended, and the pane tmux may have cut
//! for it is looked for and closed. Given up or refused — the window refuses
//! after its own deadline and may still open the pane — the note is left in the
//! child's directory for a pane that is opened later still: the child reads it
//! before its brief and leaves without working, so that no helper runs without
//! a waiter.
//!
//! ## What this module refuses
//!
//! `ZEROCODE_PANE_KEY` is NOT evidence of a team. The window puts it in every
//! shell it opens, agent or not (`ide::reporter`'s own note says so), so a
//! bare `zsh` in which somebody typed `zo` carries one — and a mode decided
//! off it would try to split a pane in a window that never opened a team,
//! against a shim that is not on `PATH`. The evidence is the team's own
//! namespaced variables plus `TMUX_PANE`, which only the window's launch road
//! writes together.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

mod child_watch;
mod split;
mod tmux_ask;

pub use child_watch::{ChildWatch, Woken};
use tmux_ask::Said;

/// Settings key holding the sub-agent mode (`auto` | `panes` | `inline`).
pub const SETTINGS_MODE_KEY: &str = "subagentMode";
/// Settings object holding the lifecycle numbers ([`Limits`]): every key is a
/// millisecond count under `"subagents"`.
pub const SETTINGS_LIMITS_KEY: &str = "subagents";
/// Environment override for one run, which beats the settings file.
pub const MODE_ENV: &str = "ZO_SUBAGENT_MODE";

/* The window's own launch variables, spelled here because this crate cannot
 * see `zerocode_core` — zo is its own cargo workspace, deliberately. They are
 * a wire contract with the window, so a rename on either side has to be a
 * rename on both; the mode test below is where that would be caught. */
const TEAM_ID_VAR: &str = "ZEROCODE_AGENT_TEAM_ID";
const TEAM_TOKEN_VAR: &str = "ZEROCODE_AGENT_TEAM_TOKEN";
const TEAM_TOKEN_FILE_VAR: &str = "ZEROCODE_AGENT_TEAM_TOKEN_FILE";
/// Which pane this process is, in the window's own name for it. Read as a
/// fallback for `TMUX_PANE`, exactly as the shim reads them.
const TEAM_PANE_VAR: &str = "ZEROCODE_AGENT_TEAM_PANE";

/// How a sub-agent actually runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentMode {
    /// One pane per child, beside the leader's.
    Panes,
    /// Inside the leader's own process — everything zo did before this module.
    Inline,
}

/// What a person may ask for, before the launch is looked at.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ModeChoice {
    /// Panes where the window opened a team, inline everywhere else.
    #[default]
    Auto,
    /// Panes, and an honest failure where they cannot be cut.
    Panes,
    /// Never panes, even inside a window that offered a team.
    Inline,
}

impl ModeChoice {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "panes" | "pane" | "split" => Some(Self::Panes),
            "inline" | "in-process" | "off" => Some(Self::Inline),
            _ => None,
        }
    }

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Panes => "panes",
            Self::Inline => "inline",
        }
    }
}

/// The team coordinates one launch carries, as evidence rather than as
/// configuration: every field is something the window wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TeamEvidence {
    /// `$TMUX` — a multiplexer this process believes it is inside.
    pub tmux: Option<String>,
    /// This process's own pane address (`TMUX_PANE`, or the window's own name
    /// for it).
    pub pane: Option<String>,
    /// The team the window opened for this launch.
    pub team_id: Option<String>,
    /// Whether a capability to speak to that team came with it.
    pub token: bool,
}

impl TeamEvidence {
    /// Read the evidence out of one environment.
    ///
    /// A closure rather than `std::env` so a test can state a launch without
    /// touching the process every other test shares.
    pub fn read(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let held = |name: &str| {
            lookup(name)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        Self {
            tmux: held("TMUX"),
            pane: held("TMUX_PANE").or_else(|| held(TEAM_PANE_VAR)),
            team_id: held(TEAM_ID_VAR),
            token: held(TEAM_TOKEN_VAR).is_some() || held(TEAM_TOKEN_FILE_VAR).is_some(),
        }
    }

    /// From the real environment.
    #[must_use]
    pub fn from_env() -> Self {
        Self::read(|name| std::env::var(name).ok())
    }

    /// Can this launch cut a pane at all?
    ///
    /// All four together, because each one alone is a different situation: a
    /// `TMUX` with no team is a REAL multiplexer somebody started zo inside,
    /// and a team id with no pane is a ledger team, which reaches its workers
    /// by another road entirely.
    #[must_use]
    pub fn can_split(&self) -> bool {
        self.tmux.is_some() && self.pane.is_some() && self.team_id.is_some() && self.token
    }
}

/// Whether this platform can open a sub-agent pane at all.
///
/// A pane is cut through the window's `tmux` stand-in, a POSIX `sh` script.
/// Windows has no `sh` to run it, so there a pane never opens, whatever team
/// the window wrote into the launch (t-98330).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneBackend {
    /// The stand-in runs here.
    Available,
    /// It cannot run here; every child runs inline.
    Absent,
}

impl PaneBackend {
    /// The backend of the platform this binary was built for.
    pub const HERE: Self = if cfg!(unix) { Self::Available } else { Self::Absent };
}

/// Decide the mode for one launch.
///
/// `backend` is whether this platform can open a pane at all; where it
/// cannot, even an explicit `panes` runs inline rather than failing at every
/// spawn. `on_screen` is whether the front-end is the interactive TUI.
/// `--plain` and `--json` are contracts with a program: their bytes are the
/// answer, and a child whose transcript lands in another pane would be output
/// that caller never receives. `nested` is whether this process is itself a
/// teammate: a child's helpers run inline whatever was asked, so the tree of
/// panes is one level deep — the parent's — and can never feed on itself.
#[must_use]
pub fn decide(
    choice: ModeChoice,
    team: &TeamEvidence,
    backend: PaneBackend,
    on_screen: bool,
    nested: bool,
) -> SubagentMode {
    if nested || backend == PaneBackend::Absent {
        return SubagentMode::Inline;
    }
    match choice {
        ModeChoice::Inline => SubagentMode::Inline,
        ModeChoice::Panes => SubagentMode::Panes,
        ModeChoice::Auto => {
            if team.can_split() && on_screen {
                SubagentMode::Panes
            } else {
                SubagentMode::Inline
            }
        }
    }
}

/// What the person asked for: the environment first, then the settings file.
#[must_use]
pub fn choice_from(env: Option<&str>, settings: &Path) -> ModeChoice {
    env
        .and_then(ModeChoice::parse)
        .or_else(|| {
            std::fs::read_to_string(settings)
                .ok()
                .and_then(|text| core_types::json::settings_value(&text).ok())
                .and_then(|value| {
                    value
                        .get(SETTINGS_MODE_KEY)
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                })
                .as_deref()
                .and_then(ModeChoice::parse)
        })
        .unwrap_or_default()
}

/// Whether this process's front-end is a screen a person is looking at.
///
/// Declared by the host at launch and read from worker threads that have no
/// front-end to ask — the same shape, and for the same reason, as
/// [`crate::declared_attendance`]. Never declared (tests, `--plain`, a pipe)
/// reads as false, which keeps the answer inline.
static ON_SCREEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Say whether this process draws an interactive front-end.
pub fn declare_on_screen(on_screen: bool) {
    ON_SCREEN.store(on_screen, std::sync::atomic::Ordering::Relaxed);
}

#[must_use]
pub fn on_screen() -> bool {
    ON_SCREEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether this process IS a child — a teammate running its parent's brief.
///
/// Declared once by the teammate launch and read wherever a decision would
/// otherwise treat the child as a root: a child never cuts panes for its own
/// helpers ([`decide`]). Without this, a helper's helpers cut panes of their
/// own — thirty-five in ninety seconds before somebody killed the tree
/// ("무한 스폰", 2026-09-07).
static NESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Say that this process runs as a child of another session.
pub fn declare_nested(nested: bool) {
    NESTED.store(nested, std::sync::atomic::Ordering::Relaxed);
}

#[must_use]
pub fn nested() -> bool {
    NESTED.load(std::sync::atomic::Ordering::Relaxed)
}

/// The mode this process runs a sub-agent in. A helper a skill brings
/// (`of_a_skill`) does a part of that skill's work and is not one to watch: it
/// gets a pane only where the person asked for panes.
///
/// One place, read at each spawn rather than cached: a person who changes the
/// setting mid-session gets the answer they just wrote, and nothing has to
/// invalidate anything.
#[must_use]
pub fn mode(of_a_skill: bool) -> SubagentMode {
    let asked = std::env::var(MODE_ENV).ok();
    let choice = choice_from(
        asked.as_deref(),
        &crate::default_config_home().join("settings.json"),
    );
    decide(
        choice,
        &TeamEvidence::from_env(),
        PaneBackend::HERE,
        on_screen() && !of_a_skill,
        nested(),
    )
}

/* ---- the two files ---- */

/// Schema generation of [`Brief`] and [`TeammateResult`].
///
/// A child is a SEPARATE BINARY, and after an upgrade the one on `PATH` may
/// not be the one that wrote the brief. A version it does not know is refused
/// rather than half-read.
///
/// Generation 2 (t-2513) added the carried harness and the lifecycle fields
/// to the brief, all with defaults: a v1 brief still reads, and the child
/// says `harness: derived` about it rather than pretending the parent chose.
pub const PROTOCOL_VERSION: u32 = 2;

/// The generations this binary reads. A brief from an OLDER parent is
/// honoured with the old behavior; one from a newer parent is refused by name.
pub const READABLE_VERSIONS: [u32; 2] = [1, PROTOCOL_VERSION];

/// What the parent hands one child.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brief {
    pub version: u32,
    /// The agent id the parent's manifest already carries, so a child's pane
    /// and its manifest are the same helper.
    #[serde(rename = "agentId")]
    pub agent_id: String,
    pub prompt: String,
    /// The one-line task the spawning tool call described.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(rename = "subagentType", default, skip_serializing_if = "Option::is_none")]
    pub subagent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(
        rename = "permissionMode",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub permission_mode: Option<String>,
    /// Where the child works. Absent means the parent's own directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(
        rename = "parentSession",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_session: Option<String>,
    #[serde(rename = "toolCallId", default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Where in one message's wave this child is. The first cuts the leader
    /// side by side; the rest stack under it.
    #[serde(rename = "waveIndex", default)]
    pub wave_index: usize,
    /* ---- generation 2 (t-2513): what makes a pane child the SAME agent as
     * an inline one. Every field defaults, so a v1 brief still reads. ---- */
    /// The harness the parent resolved ONCE — the child runs it as written and
    /// never re-derives it (re-derivation is drift). Absent on a v1 brief, in
    /// which case the child falls back to `subagent_type` and says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<ResolvedHarness>,
    /// The parent session's agent registry record, so the child opens the
    /// SAME registry (stamps, reaping and lookups land in the parent's root).
    #[serde(rename = "registryLocator", default, skip_serializing_if = "Option::is_none")]
    pub registry_locator: Option<PathBuf>,
    /// A transcript to continue instead of starting fresh — the resume of a
    /// pane child whose pane had closed.
    #[serde(rename = "resumeTranscript", default, skip_serializing_if = "Option::is_none")]
    pub resume_transcript: Option<PathBuf>,
    /// The parent's own events-channel discovery file: the evidence the child
    /// watches to know its parent is still there.
    #[serde(rename = "parentChannel", default, skip_serializing_if = "Option::is_none")]
    pub parent_channel: Option<PathBuf>,
    /// How long the child may sit idle between turns before it closes itself.
    /// Absent means the child's own [`Limits`].
    #[serde(rename = "idleBudgetMs", default, skip_serializing_if = "Option::is_none")]
    pub idle_budget_ms: Option<u64>,
    /// The number of the first turn this child writes. A fresh child starts
    /// at 1 (`result.json`); a child re-cut to continue a transcript starts
    /// where the parent's count left off, so `result-<n>.json` stays one axis.
    #[serde(rename = "firstTurn", default, skip_serializing_if = "Option::is_none")]
    pub first_turn: Option<u32>,
    /// The carried harness was stored before its source definition changed
    /// and the resume did not ask to refresh it — said out loud rather than
    /// hidden (`launch.harness: "stale"`).
    #[serde(rename = "harnessStale", default, skip_serializing_if = "std::ops::Not::not")]
    pub harness_stale: bool,
}

/// Where a child's harness came from, as the capability snapshot reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessOrigin {
    /// The parent resolved it and the brief carried it.
    Carried,
    /// A v1 brief: the child re-derived the harness from `subagent_type`.
    Derived,
    /// Carried, but its source definition changed since it was stored.
    Stale,
}

impl HarnessOrigin {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Carried => "carried",
            Self::Derived => "derived",
            Self::Stale => "stale",
        }
    }
}

impl Brief {
    /// Where this brief's harness came from.
    #[must_use]
    pub const fn harness_origin(&self) -> HarnessOrigin {
        match (&self.harness, self.harness_stale) {
            (None, _) => HarnessOrigin::Derived,
            (Some(_), true) => HarnessOrigin::Stale,
            (Some(_), false) => HarnessOrigin::Carried,
        }
    }

    /// The turn number the child's first `result` file carries.
    #[must_use]
    pub fn first_turn(&self) -> u32 {
        self.first_turn.unwrap_or(1).max(1)
    }
}

/* ---- the harness ---- */

/// Everything that makes a sub-agent the agent its parent asked for, resolved
/// ONCE by the parent and carried as written (contract 1 of t-2513).
///
/// The inline executor and the pane brief are both fed from the same value
/// — `AgentJob::harness()` in the tools crate — so a child that runs beside
/// its parent is provably the same helper as one that runs inside it:
/// [`Self::digest`] of the two is one number.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedHarness {
    /// The role's system prompt, section by section.
    #[serde(rename = "systemPrompt", default)]
    pub system_prompt: Vec<String>,
    /// The tools the role may call — canonical names.
    #[serde(rename = "allowedTools", default)]
    pub allowed_tools: BTreeSet<String>,
    /// Local inspection Bash policy, carried unchanged into a pane child.
    #[serde(default)]
    pub inspection_shell: bool,
    /// The coarse permission mode, as `PermissionMode::as_str` spells it.
    #[serde(rename = "permissionMode", default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// A custom agent's allow/deny/ask rules. `None` for built-in roles.
    #[serde(rename = "permissionRules", default, skip_serializing_if = "Option::is_none")]
    pub permission_rules: Option<PermissionRules>,
    /// The parent session's MCP tools and the road back to its runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpRoute>,
    /// What was asked for and what the catalog resolved it to.
    #[serde(default)]
    pub model: ModelSelection,
    /// The reasoning tier, in zo's own spelling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// A hard wall-clock budget, when the spawn set one.
    #[serde(rename = "timeBudgetMs", default, skip_serializing_if = "Option::is_none")]
    pub time_budget_ms: Option<u64>,
    /// The structured-output schema the parent expects the answer in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<serde_json::Value>,
    /// Where the child works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    /// The parent session's registry record.
    #[serde(rename = "registryLocator", default, skip_serializing_if = "Option::is_none")]
    pub registry_locator: Option<PathBuf>,
}

/// The model half of a harness: the requested spelling and the resolved id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective: Option<String>,
}

/// A custom agent's permission rules, in the settings grammar — the wire
/// shape of [`crate::RuntimePermissionRuleConfig`], whose fields are private.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRules {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ask: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<String>,
}

impl From<&crate::RuntimePermissionRuleConfig> for PermissionRules {
    fn from(config: &crate::RuntimePermissionRuleConfig) -> Self {
        Self {
            allow: config.allow().to_vec(),
            deny: config.deny().to_vec(),
            ask: config.ask().to_vec(),
            rules: config.rules().to_vec(),
        }
    }
}

impl PermissionRules {
    /// Back into the runtime's own type, for the enforcer.
    #[must_use]
    pub fn to_config(&self) -> crate::RuntimePermissionRuleConfig {
        crate::RuntimePermissionRuleConfig::new(
            self.allow.clone(),
            self.deny.clone(),
            self.ask.clone(),
        )
        .with_rules(self.rules.clone())
    }
}

/// The parent session's MCP tools as a child sees them: the schemas it
/// advertises, and the coordinates of the parent whose runtime actually
/// answers a call (`mcp.call` on the parent's channel). An inline child
/// reaches the same runtime through the in-process passthrough; this is the
/// same road with a socket in the middle.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpRoute {
    #[serde(default)]
    pub tools: Vec<McpTool>,
    /// The parent's events-channel discovery file. Absent when the parent has
    /// no channel — then the schemas are advertised and a call fails by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<PathBuf>,
    /// The channel method that carries a call.
    #[serde(default = "default_mcp_method")]
    pub method: String,
}

fn default_mcp_method() -> String {
    channel_method::MCP_CALL.to_string()
}

/// One MCP tool's schema, as the provider client advertises it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpTool {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "inputSchema", default)]
    pub input_schema: serde_json::Value,
    /// `PermissionMode::as_str` of the permission the tool requires.
    #[serde(rename = "requiredPermission", default, skip_serializing_if = "Option::is_none")]
    pub required_permission: Option<String>,
}

impl ResolvedHarness {
    /// One number for one harness: the SHA-256 of its canonical JSON, keys
    /// sorted at every level. Two executors fed the same harness print the
    /// same digest, whatever order their serializers walked the maps in.
    #[must_use]
    pub fn digest(&self) -> String {
        use sha2::Digest as _;
        use std::fmt::Write as _;
        let canonical = canonical_json(&serde_json::to_value(self).unwrap_or_default());
        let hash = sha2::Sha256::digest(canonical.as_bytes());
        hash.iter().fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
    }

    /// Where a stored harness lives, beside the child's brief and results.
    #[must_use]
    pub fn path_in(directory: &Path) -> PathBuf {
        directory.join(HARNESS_FILE)
    }

    /// Store this harness atomically in `directory`, without the parent's MCP
    /// route. Its one reader is a later resume, which takes the route its
    /// parent has by then; the tool schemas were 99 % of each file.
    pub fn write(&self, directory: &Path) -> std::io::Result<PathBuf> {
        let path = Self::path_in(directory);
        let stored = Self { mcp: None, ..self.clone() };
        let bytes = serde_json::to_vec_pretty(&stored)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        write_atomic(&path, &bytes)?;
        Ok(path)
    }

    /// The harness stored in `directory`, if one is there and reads.
    #[must_use]
    pub fn read(directory: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(Self::path_in(directory)).ok()?;
        serde_json::from_str(&text).ok()
    }
}

/// JSON with every object's keys in sorted order, recursively — the input a
/// digest can be taken over.
fn canonical_json(value: &serde_json::Value) -> String {
    fn write(value: &serde_json::Value, out: &mut String) {
        match value {
            serde_json::Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                out.push('{');
                for (index, key) in keys.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&serde_json::Value::String((*key).clone()).to_string());
                    out.push(':');
                    write(&map[*key], out);
                }
                out.push('}');
            }
            serde_json::Value::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

/// The stored harness's filename inside a child's directory.
pub const HARNESS_FILE: &str = "harness.json";

/* ---- the numbers ---- */

/// Every duration the child lifecycle uses, in one table (design §5).
///
/// Overridden from `settings.json` under [`SETTINGS_LIMITS_KEY`], each key a
/// millisecond count: `idleBudgetMs`, `parentLivenessGraceMs`,
/// `parentLivenessPollMs`, `resultPollMs`, `channelTimeoutMs`,
/// `paneQuietMs`, `paneAskPollMs`, `paneBudgetMs`, `closeGraceMs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How long a child waits for its parent's next word before it closes.
    pub idle_budget: Duration,
    /// How long the parent's channel may be gone before the child treats the
    /// parent as dead.
    pub parent_liveness_grace: Duration,
    /// How often an idle child looks at its parent's channel.
    pub parent_liveness_poll: Duration,
    /// How often the parent looks for a child's result file.
    pub result_poll: Duration,
    /// Connect-and-answer budget for one call on a child's or parent's channel,
    /// but for an MCP call.
    pub channel_timeout: Duration,
    /// How long a parent waits for one pane turn to show progress — a line
    /// more on the child's transcript — before it ends the pane. Time spent
    /// working does not count against it, nor does time spent waiting on a
    /// person or on a tool call the child is running; time spent stuck does
    /// (t-11458, t-12076). A child waits as long for its parent to answer an
    /// MCP call, which the parent limits itself.
    pub pane_quiet: Duration,
    /// While a pane child is quiet, how often its parent asks it whether it
    /// is waiting on a person or running a tool call (the open questions and
    /// the running calls on its `session.list`).
    pub pane_ask_poll: Duration,
    /// A wall-clock limit on one pane turn, however the child is doing, when
    /// the person's settings name one (`paneBudgetMs` — the key that meant
    /// this before `paneQuietMs` existed, so a setting written then keeps its
    /// meaning). None by default: a working child is not ended for its age.
    pub pane_wall: Option<Duration>,
    /// After `teammate.close` is accepted, how long the parent gives the child
    /// to write `result-final.json` before it reaches for `kill-pane`.
    pub close_grace: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            idle_budget: Duration::from_secs(30 * 60),
            parent_liveness_grace: Duration::from_secs(10),
            parent_liveness_poll: Duration::from_secs(2),
            result_poll: Duration::from_millis(250),
            channel_timeout: Duration::from_secs(3),
            pane_quiet: Duration::from_secs(60 * 60),
            pane_ask_poll: Duration::from_secs(10),
            pane_wall: None,
            close_grace: Duration::from_secs(2),
        }
    }
}

impl Limits {
    /// The table with the settings overlay applied. A key that is missing or
    /// not a positive integer leaves the default standing.
    #[must_use]
    pub fn from_settings(settings: Option<&serde_json::Value>) -> Self {
        let mut limits = Self::default();
        let Some(table) = settings.and_then(|value| value.get(SETTINGS_LIMITS_KEY)) else {
            return limits;
        };
        let millis = |key: &str| {
            table
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .filter(|value| *value > 0)
                .map(Duration::from_millis)
        };
        for (key, slot) in [
            ("idleBudgetMs", &mut limits.idle_budget),
            ("parentLivenessGraceMs", &mut limits.parent_liveness_grace),
            ("parentLivenessPollMs", &mut limits.parent_liveness_poll),
            ("resultPollMs", &mut limits.result_poll),
            ("channelTimeoutMs", &mut limits.channel_timeout),
            ("paneQuietMs", &mut limits.pane_quiet),
            ("paneAskPollMs", &mut limits.pane_ask_poll),
            ("closeGraceMs", &mut limits.close_grace),
        ] {
            if let Some(value) = millis(key) {
                *slot = value;
            }
        }
        limits.pane_wall = millis("paneBudgetMs");
        limits
    }

    /// What ends one pane turn: a limit the caller named (`time_budget`) or
    /// the person's settings named is a wall-clock promise; otherwise the
    /// turn runs as long as the child keeps making progress.
    #[must_use]
    pub fn pane_budget(&self, named: Option<Duration>) -> PaneBudget {
        match AgeRule::of(named.or(self.pane_wall), self.pane_quiet) {
            AgeRule::Wall(limit) => PaneBudget::Wall(limit),
            AgeRule::Quiet(limit) => PaneBudget::Quiet {
                limit,
                ask_every: self.pane_ask_poll,
                ask_timeout: self.channel_timeout,
            },
        }
    }

    /// The table for this process: `settings.json` in the config home.
    #[must_use]
    pub fn load() -> Self {
        let settings = std::fs::read_to_string(crate::default_config_home().join("settings.json"))
            .ok()
            .and_then(|text| core_types::json::settings_value(&text).ok());
        Self::from_settings(settings.as_ref())
    }
}

/// The one rule every road that could end a helper by its age answers to
/// (t-12076): while the helper shows progress nothing cuts it, and only a limit
/// somebody named is a wall clock.
///
/// A pane's wait, a workflow phase, a fan-out's collection and an unattended
/// turn's deadline each used to carry a wall of their own — twenty minutes
/// and two pushes, two hours, an hour and two pushes — and each cut a helper
/// that was still implementing. They read this now: [`Self::of`] picks the
/// rule from what somebody named and the road's own quiet window,
/// [`Self::reached`] says whether it is time to cut, and [`Self::words`] is
/// how a cut names the limit that did it. What counts as progress is the
/// road's own (a transcript that grew, a heartbeat, a file written) — with a
/// tool call that is running counted as progress on every one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgeRule {
    /// No clock runs while the helper shows progress; it is ended once it has
    /// shown none for this long, however long it has been going in all.
    Quiet(Duration),
    /// A limit somebody named: this long after it began, working or not.
    Wall(Duration),
}

impl AgeRule {
    /// The rule for a road: the limit somebody named when one was named,
    /// otherwise the road's own quiet window.
    #[must_use]
    pub fn of(named: Option<Duration>, quiet: Duration) -> Self {
        named.map_or(Self::Quiet(quiet), Self::Wall)
    }

    /// Whether the helper has reached its limit: `ran` is how long it has been
    /// going, `quiet_for` how long it has shown no progress.
    #[must_use]
    pub fn reached(self, ran: Duration, quiet_for: Duration) -> bool {
        match self {
            Self::Quiet(limit) => quiet_for >= limit,
            Self::Wall(limit) => ran >= limit,
        }
    }

    /// How long until [`Self::reached`] would say yes if nothing changed:
    /// what a wait may rest for without overshooting its limit.
    #[must_use]
    pub fn remaining(self, ran: Duration, quiet_for: Duration) -> Duration {
        match self {
            Self::Quiet(limit) => limit.saturating_sub(quiet_for),
            Self::Wall(limit) => limit.saturating_sub(ran),
        }
    }

    /// The limit as a clock reads it, with what kind it was: `no progress for
    /// 1h 0m` or `its limit of 30m`.
    #[must_use]
    pub fn words(self) -> String {
        match self {
            Self::Quiet(limit) => format!(
                "no progress for {}",
                core_types::retry_signal::human_reset_wait(limit)
            ),
            Self::Wall(limit) => format!(
                "its limit of {}",
                core_types::retry_signal::human_reset_wait(limit)
            ),
        }
    }
}

/// What ends a parent's wait for one pane turn when no answer comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneBudget {
    /// The child showed no progress — its transcript did not grow — for
    /// `limit`, and was not waiting on a person over that time: every
    /// `ask_every` of quiet the parent asks the child's channel whether a
    /// question to a person stands open (bounded by `ask_timeout`), and one
    /// that does counts as progress. How long it has been working in all does
    /// not matter.
    Quiet {
        limit: Duration,
        ask_every: Duration,
        ask_timeout: Duration,
    },
    /// This long has passed since the turn began, working or not: a limit
    /// somebody named.
    Wall(Duration),
}

impl PaneBudget {
    /// The rule this budget applies: the one every road answers to.
    #[must_use]
    pub fn rule(self) -> AgeRule {
        match self {
            Self::Quiet { limit, .. } => AgeRule::Quiet(limit),
            Self::Wall(limit) => AgeRule::Wall(limit),
        }
    }

    /// Why the pane was ended, in words for the parent's model and whoever
    /// reads its answer — the limit as a clock reads it (`1h 0m`, `30m`).
    #[must_use]
    pub fn ended_because(self) -> String {
        let words = self.rule().words();
        match self {
            Self::Quiet { .. } => format!(
                "the sub-agent showed {words} (its transcript did not grow, and it was not waiting \
                 on anyone or running a tool call), so its pane was closed"
            ),
            Self::Wall(_) => {
                format!("the sub-agent's pane wrote no result within {words}, so its pane was closed")
            }
        }
    }
}

/* ---- the channel between them ---- */

/// The channel methods the two sides of a pane speak. The child's server
/// (`ide::channel::wire`) spells the shared ones identically; a test there
/// pins it.
pub mod channel_method {
    /// The identity handshake — also the liveness probe.
    pub const LIST: &str = "session.list";
    /// Put words into the child's turn (or, when it is idle, open its next).
    pub const STEER: &str = "session.steer";
    /// Stop the child's running turn.
    pub const CANCEL_TURN: &str = "session.cancel_turn";
    /// Ask an idle teammate to leave. The child writes `result-final.json`.
    pub const TEAMMATE_CLOSE: &str = "teammate.close";
    /// The parent switched accounts; the child re-reads its credentials.
    pub const AUTH_RELOAD: &str = "auth.reload";
    /// One MCP tool call, routed to the parent session's MCP runtime.
    pub const MCP_CALL: &str = "mcp.call";
}

/// The field of a child's `session.list` entry that counts its questions to a
/// person standing open — permission prompts and questions it asked, waiting
/// for an answer from the pane or the window. The parent reads it to tell a
/// child waiting on a person from one that stopped (t-11458).
pub const LIST_ASKING: &str = "asking";

/// The field of a child's `session.list` entry that counts the tool calls it
/// is running now. A call in flight writes nothing to the transcript until it
/// returns, so a compile on a loaded machine reads as a child that stopped;
/// the parent reads this field to tell it from one that did (t-12076).
pub const LIST_RUNNING: &str = "running";

/// The child's channel file inside its directory — the discovery record
/// (address, token, session id) copied where the parent can find it without
/// knowing the child's pid.
pub const CHANNEL_FILE: &str = "channel.addr";

/// Where the child's own session transcript is — one line, its path — written
/// into its directory when the child starts. A pane child writes no progress
/// into its manifest; the parent reads its work (tool calls, the call running
/// now, when it last wrote) from that transcript (t-11354).
pub const TRANSCRIPT_FILE: &str = "transcript.path";

/// The transcript a pane child named in its `directory`, if it has named one.
#[must_use]
pub fn named_transcript(directory: &Path) -> Option<PathBuf> {
    let named = std::fs::read_to_string(directory.join(TRANSCRIPT_FILE)).ok()?;
    let named = named.trim();
    (!named.is_empty()).then(|| PathBuf::from(named))
}

/// What a child's turn is being held open for, as its `session.list` says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChildStanding {
    /// Questions to a person standing open — permission prompts and questions
    /// it asked.
    pub asking: u64,
    /// Tool calls running now. A call in flight writes nothing to the
    /// transcript until it returns.
    pub running: u64,
}

impl ChildStanding {
    /// Whether the child is doing something a quiet clock must not count
    /// against it: waiting for a person's answer or for a tool's result.
    #[must_use]
    pub const fn is_occupied(self) -> bool {
        self.asking > 0 || self.running > 0
    }
}

/// Whether the child in `directory` is waiting on a person or running a tool
/// call now, by its channel. A child with no channel yet, or one that does not
/// answer, is not occupied with anything.
fn is_occupied(directory: &Path, timeout: Duration) -> bool {
    ChannelCoordinates::read(&directory.join(CHANNEL_FILE))
        .ok()
        .and_then(|coordinates| coordinates.standing(timeout))
        .is_some_and(ChildStanding::is_occupied)
}

/// What the parent compares to see a child's work move: its transcript's
/// size and write time. Only a CHANGE counts, and it is timed on the parent's
/// own monotonic clock — a write time read as an age would call a child idle
/// for the hours a laptop lid was shut.
fn transcript_stamp(directory: &Path) -> Option<(PathBuf, u64, std::time::SystemTime)> {
    let transcript = named_transcript(directory)?;
    let metadata = std::fs::metadata(&transcript).ok()?;
    Some((transcript, metadata.len(), metadata.modified().ok()?))
}

/// The id every one-shot call on a fresh connection uses: one request per
/// connection, so there is nothing to tell apart.
const REQUEST_ID: u64 = 1;

/// Where one events channel answers: the three lines of a discovery file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelCoordinates {
    pub addr: String,
    pub token: Option<String>,
    pub session_id: String,
}

/// Why a channel call did not get an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelCallError {
    /// No process answered at the address (or the file is gone).
    Unreachable(String),
    /// The other side answered with a JSON-RPC error.
    Rpc { code: i64, message: String },
    /// The other side answered something that is not a response.
    Protocol(String),
}

impl std::fmt::Display for ChannelCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(why) => write!(f, "channel unreachable: {why}"),
            Self::Rpc { code, message } => write!(f, "channel refused ({code}): {message}"),
            Self::Protocol(why) => write!(f, "channel answered nonsense: {why}"),
        }
    }
}

impl ChannelCoordinates {
    /// Read a discovery file: address, token (may be blank), session id.
    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let mut lines = text.lines().map(str::trim);
        let addr = lines
            .next()
            .filter(|line| !line.is_empty())
            .ok_or_else(|| format!("{}: no address line", path.display()))?
            .to_string();
        let token = lines
            .next()
            .filter(|line| !line.is_empty())
            .map(str::to_string);
        let session_id = lines.next().unwrap_or_default().to_string();
        Ok(Self {
            addr,
            token,
            session_id,
        })
    }

    /// Write the three lines atomically, readable by this user only.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let mut text = format!("{}\n", self.addr);
        text.push_str(self.token.as_deref().unwrap_or_default());
        text.push('\n');
        text.push_str(&self.session_id);
        text.push('\n');
        // The token is a key to the child's channel: the file is born
        // owner-only (its temporary file is created 0600 before a byte is
        // written), never widened to the umask until a later chmod.
        let directory = path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(directory)?;
        let name = path.file_name().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "channel file path has no file name")
        })?;
        crate::secure_fs::write_atomic_owner_only_with(
            directory,
            Path::new(name),
            text.as_bytes(),
            crate::secure_fs::Durability::Published,
        )
    }

    /// One JSON-RPC call over a fresh TCP connection, blocking, bounded by
    /// `timeout` for the connect and for each read. Frames the other side
    /// streams (lines without `jsonrpc`) are skipped until the response with
    /// our id arrives.
    pub fn call(
        &self,
        method: &str,
        params: serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value, ChannelCallError> {
        use std::io::{BufRead as _, Write as _};

        let address: std::net::SocketAddr = self
            .addr
            .parse()
            .map_err(|error| ChannelCallError::Unreachable(format!("{}: {error}", self.addr)))?;
        let mut stream = std::net::TcpStream::connect_timeout(&address, timeout)
            .map_err(|error| ChannelCallError::Unreachable(error.to_string()))?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        let _ = stream.set_nodelay(true);
        let mut request = serde_json::json!({
            "jsonrpc": "2.0",
            "id": REQUEST_ID,
            "method": method,
        });
        request["params"] = params;
        if let Some(token) = self.token.as_deref() {
            request["token"] = serde_json::Value::String(token.to_string());
        }
        let mut line = request.to_string();
        line.push('\n');
        stream
            .write_all(line.as_bytes())
            .map_err(|error| ChannelCallError::Unreachable(error.to_string()))?;
        let mut reader = std::io::BufReader::new(stream);
        let mut answer = String::new();
        loop {
            answer.clear();
            let read = reader
                .read_line(&mut answer)
                .map_err(|error| ChannelCallError::Unreachable(error.to_string()))?;
            if read == 0 {
                return Err(ChannelCallError::Protocol(
                    "the connection closed before a response".to_string(),
                ));
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(answer.trim()) else {
                return Err(ChannelCallError::Protocol(answer.trim().to_string()));
            };
            if value.get("jsonrpc").is_none() || value.get("id").and_then(serde_json::Value::as_u64) != Some(REQUEST_ID) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Err(ChannelCallError::Rpc {
                    code: error.get("code").and_then(serde_json::Value::as_i64).unwrap_or_default(),
                    message: error
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                });
            }
            return Ok(value.get("result").cloned().unwrap_or(serde_json::Value::Null));
        }
    }

    /// What the child holds its turn open for, by its `session.list` answer:
    /// the questions to a person it has open ([`LIST_ASKING`]) and the tool
    /// calls it is running ([`LIST_RUNNING`]). None when nobody answered or
    /// the answer does not say how many questions stand — a child from before
    /// the field; a child from before `running` has no call to report.
    #[must_use]
    pub fn standing(&self, timeout: Duration) -> Option<ChildStanding> {
        let listed = self.call(channel_method::LIST, serde_json::json!({}), timeout).ok()?;
        let entry = listed.get(0)?;
        Some(ChildStanding {
            asking: entry.get(LIST_ASKING)?.as_u64()?,
            running: entry.get(LIST_RUNNING).and_then(serde_json::Value::as_u64).unwrap_or(0),
        })
    }

    /// Does a process still answer here? Any answer — even a refusal — is a
    /// live process; only "nobody there" is death.
    #[must_use]
    pub fn alive(&self, timeout: Duration) -> bool {
        !matches!(
            self.call(channel_method::LIST, serde_json::json!({}), timeout),
            Err(ChannelCallError::Unreachable(_))
        )
    }
}

/// Is the parent still there, judged by its discovery file?
///
/// Gone file = the parent left cleanly (its exit guard removes it). File
/// present but nobody answering = the parent was killed. Both are "lost".
#[must_use]
pub fn parent_channel_alive(discovery: &Path, timeout: Duration) -> bool {
    ChannelCoordinates::read(discovery).is_ok_and(|coordinates| coordinates.alive(timeout))
}

/// This process's own discovery file, for the briefs it writes.
///
/// Declared by the host once its channel is open — the same shape as
/// [`declare_on_screen`], and for the same reason: the spawn that writes a
/// brief runs on a worker thread with no front-end to ask.
static PARENT_CHANNEL: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

/// Say where this process's events channel can be found.
pub fn declare_parent_channel(discovery: Option<PathBuf>) {
    if let Ok(mut held) = PARENT_CHANNEL.write() {
        *held = discovery;
    }
}

/// The discovery file this process declared, if any.
#[must_use]
pub fn parent_channel() -> Option<PathBuf> {
    PARENT_CHANNEL.read().ok().and_then(|held| held.clone())
}

/* ---- receipts ---- */

/// What a `SendMessage` to a child actually achieved (contract 2 of t-2513).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SteerReceipt {
    /// The child READ it in the turn that is running.
    Consumed,
    /// The child is alive and the message sits in front of its next turn.
    Queued,
    /// There is no child to read it — gone, or its door is shut.
    Rejected,
}

impl SteerReceipt {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Consumed => "consumed",
            Self::Queued => "queued",
            Self::Rejected => "rejected",
        }
    }

    /// The old boolean, kept for readers that only knew it.
    #[must_use]
    pub const fn delivered(self) -> bool {
        !matches!(self, Self::Rejected)
    }
}

/// One steer's receipt with its reason and, when it landed in a running turn,
/// which turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteerOutcome {
    pub receipt: SteerReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(rename = "turnId", default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<u64>,
}

impl SteerOutcome {
    #[must_use]
    pub fn consumed(turn_id: Option<u64>) -> Self {
        Self {
            receipt: SteerReceipt::Consumed,
            reason: None,
            turn_id,
        }
    }

    #[must_use]
    pub fn queued() -> Self {
        Self {
            receipt: SteerReceipt::Queued,
            reason: None,
            turn_id: None,
        }
    }

    #[must_use]
    pub fn rejected(reason: impl Into<String>) -> Self {
        Self {
            receipt: SteerReceipt::Rejected,
            reason: Some(reason.into()),
            turn_id: None,
        }
    }

    #[must_use]
    pub const fn delivered(&self) -> bool {
        self.receipt.delivered()
    }
}

/// The last receipt an agent's manifest remembers (`lastReceipt`): what the
/// most recent `SendMessage` to it came to, and when. The `subagents` frame
/// and the hook reporter carry it so a window can say "queued since …" beside
/// a helper instead of only "running".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteerReceiptRecord {
    pub receipt: SteerReceipt,
    /// Epoch seconds when the receipt was written.
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(rename = "turnId", default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<u64>,
}

impl SteerReceiptRecord {
    /// Stamp an outcome with the clock.
    #[must_use]
    pub fn now(outcome: &SteerOutcome) -> Self {
        Self {
            receipt: outcome.receipt,
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
            reason: outcome.reason.clone(),
            turn_id: outcome.turn_id,
        }
    }
}

/// Send one steer to a child over its channel and read the receipt off the
/// answer: a `turn_id` means it landed in a running turn (`consumed`), none
/// means the child was idle and opened its next turn with it (`queued`).
/// A connection nobody answers, or a door the child keeps shut, is
/// `rejected` with the reason.
#[must_use]
pub fn steer_over_channel(
    channel_file: &Path,
    text: &str,
    timeout: Duration,
) -> SteerOutcome {
    let coordinates = match ChannelCoordinates::read(channel_file) {
        Ok(coordinates) => coordinates,
        Err(why) => return SteerOutcome::rejected(format!("the child's channel file is gone: {why}")),
    };
    match coordinates.call(
        channel_method::STEER,
        serde_json::json!({ "id": coordinates.session_id, "text": text }),
        timeout,
    ) {
        Ok(answer) => match answer.get("turn_id").and_then(serde_json::Value::as_u64) {
            Some(turn_id) => SteerOutcome::consumed(Some(turn_id)),
            None => SteerOutcome::queued(),
        },
        Err(error) => SteerOutcome::rejected(error.to_string()),
    }
}

/// How a child's one turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Exit {
    Ok,
    Error,
    Cancelled,
    /// The child left for good (`result-final.json`); `reason` says why.
    Closed,
}

/// Why a child closed — the `reason` of its `result-final.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    /// The parent's channel stayed gone past `parent_liveness_grace`.
    ParentLost,
    /// Nobody spoke to the child for `idle_budget`.
    IdleBudget,
    /// The parent asked (`teammate.close`).
    ClosedByParent,
    /// A person at the child's keyboard left it (Esc twice, Ctrl-D).
    UserExit,
    /// A fan-out lane whose answer the parent read. The lanes of one
    /// `SpawnMultiAgent` are consumed together in one summary and nothing
    /// more is asked of any of them, so the parent releases the pane the
    /// moment the answer is in its hands (2026-09-07).
    LaneDone,
    /// A teammate (a lone `Agent`) whose answer is on the parent's manifest.
    /// Its pane used to stand idle for `idle_budget` waiting for a next word
    /// that mostly never came, and the window kept every finished one beside
    /// the working ones ("agent가 done 상태여도 창을 걷어 내지 않고 화면에
    /// 계속 표시됨", t-11753). A later `SendMessage` re-cuts a pane on the
    /// same transcript (`resume_pane_job`), so releasing it loses nothing.
    Delivered,
}

impl CloseReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ParentLost => "parent_lost",
            Self::IdleBudget => "idle_budget",
            Self::ClosedByParent => "closed_by_parent",
            Self::UserExit => "user_exit",
            Self::LaneDone => "lane_done",
            Self::Delivered => "delivered",
        }
    }

    /// Whether this word only RELEASES a pane whose answer the parent already
    /// holds — the two it says after reading a result — rather than ending
    /// work. A release never cancels a turn: the parent may already have
    /// steered the pane's next one.
    #[must_use]
    pub const fn is_release(self) -> bool {
        matches!(self, Self::LaneDone | Self::Delivered)
    }

    /// Whether a pane asked to close for this reason stays: a release, to a
    /// pane a person has pressed a key in. The person is reading or writing
    /// there; the answer is already the parent's, and the idle budget and the
    /// person's own exit still end the pane.
    #[must_use]
    pub const fn keeps_standing(self, attended: bool) -> bool {
        attended && self.is_release()
    }
}

/// What the child hands back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(rename = "outputTokens", default)]
    pub output_tokens: u64,
    #[serde(rename = "toolCalls", default)]
    pub tool_calls: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeammateResult {
    pub version: u32,
    #[serde(rename = "agentId")]
    pub agent_id: String,
    pub exit: Exit,
    #[serde(rename = "finalMessage", default)]
    pub final_message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub usage: Usage,
    /// The child's own transcript, so a parent that got nothing can still say
    /// where to look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<PathBuf>,
    /// Why a `Closed` child left. Absent on every per-turn result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<CloseReason>,
    /// Which turn this result answers, counted from the brief's `first_turn`.
    /// Absent on a v1 child's result, which only ever had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u32>,
}

/// The brief's filename inside a child's directory.
pub const BRIEF_FILE: &str = "brief.json";
/// The first turn's result. Later turns are `result-<n>.json`
/// ([`result_file_for_turn`]).
pub const RESULT_FILE: &str = "result.json";
/// The last file a child writes: `exit: closed` and why.
pub const RESULT_FINAL_FILE: &str = "result-final.json";
/// What a parent leaves in a child's directory when it gives up waiting for the
/// child's pane (t-19898): tmux never answered the split, and a pane the server
/// opens late must not start work that nobody waits for. The child looks for it
/// before it reads its brief, so it leaves without a model request. A brief
/// written afterwards ([`Brief::write`]) takes it away again.
pub const SPLIT_GIVEN_UP_FILE: &str = "split-given-up";

/// Whether the parent of the child in `directory` gave up its split
/// ([`SPLIT_GIVEN_UP_FILE`]).
#[must_use]
pub fn split_given_up(directory: &Path) -> bool {
    directory.join(SPLIT_GIVEN_UP_FILE).exists()
}

/// The result file of turn `turn`. Turn 1 keeps the v1 name so an old parent
/// waiting on `result.json` still hears its child's first answer.
#[must_use]
pub fn result_file_for_turn(turn: u32) -> String {
    if turn <= 1 {
        RESULT_FILE.to_string()
    } else {
        format!("result-{turn}.json")
    }
}

/// Write one JSON document so no reader ever sees half of it.
///
/// Temporary file in the SAME directory, then rename: a rename within one
/// filesystem is atomic, and a temporary elsewhere would degrade to a copy
/// across a device boundary — which is exactly the partial file this exists to
/// prevent.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(directory)?;
    let temporary = directory.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .map_or_else(|| "document".to_string(), |name| name
                .to_string_lossy()
                .into_owned()),
        std::process::id()
    ));
    std::fs::write(&temporary, bytes)?;
    match std::fs::rename(&temporary, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&temporary);
            Err(error)
        }
    }
}

impl Brief {
    /// Put this brief in `directory`, atomically.
    ///
    /// A brief written is a wish renewed: it takes away the note a parent left
    /// when it gave up an earlier split of this helper ([`SPLIT_GIVEN_UP_FILE`]),
    /// so that a pane cut again for it — a resume — does not leave on the strength
    /// of an attempt that is over.
    pub fn write(&self, directory: &Path) -> std::io::Result<PathBuf> {
        let _ = std::fs::remove_file(directory.join(SPLIT_GIVEN_UP_FILE));
        let path = directory.join(BRIEF_FILE);
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        write_atomic(&path, &bytes)?;
        Ok(path)
    }

    /// Read the brief a parent left in `directory`.
    ///
    /// A document from a generation this binary does not know is refused by
    /// name, because "the zo on PATH is older than the one that spawned it" is
    /// a sentence somebody can act on and "missing field" is not.
    pub fn read(directory: &Path) -> Result<Self, String> {
        let path = directory.join(BRIEF_FILE);
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let brief: Self = serde_json::from_str(&text)
            .map_err(|error| format!("{} is not a brief: {error}", path.display()))?;
        if !READABLE_VERSIONS.contains(&brief.version) {
            return Err(format!(
                "{} was written by a different zo (brief version {}, this one speaks {PROTOCOL_VERSION})",
                path.display(),
                brief.version
            ));
        }
        if brief.prompt.trim().is_empty() {
            return Err(format!("{} carries no prompt", path.display()));
        }
        Ok(brief)
    }
}

impl TeammateResult {
    #[must_use]
    pub fn new(agent_id: &str, exit: Exit) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            agent_id: agent_id.to_string(),
            exit,
            final_message: String::new(),
            error: None,
            usage: Usage::default(),
            transcript: None,
            reason: None,
            turn: None,
        }
    }

    /// The closing document: `exit: closed` and why.
    #[must_use]
    pub fn closed(agent_id: &str, reason: CloseReason) -> Self {
        let mut result = Self::new(agent_id, Exit::Closed);
        result.reason = Some(reason);
        result
    }

    /// Write this result under the file its own `turn` names — `result.json`
    /// for turn 1 and for a result that names no turn (a v1 child's).
    pub fn write(&self, directory: &Path) -> std::io::Result<PathBuf> {
        self.write_named(&directory.join(result_file_for_turn(self.turn.unwrap_or(1))))
    }

    /// Write the result of turn `turn` (`result.json`, then `result-<n>.json`).
    pub fn write_turn(&self, directory: &Path, turn: u32) -> std::io::Result<PathBuf> {
        let mut stamped = self.clone();
        stamped.turn = Some(turn.max(1));
        stamped.write_named(&directory.join(result_file_for_turn(turn)))
    }

    /// Write the closing document (`result-final.json`).
    pub fn write_final(&self, directory: &Path) -> std::io::Result<PathBuf> {
        self.write_named(&directory.join(RESULT_FINAL_FILE))
    }

    fn write_named(&self, path: &Path) -> std::io::Result<PathBuf> {
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        write_atomic(path, &bytes)?;
        Ok(path.to_path_buf())
    }

    /// The first turn's result a child left, or nothing at all.
    ///
    /// `None` for both "not there yet" and "there but unreadable": the parent
    /// keeps waiting either way, and a child that wrote nonsense is settled by
    /// the same deadline as a child that wrote nothing. The rename above is
    /// what makes a torn read impossible in the first place.
    #[must_use]
    pub fn read(directory: &Path) -> Option<Self> {
        Self::read_turn(directory, 1)
    }

    /// The result of turn `turn`, if the child has written it.
    #[must_use]
    pub fn read_turn(directory: &Path, turn: u32) -> Option<Self> {
        Self::read_named(&directory.join(result_file_for_turn(turn)))
    }

    /// The closing document, if the child has left.
    #[must_use]
    pub fn read_final(directory: &Path) -> Option<Self> {
        Self::read_named(&directory.join(RESULT_FINAL_FILE))
    }

    fn read_named(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        let result: Self = serde_json::from_str(&text).ok()?;
        READABLE_VERSIONS.contains(&result.version).then_some(result)
    }
}

/* ---- the multiplexer ---- */

/// The `tmux` this process reaches its panes through.
///
/// In a `ZeroCode` pane it is the window's fake one, found at the front of
/// `PATH` (`crates/zerocode-shell/src/agent_teams.rs`). Nothing here knows
/// that, and nothing should: the contract is tmux's own argv, which is what
/// makes a fake and a real one interchangeable — and what lets a test put a
/// three-line shell script in front of both.
#[derive(Debug, Clone)]
pub struct Tmux {
    program: std::ffi::OsString,
    /// How long a `split-window` is waited for: [`TMUX_SPLIT_BOUND`], but for
    /// a test that has to end one in milliseconds.
    split_bound: Duration,
}

impl Default for Tmux {
    fn default() -> Self {
        Self::on_path()
    }
}

impl Tmux {
    /// Whatever `PATH` answers for `tmux`, resolved at spawn time.
    #[must_use]
    pub fn on_path() -> Self {
        Self::at("tmux")
    }

    /// One named binary — a test's recorder, or a person's own tmux.
    #[must_use]
    pub fn at(program: impl Into<std::ffi::OsString>) -> Self {
        Self {
            program: program.into(),
            split_bound: TMUX_SPLIT_BOUND,
        }
    }

    /// The same tmux with its own bound on a split: the one number a test
    /// cannot afford at its production size (12 s).
    #[cfg(all(test, target_os = "macos"))]
    #[must_use]
    fn with_split_bound(mut self, bound: Duration) -> Self {
        self.split_bound = bound;
        self
    }

    /// What will actually be run. A bare `tmux` is resolved by `PATH` at spawn
    /// time, which is the whole point: the window's shim goes in front.
    #[must_use]
    pub fn program(&self) -> &std::ffi::OsStr {
        &self.program
    }

    /// Cut a pane and start a teammate in it. Answers the new pane's id — or
    /// the words of why there is none: tmux's own words for a refusal, a tmux
    /// that could not be run, or a split that was given up at
    /// [`TMUX_SPLIT_BOUND`] (t-19898). A split that fails after tmux may have
    /// taken it — refused, given up, or answered with no id — withdraws its
    /// helper ([`SPLIT_GIVEN_UP_FILE`]), and one given up or answered with no id
    /// also looks for the pane tmux may have cut and closes it, so that no helper
    /// runs without a waiter.
    pub fn split(&self, spec: &SplitSpec<'_>) -> Result<String, String> {
        split::split(self, spec)
    }

    /// End one pane. `false` when tmux refused — the pane may already be gone,
    /// which is the same outcome — or has not answered within
    /// [`PANE_KILL_WAIT`]; a `kill-pane` that slow is left to finish on its
    /// own, within [`TMUX_ASK_BOUND`] (t-18917).
    #[must_use]
    pub fn kill_pane(&self, pane: &str) -> bool {
        let ask = tmux_ask::Ask::start(&self.program, &["kill-pane", "-t", pane], false, None);
        let Some(said) = ask.answer_within(PANE_KILL_WAIT) else {
            ask.let_finish();
            return false;
        };
        matches!(said, Said::Yes(_))
    }

    /// Is this pane still one of the team's?
    ///
    /// The question a parent asks about a child that has written nothing: a
    /// pane that is gone with no `result.json` is a child that died, and
    /// waiting out the whole budget for it would hide that for an hour. Asked
    /// and waited for here, within [`TMUX_ASK_BOUND`] (t-18917); a wait on a
    /// clock that listens asks without waiting, and looks at the answer when
    /// it is in.
    #[must_use]
    pub fn pane_exists(&self, pane: &str) -> bool {
        self.ask_panes(None)
            .answer_within(TMUX_ASK_BOUND)
            .is_none_or(|said| stands(&said, pane))
    }

    /// Ask which panes stand, on a thread of its own: `wake` ends the asking
    /// wait's rest once tmux has answered.
    fn ask_panes(&self, wake: Option<child_watch::Waker>) -> tmux_ask::Ask {
        tmux_ask::Ask::start(&self.program, &["list-panes", "-F", "#{pane_id}"], true, wake)
    }
}

/// Whether what tmux said leaves `pane` standing. A tmux that could not be
/// asked, or said nothing in time, is not evidence the pane died, and treating
/// it as such would end a child that is still working.
fn stands(said: &Said, pane: &str) -> bool {
    match said {
        Said::Yes(listed) => listed.lines().any(|line| line.trim() == pane),
        Said::No | Said::Nothing => true,
    }
}

/// The environment pair a split hands its pane: which helper the pane is.
///
/// The value is the manifest's `agent_id`. The window reads the pair off the
/// `split-window` argv (`zerocode_core::agent_teams::plan`) and never from
/// the pane's environment — a child pane does not inherit the parent's
/// environment, and the fold has to be known the moment the pane is cut.
pub const ZO_AGENT_ID_VAR: &str = "ZO_AGENT_ID";

/// One split, before it is words.
#[derive(Debug, Clone)]
pub struct SplitSpec<'a> {
    /// The child's directory — where its brief already is, and where its
    /// result will be.
    pub directory: &'a Path,
    /// The child's identity — the manifest's `agent_id`, the same word the
    /// `SubagentStart` hook already carries. Ridden on the split as
    /// `-e ZO_AGENT_ID=<id>` so the window can fold the helper row the hook
    /// stood and the pane row the split stands into ONE row (t-3024).
    pub agent_id: &'a str,
    /// The zo to run. [`teammate_program`] is what production passes.
    pub program: &'a str,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    /// Which child of one message's wave this is.
    pub wave_index: usize,
    /// A transcript the child continues instead of starting fresh — the
    /// re-cut pane of a resumed child. Also in the brief; on the command line
    /// so a person reading the pane's argv can see it is a continuation.
    pub resume_transcript: Option<&'a Path>,
}

/// The words one split is.
///
/// `-h` for the first child and `-v` for the rest is Claude's measured shape,
/// and the window redirects it into the column beside the leader
/// (`resolve_split_target`): the leader is divided ONCE and the helpers stack.
/// `-d` keeps the keyboard where it is — a pane that steals focus mid-sentence
/// is the one thing an orchestration must not do. `-P -F #{pane_id}` is how
/// the id comes back, and the id is the only handle a cancelled turn has.
/// `-e ZO_AGENT_ID=<id>` is tmux's own way of handing a new pane an
/// environment pair, and it is how the window learns WHICH helper this pane
/// is: the same id the `SubagentStart` hook named, so the sidebar draws the
/// helper once instead of a hook row beside a pane row (t-3024).
/// `--` because everything after it is zo's command line, not tmux's.
#[must_use]
pub fn split_argv(spec: &SplitSpec<'_>) -> Vec<String> {
    let mut argv = vec![
        "split-window".to_string(),
        if spec.wave_index == 0 { "-h" } else { "-v" }.to_string(),
        "-d".to_string(),
        "-P".to_string(),
        "-F".to_string(),
        "#{pane_id}".to_string(),
        "-e".to_string(),
        format!("{ZO_AGENT_ID_VAR}={}", spec.agent_id),
        "--".to_string(),
        spec.program.to_string(),
        "--teammate".to_string(),
        spec.directory.to_string_lossy().into_owned(),
    ];
    if let Some(model) = spec.model.map(str::trim).filter(|one| !one.is_empty()) {
        argv.push("--model".to_string());
        argv.push(model.to_string());
    }
    if let Some(effort) = spec.effort.map(str::trim).filter(|one| !one.is_empty()) {
        argv.push("--effort".to_string());
        argv.push(effort.to_string());
    }
    if let Some(transcript) = spec.resume_transcript {
        argv.push("--resume-transcript".to_string());
        argv.push(transcript.to_string_lossy().into_owned());
    }
    argv
}

/// Which zo a teammate pane runs.
///
/// This process's own binary, because a child that is a DIFFERENT zo than its
/// parent would read a brief in a protocol it may not speak — an upgrade that
/// replaced `zo` on `PATH` mid-session is exactly when that happens. A path
/// this window would have to re-split into words is refused back to the bare
/// name: the command crosses to the window as ONE STRING, and a program with
/// a space in it would arrive as two.
#[must_use]
pub fn teammate_program() -> String {
    std::env::current_exe()
        .ok()
        .map(|path| path.to_string_lossy().into_owned())
        .filter(|path| {
            !path.is_empty()
                && !path.chars().any(char::is_whitespace)
                && !path.contains([';', '&', '|', '<', '>', '`', '"', '\''])
        })
        .unwrap_or_else(|| "zo".to_string())
}

/// How a child's pane ended, from the parent's side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneOutcome {
    /// The child wrote a result.
    Finished(Box<TeammateResult>),
    /// The pane is gone and nothing was written — the child died.
    Vanished,
    /// The parent's turn was cancelled and the pane was ended.
    Cancelled,
    /// The budget ran out with the pane still standing.
    TimedOut,
    /// The child wrote `result-final.json` instead of this turn's result: it
    /// left (parent lost, idle budget, closed) before answering.
    Closed(Box<TeammateResult>),
}

/// How often the parent looks for `result.json` when it cannot listen for it.
///
/// A `stat` every quarter second for a job measured in minutes is what a wait
/// without a watch ([`WaitClock::listens`]) does — no process is spawned by it,
/// which is the cost the wait used to pay in tmux asks. A wait that does listen
/// rests up to [`LOOK_EVERY`] between looks and is woken by the child itself.
pub const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// The longest a watched wait rests between two looks at what only time
/// changes: the caller's cancel flag, the budget and the child's transcript.
/// It is also how long an `Esc` may wait for the pane to be ended. The rest
/// ends at the session's next beat (`helper_activity::until_next_beat`), so the
/// waits of several helpers wake the process together.
pub const LOOK_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// A watched wait reads the result files at least this often even when its
/// watch said nothing, so a rename the kernel did not report — a watch that was
/// overrun, a directory that was swapped — is still heard within it.
pub const SAFETY_READ_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// How often tmux is asked whether the pane still stands when no channel is
/// held to its child: booting, an older child, a platform with no watch.
pub const PANE_ASK_BARE: std::time::Duration = std::time::Duration::from_secs(5);

/// How often tmux is asked while a channel is held. The channel ending says
/// the child's process is gone, so this is only a check that the watch is not
/// fooling itself: a connection that reached something else, a shim whose
/// table lost the pane while the process lives.
pub const PANE_ASK_HELD: std::time::Duration = std::time::Duration::from_secs(60);

/// A wait that has lasted this long holds a connection to the child's channel.
/// Keep this short so fast-crashing teammates still attach a socket death-watch.
pub const HOLD_AFTER: std::time::Duration = std::time::Duration::from_millis(200);

/// The longest one tmux call — `list-panes`, `kill-pane` — is waited for or
/// left running (t-18917). A call runs on a thread of its own and the wait
/// looks at it between its other looks, so a slow tmux delays nothing but its
/// own answer; past this the call is ended, and the pane is taken as standing,
/// as a tmux that cannot be asked always was. A first exec of a tmux took 1 to
/// 3.4 s under parallel tests (`reports/t-17057`); a hung server never answers.
pub const TMUX_ASK_BOUND: std::time::Duration = std::time::Duration::from_secs(3);

/// How long the end of a wait — a cancel, a limit — waits for tmux to end the
/// pane. A `kill-pane` that has not answered by then finishes on its own within
/// [`TMUX_ASK_BOUND`], so a slow tmux delays the wait's end by this much at
/// most, and a quick one — a few milliseconds — not at all.
pub const PANE_KILL_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// The longest one `split-window` is waited for (t-19898). More than
/// [`TMUX_ASK_BOUND`], because a split is more than a question: besides a first
/// exec of the tmux it is, in the window, a pane the window opens before it
/// answers (`crates/zerocode-shell/src/agent_teams.rs`, `run`).
///
/// Two numbers of the window's bound it, in this order, and zo-ide cannot see
/// either — the dependency runs the other way — so they are written here:
///
/// - `TEAM_DEADLINE`, 10 s (`crates/zerocode-hookd/src/lib.rs:437`): after it the
///   window answers a refusal that says why. This bound is above it, so that
///   sentence reaches the agent before ours does, and a split the window would
///   still have answered is never ended.
/// - `SHIM_DEADLINE_SECONDS`, 15 (`crates/zerocode-core/src/agent_teams.rs:1266`):
///   the window's `tmux` hangs up on the window then. This bound is below it, so
///   it is the one that ends a `tmux` of a person's own that hangs, and ends a
///   shim that does not reach `curl` at all.
pub const TMUX_SPLIT_BOUND: std::time::Duration = std::time::Duration::from_secs(12);

/// The cadences of one wait. A test hands in its own so that what takes
/// seconds in production takes milliseconds there.
#[derive(Debug, Clone, Copy)]
struct Cadence {
    look_every: Duration,
    safety_read_every: Duration,
    pane_ask_bare: Duration,
    pane_ask_held: Duration,
    hold_after: Duration,
}

impl Cadence {
    const STANDARD: Self = Self {
        look_every: LOOK_EVERY,
        safety_read_every: SAFETY_READ_EVERY,
        pane_ask_bare: PANE_ASK_BARE,
        pane_ask_held: PANE_ASK_HELD,
        hold_after: HOLD_AFTER,
    };
}

/// The time a wait for a child reads, and the rest it takes between looks.
///
/// The live wait reads the monotonic clock and sleeps — on a watch of the
/// child's directory and channel when it can ([`Self::listens`]); a test hands
/// in a clock whose rest moves time on by as much as it likes, so an hour of
/// waiting is sixty looks rather than an hour.
pub trait WaitClock {
    fn now(&self) -> std::time::Instant;
    fn rest(&self, interval: std::time::Duration);

    /// Whether a rest of this clock can end early on what the child does, so
    /// that the wait may watch the child's directory and channel instead of
    /// looking at them. True of the live clock; false of a stepped one, whose
    /// rests are moves of a pretended time.
    fn listens(&self) -> bool {
        false
    }

    /// Rest up to `interval`, ending early when `watch` learns something. A
    /// clock that does not listen rests the whole interval and says it cannot
    /// tell what happened, which makes the wait look at everything.
    fn rest_on(&self, _watch: Option<&mut ChildWatch>, interval: std::time::Duration) -> Woken {
        self.rest(interval);
        Woken::UNKNOWN
    }
}

/// [`WaitClock`] on the process's own monotonic clock.
pub struct SystemWaitClock;

impl WaitClock for SystemWaitClock {
    fn now(&self) -> std::time::Instant {
        std::time::Instant::now()
    }

    fn rest(&self, interval: std::time::Duration) {
        std::thread::sleep(interval);
    }

    fn listens(&self) -> bool {
        true
    }

    fn rest_on(&self, watch: Option<&mut ChildWatch>, interval: std::time::Duration) -> Woken {
        if let Some(watch) = watch {
            watch.wait(interval)
        } else {
            self.rest(interval);
            Woken::UNKNOWN
        }
    }
}

/// Wait for one child, ending its pane if the parent's turn is cancelled.
///
/// Every exit checks for a result FIRST. A child that wrote its answer in the
/// same instant its pane closed — which is exactly what a well-behaved child
/// does, since it writes and then exits — must be read as finished, not as a
/// death or a cancellation.
pub fn wait_for_result(
    tmux: &Tmux,
    directory: &Path,
    pane: &str,
    budget: PaneBudget,
    cancelled: &dyn Fn() -> bool,
) -> PaneOutcome {
    wait_for_turn_result(tmux, directory, pane, 1, budget, cancelled, &|| {})
}

/// [`wait_for_result`] for turn `turn` of a child that stays alive between
/// turns.
///
/// `close` is what the parent does INSTEAD of `kill-pane` first when its turn
/// is cancelled or the budget runs out: the polite road, `session.cancel_turn`
/// and then `teammate.close` over the child's channel. The pane is still
/// killed after it, so a child that ignored the door is not left standing.
///
/// A [`PaneBudget::Quiet`] budget is counted from the last time the child's
/// transcript was seen to change or the child was seen waiting on a person or
/// running a tool call, or from the start of the wait before any of them — a
/// transcript left from an earlier turn is not progress.
#[allow(clippy::too_many_arguments)] // one wait, one table of ways it ends
pub fn wait_for_turn_result(
    tmux: &Tmux,
    directory: &Path,
    pane: &str,
    turn: u32,
    budget: PaneBudget,
    cancelled: &dyn Fn() -> bool,
    close: &dyn Fn(),
) -> PaneOutcome {
    wait_for_turn_result_on(&SystemWaitClock, tmux, directory, pane, turn, budget, cancelled, close)
}

/// [`wait_for_turn_result`] on a clock of the caller's.
///
/// Where the clock listens ([`WaitClock::listens`]) the wait rests on a watch
/// of the child's directory and channel and looks at the result files when the
/// watch says they may have changed (and every [`SAFETY_READ_EVERY`] besides);
/// tmux is asked once at the start and then only when the child's channel ends
/// or, with none held, every [`PANE_ASK_BARE`]. Without a watch it looks at
/// everything at every look, as it always did, but asks tmux no oftener than
/// that. No ask of tmux holds the wait past [`TMUX_ASK_BOUND`]: each runs on a
/// thread of its own, which a wait on a clock that listens does not wait for,
/// and the end's `kill-pane` is waited for [`PANE_KILL_WAIT`] at most
/// (t-18917).
#[allow(clippy::too_many_arguments)] // one wait, one table of ways it ends
pub fn wait_for_turn_result_on(
    clock: &dyn WaitClock,
    tmux: &Tmux,
    directory: &Path,
    pane: &str,
    turn: u32,
    budget: PaneBudget,
    cancelled: &dyn Fn() -> bool,
    close: &dyn Fn(),
) -> PaneOutcome {
    wait_with_cadence(clock, tmux, directory, pane, turn, budget, cancelled, close, Cadence::STANDARD)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)] // one wait, one table of ways it ends
fn wait_with_cadence(
    clock: &dyn WaitClock,
    tmux: &Tmux,
    directory: &Path,
    pane: &str,
    turn: u32,
    budget: PaneBudget,
    cancelled: &dyn Fn() -> bool,
    close: &dyn Fn(),
    cadence: Cadence,
) -> PaneOutcome {
    let started = clock.now();
    let mut seen = transcript_stamp(directory);
    let mut progressed = started;
    let mut asked = started;
    // Armed before the first read, so an answer that lands after it is an event
    // waiting for the first rest and not one that was missed between the two.
    let mut watch = clock.listens().then(|| ChildWatch::open(directory)).flatten();
    let mut woken = Woken::UNKNOWN;
    let mut read_at: Option<std::time::Instant> = None;
    let mut pane_asked_at: Option<std::time::Instant> = None;
    let mut channel_tried_at: Option<std::time::Instant> = None;
    let mut channel_closed_at: Option<std::time::Instant> = None;
    // The pane question out on a thread of its own. Dropped with the wait, a
    // question still out ends its tmux.
    let mut asking: Option<tmux_ask::Ask> = None;
    let waker = watch.as_ref().map(ChildWatch::waker);
    let answered = || {
        TeammateResult::read_turn(directory, turn)
            .map(|result| PaneOutcome::Finished(Box::new(result)))
            .or_else(|| TeammateResult::read_final(directory).map(|result| PaneOutcome::Closed(Box::new(result))))
    };
    loop {
        let now = clock.now();
        // A watched wait reads the files when the watch says they may have
        // changed; one with none, or one whose watch cannot say, reads them at
        // every look.
        let read_due = watch.is_none()
            || woken.directory
            || woken.channel_closed
            || read_at.is_none_or(|at| now.duration_since(at) >= cadence.safety_read_every);
        if read_due {
            read_at = Some(now);
            if let Some(outcome) = answered() {
                return outcome;
            }
        }
        if cancelled() {
            // The door first, then the pane. A pane that is already gone
            // answers `false`, which is the same outcome as one this ended. A
            // question still out is moot, and its tmux goes first.
            close();
            drop(asking.take());
            let _ = tmux.kill_pane(pane);
            return answered().unwrap_or(PaneOutcome::Cancelled);
        }
        let quiet_for = match budget {
            PaneBudget::Wall(_) => Duration::ZERO,
            PaneBudget::Quiet { ask_every, ask_timeout, .. } => {
                let stamp = transcript_stamp(directory);
                if stamp.is_some() && stamp != seen {
                    seen = stamp;
                    progressed = now;
                } else if now.duration_since(progressed.max(asked)) >= ask_every {
                    // Asked only of a child quiet for a while, and at most
                    // once an interval: a writing child is not asked at all.
                    // One that is waiting on a person or running a tool call
                    // is working, and its quiet clock starts over.
                    asked = now;
                    if is_occupied(directory, ask_timeout) {
                        progressed = now;
                    }
                }
                now.duration_since(progressed)
            }
        };
        let ran = now.duration_since(started);
        if budget.rule().reached(ran, quiet_for) {
            close();
            drop(asking.take());
            let _ = tmux.kill_pane(pane);
            return answered().unwrap_or(PaneOutcome::TimedOut);
        }
        // Whether the pane still stands is asked at the start (the id just came
        // from `split-window`), when the child's channel ended, and otherwise
        // only now and then — a process spawn at every look was four a second
        // for each child. With the channel held, its ending is what says the
        // child is gone. A wait on a clock that listens asks without waiting
        // and reads the answer at a later look, and asks nothing more while a
        // question is out — a spawn the system holds is one thread, not one
        // every few seconds; one on a clock that does not — a test's pretended
        // time, whose steps take no real time — waits for the answer where it
        // asks, within the same bound.
        let held = watch.as_ref().is_some_and(ChildWatch::holds_channel);
        if woken.channel_closed {
            channel_closed_at.get_or_insert(now);
            // What a question already out says may be from before the child
            // died: it is dropped, and its tmux with it, for one asked now —
            // the one question asked beside another.
            drop(asking.take());
        } else if held {
            channel_closed_at = None;
        }
        let post_close_recheck = Duration::from_millis(200);
        let every = if held {
            cadence.pane_ask_held
        } else if channel_closed_at.is_some() {
            post_close_recheck.min(cadence.pane_ask_bare)
        } else {
            cadence.pane_ask_bare
        };
        if let Some(said) = asking.as_ref().and_then(tmux_ask::Ask::heard) {
            asking = None;
            if !stands(&said, pane) {
                // The child may have written since the read above.
                return answered().unwrap_or(PaneOutcome::Vanished);
            }
        }
        if let Some(closed_at) = channel_closed_at {
            if !held && asking.is_none() && now.duration_since(closed_at) >= Duration::from_secs(3) {
                let channel_alive = ChannelCoordinates::read(&directory.join(CHANNEL_FILE))
                    .is_ok_and(|coordinates| coordinates.alive(Duration::from_millis(200)));
                if !channel_alive {
                    return answered().unwrap_or(PaneOutcome::Vanished);
                }
                channel_closed_at = None;
            }
        }
        if asking.is_none()
            && (woken.channel_closed || pane_asked_at.is_none_or(|at| now.duration_since(at) >= every))
        {
            pane_asked_at = Some(now);
            if clock.listens() {
                // Only the confirmation of a death wakes the wait when tmux
                // has answered. Any other answer is read at the next look,
                // which costs the wait no wake-up of its own.
                let wake_on_death = if woken.channel_closed || channel_closed_at.is_some() {
                    waker.clone()
                } else {
                    None
                };
                asking = Some(tmux.ask_panes(wake_on_death));
            } else if !tmux.pane_exists(pane) {
                // The child may have written between the read above and this ask.
                return answered().unwrap_or(PaneOutcome::Vanished);
            }
        }
        if let Some(watch) = watch.as_mut() {
            // The child boots after its pane is cut and names its channel then;
            // a channel file that changes (a child that came up again) is read
            // again, and one that has not appeared yet is looked for now and
            // then.
            let retry_due = channel_tried_at.is_none_or(|at| now.duration_since(at) >= cadence.pane_ask_bare);
            if woken.directory || (ran >= cadence.hold_after && !watch.holds_channel() && retry_due) {
                channel_tried_at = Some(now);
                if let Some(addr) = child_watch::channel_address(&directory.join(CHANNEL_FILE)) {
                    if watch.hold_channel(addr) {
                        channel_closed_at = None;
                    }
                }
            }
        }
        // A watched wait rests until the session's next beat (the turn of the
        // wall clock's second), so the waits of three helpers and the idle loop
        // wake the process once between them and not once each.
        let interval = if watch.is_some() {
            let mut rest = cadence
                .look_every
                .min(budget.rule().remaining(ran, quiet_for))
                .min(crate::helper_activity::until_next_beat());
            if channel_closed_at.is_some() {
                rest = rest.min(post_close_recheck);
            }
            rest.max(Duration::from_millis(1))
        } else {
            POLL_INTERVAL
        };
        woken = clock.rest_on(watch.as_mut(), interval);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        move |name: &str| {
            owned
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        }
    }

    /// The window's launch, as it really arrives.
    fn a_team() -> Vec<(&'static str, &'static str)> {
        vec![
            ("TMUX", "/tmp/zerocode-agent-teams/team-7,0,1"),
            ("TMUX_PANE", "%1"),
            ("ZEROCODE_AGENT_TEAM_ID", "team-7"),
            ("ZEROCODE_AGENT_TEAM_TOKEN", "s3cret"),
        ]
    }

    #[test]
    fn auto_splits_only_where_the_window_opened_a_team_and_a_person_can_watch() {
        let inside = TeamEvidence::read(env(&a_team()));
        assert_eq!(
            decide(ModeChoice::Auto, &inside, PaneBackend::Available, true, false),
            SubagentMode::Panes
        );
        // The same window, but the front-end is a contract with a program.
        assert_eq!(
            decide(ModeChoice::Auto, &inside, PaneBackend::Available, false, false),
            SubagentMode::Inline,
            "`--plain`/`--json` bytes are the answer; a child's pane is not"
        );
        // A bare terminal: no team, nothing to split.
        assert_eq!(
            decide(ModeChoice::Auto, &TeamEvidence::default(), PaneBackend::Available, true, false),
            SubagentMode::Inline
        );
        // The same full team on a platform with no pane backend (Windows):
        // the stand-in `tmux` cannot run there, so nothing is split.
        assert_eq!(
            decide(ModeChoice::Auto, &inside, PaneBackend::Absent, true, false),
            SubagentMode::Inline,
            "a pane was chosen where no pane can open"
        );
    }

    /// A teammate is a child: its helpers run inline whatever the team
    /// evidence, the screen, or even an explicit `panes` say — the pane tree is
    /// one level deep. Before this a teammate whose brief read as broad
    /// pre-analysed it into another pane teammate, which did the same
    /// (thirty-five panes in ninety seconds, 2026-09-07).
    #[test]
    fn a_teammate_process_never_cuts_panes() {
        let inside = TeamEvidence::read(env(&a_team()));
        assert_eq!(decide(ModeChoice::Auto, &inside, PaneBackend::Available, true, true), SubagentMode::Inline);
        assert_eq!(decide(ModeChoice::Panes, &inside, PaneBackend::Available, true, true), SubagentMode::Inline);
        // The root beside it keeps its answer.
        assert_eq!(decide(ModeChoice::Auto, &inside, PaneBackend::Available, true, false), SubagentMode::Panes);
    }

    #[test]
    fn every_coordinate_of_the_team_has_to_be_there() {
        // Each of the four alone is a DIFFERENT launch, and none of them can
        // cut a pane.
        for missing in [
            "TMUX",
            "TMUX_PANE",
            "ZEROCODE_AGENT_TEAM_ID",
            "ZEROCODE_AGENT_TEAM_TOKEN",
        ] {
            let partial: Vec<(&str, &str)> = a_team()
                .into_iter()
                .filter(|(key, _)| *key != missing)
                .collect();
            let evidence = TeamEvidence::read(env(&partial));
            assert_eq!(
                decide(ModeChoice::Auto, &evidence, PaneBackend::Available, true, false),
                SubagentMode::Inline,
                "a launch without {missing} still tried to split"
            );
        }
        // A real tmux somebody started zo inside is not our team.
        let real = TeamEvidence::read(env(&[("TMUX", "/tmp/tmux-501/default,90,0"), ("TMUX_PANE", "%3")]));
        assert_eq!(decide(ModeChoice::Auto, &real, PaneBackend::Available, true, false), SubagentMode::Inline);
        // The token may arrive as a path instead of a value.
        let by_file: Vec<(&str, &str)> = a_team()
            .into_iter()
            .filter(|(key, _)| *key != "ZEROCODE_AGENT_TEAM_TOKEN")
            .chain([("ZEROCODE_AGENT_TEAM_TOKEN_FILE", "/tmp/tok")])
            .collect();
        assert!(TeamEvidence::read(env(&by_file)).can_split());
        // And the window's own name for a pane answers when tmux's is absent.
        let ours: Vec<(&str, &str)> = a_team()
            .into_iter()
            .filter(|(key, _)| *key != "TMUX_PANE")
            .chain([("ZEROCODE_AGENT_TEAM_PANE", "%1")])
            .collect();
        assert!(TeamEvidence::read(env(&ours)).can_split());
    }

    /// The refusal this module exists to keep.
    #[test]
    fn a_pane_key_alone_is_never_evidence_of_a_team() {
        // Every shell this window opens carries one, agent or not. A mode
        // decided off it would try to split from a pane in a window that
        // opened no team, against a shim that is not on `PATH`.
        let bare = TeamEvidence::read(env(&[
            ("ZEROCODE_PANE_KEY", "pane-3"),
            ("ZEROCODE_HOOK_PORT", "51234"),
        ]));
        assert!(!bare.can_split());
        assert_eq!(decide(ModeChoice::Auto, &bare, PaneBackend::Available, true, false), SubagentMode::Inline);
    }

    #[test]
    fn what_a_person_said_beats_what_the_launch_looks_like() {
        let inside = TeamEvidence::read(env(&a_team()));
        assert_eq!(
            decide(ModeChoice::Inline, &inside, PaneBackend::Available, true, false),
            SubagentMode::Inline
        );
        // And the other way: asked for panes, they are what is attempted —
        // the failure to cut one is reported, not quietly turned inline.
        assert_eq!(
            decide(ModeChoice::Panes, &TeamEvidence::default(), PaneBackend::Available, false, false),
            SubagentMode::Panes
        );
    }

    /// Where the platform has no pane backend — Windows, which cannot run the
    /// window's `sh` stand-in for `tmux` — every launch runs its children
    /// inline, an explicit `panes` and a full team included; where it has
    /// one, the same launches keep their answers (t-98330).
    #[test]
    fn no_launch_cuts_a_pane_where_the_platform_has_no_pane_backend() {
        let inside = TeamEvidence::read(env(&a_team()));
        let bare = TeamEvidence::default();
        for (choice, team, on_screen, where_panes_open) in [
            (ModeChoice::Auto, &inside, true, SubagentMode::Panes),
            (ModeChoice::Panes, &inside, true, SubagentMode::Panes),
            (ModeChoice::Panes, &bare, false, SubagentMode::Panes),
            (ModeChoice::Inline, &inside, true, SubagentMode::Inline),
        ] {
            assert_eq!(
                decide(choice, team, PaneBackend::Available, on_screen, false),
                where_panes_open,
                "{choice:?} where panes open"
            );
            assert_eq!(
                decide(choice, team, PaneBackend::Absent, on_screen, false),
                SubagentMode::Inline,
                "{choice:?} where no pane can open"
            );
        }
        // The platform this binary was built for: unix runs the stand-in,
        // Windows does not, and the full team's answer follows.
        let here = if cfg!(unix) { SubagentMode::Panes } else { SubagentMode::Inline };
        assert_eq!(decide(ModeChoice::Auto, &inside, PaneBackend::HERE, true, false), here);
        assert_eq!(decide(ModeChoice::Panes, &inside, PaneBackend::HERE, true, false), here);
    }

    #[test]
    fn the_environment_beats_the_settings_file_and_nonsense_beats_nothing() {
        let home = tempfile::tempdir().expect("tempdir");
        let settings = home.path().join("settings.json");
        std::fs::write(&settings, br#"{"subagentMode": "inline"}"#).expect("write");
        assert_eq!(choice_from(None, &settings), ModeChoice::Inline);
        assert_eq!(
            choice_from(Some("panes"), &settings),
            ModeChoice::Panes
        );
        // An unreadable answer is no answer — the default stands rather than
        // a typo silently turning the feature off.
        assert_eq!(
            choice_from(Some("sideways"), &home.path().join("absent.json")),
            ModeChoice::Auto
        );
        std::fs::write(&settings, br#"{"subagentMode": 7}"#).expect("write");
        assert_eq!(choice_from(None, &settings), ModeChoice::Auto);
    }

    #[test]
    fn a_brief_and_a_result_survive_the_round_trip_and_a_stranger_does_not() {
        let directory = tempfile::tempdir().expect("tempdir");
        let brief = Brief {
            version: PROTOCOL_VERSION,
            agent_id: "agent-1".to_string(),
            prompt: "read the map and report".to_string(),
            description: "recon".to_string(),
            subagent_type: Some("Explore".to_string()),
            name: Some("recon-graph".to_string()),
            model: Some("claude-fable-5-1".to_string()),
            effort: Some("high".to_string()),
            permission_mode: Some("workspace-write".to_string()),
            cwd: Some(PathBuf::from("/tmp/tree")),
            parent_session: Some("session-9".to_string()),
            tool_call_id: Some("toolu_1".to_string()),
            wave_index: 1,
            ..Brief::default()
        };
        brief.write(directory.path()).expect("write brief");
        assert_eq!(Brief::read(directory.path()).expect("read brief"), brief);

        let mut result = TeammateResult::new("agent-1", Exit::Ok);
        result.final_message = "the map has three edges".to_string();
        result.usage = Usage {
            output_tokens: 812,
            tool_calls: 4,
        };
        result.transcript = Some(PathBuf::from("/tmp/agent-1.session.jsonl"));
        result.write(directory.path()).expect("write result");
        assert_eq!(
            TeammateResult::read(directory.path()).expect("read result"),
            result
        );

        // A document from another generation is refused by name, not
        // half-read: the zo that reads it may not be the one that wrote it.
        let stranger = directory.path().join(BRIEF_FILE);
        std::fs::write(&stranger, br#"{"version": 99, "agentId": "a", "prompt": "p"}"#)
            .expect("write");
        let refused = Brief::read(directory.path()).expect_err("a stranger was accepted");
        assert!(refused.contains("different zo"), "{refused}");
        std::fs::write(directory.path().join(RESULT_FILE), br#"{"version": 99}"#).expect("write");
        assert!(TeammateResult::read(directory.path()).is_none());
    }

    /// A harness with every field a custom role can carry.
    fn a_harness() -> ResolvedHarness {
        ResolvedHarness {
            inspection_shell: false,
            system_prompt: vec!["You are the reviewer.".to_string(), "Stop when done.".to_string()],
            allowed_tools: ["read_file", "grep_search", "mcp__ctx7__query"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            permission_mode: Some("read-only".to_string()),
            permission_rules: Some(PermissionRules {
                allow: vec!["read_file".to_string()],
                deny: vec!["bash(rm *)".to_string()],
                ask: Vec::new(),
                rules: vec!["bash(git *)=allow".to_string()],
            }),
            mcp: Some(McpRoute {
                tools: vec![McpTool {
                    name: "mcp__ctx7__query".to_string(),
                    description: Some("docs lookup".to_string()),
                    input_schema: serde_json::json!({"type": "object", "properties": {"q": {"type": "string"}}}),
                    required_permission: Some("prompt".to_string()),
                }],
                channel: Some(PathBuf::from("/tmp/zo-events-1.addr")),
                method: channel_method::MCP_CALL.to_string(),
            }),
            model: ModelSelection {
                requested: Some("fable".to_string()),
                effective: Some("claude-fable-5-1".to_string()),
            },
            effort: Some("high".to_string()),
            time_budget_ms: Some(60_000),
            schema: Some(serde_json::json!({"type": "object", "properties": {"b": {}, "a": {}}})),
            cwd: Some(PathBuf::from("/tmp/tree")),
            registry_locator: Some(PathBuf::from("/tmp/agents/registries/session-9.json")),
        }
    }

    /// Generation 2: the harness and the lifecycle fields ride the brief and
    /// come back as written.
    #[test]
    fn a_v2_brief_carries_the_harness_and_the_lifecycle_fields_round_trip() {
        let directory = tempfile::tempdir().expect("tempdir");
        let brief = Brief {
            version: PROTOCOL_VERSION,
            agent_id: "agent-2".to_string(),
            prompt: "review the patch".to_string(),
            harness: Some(a_harness()),
            registry_locator: Some(PathBuf::from("/tmp/agents/registries/session-9.json")),
            resume_transcript: Some(PathBuf::from("/tmp/sessions/agent-2.jsonl")),
            parent_channel: Some(PathBuf::from("/tmp/zo-events-1.addr")),
            idle_budget_ms: Some(120_000),
            first_turn: Some(3),
            ..Brief::default()
        };
        brief.write(directory.path()).expect("write brief");
        let read = Brief::read(directory.path()).expect("read brief");
        assert_eq!(read, brief);
        assert_eq!(read.harness_origin(), HarnessOrigin::Carried);
        assert_eq!(read.first_turn(), 3);
        // The document says its generation and spells the new keys as the
        // child reads them.
        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(directory.path().join(BRIEF_FILE)).unwrap()).unwrap();
        assert_eq!(raw["version"], 2);
        assert_eq!(raw["harness"]["systemPrompt"][0], "You are the reviewer.");
        assert_eq!(raw["harness"]["permissionRules"]["deny"][0], "bash(rm *)");
        assert_eq!(raw["harness"]["mcp"]["tools"][0]["name"], "mcp__ctx7__query");
        assert_eq!(raw["registryLocator"], "/tmp/agents/registries/session-9.json");
        assert_eq!(raw["parentChannel"], "/tmp/zo-events-1.addr");
        assert_eq!(raw["idleBudgetMs"], 120_000);
    }

    /// A brief from an OLD parent still reads, with the old meaning: the
    /// child derives its harness and says so.
    #[test]
    fn a_v1_brief_still_reads_and_reports_a_derived_harness() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            directory.path().join(BRIEF_FILE),
            br#"{"version": 1, "agentId": "agent-old", "prompt": "map the edges", "subagentType": "Explore"}"#,
        )
        .expect("write v1 brief");
        let brief = Brief::read(directory.path()).expect("a v1 brief reads");
        assert_eq!(brief.version, 1);
        assert!(brief.harness.is_none());
        assert_eq!(brief.harness_origin(), HarnessOrigin::Derived);
        assert_eq!(brief.first_turn(), 1);
        assert!(brief.parent_channel.is_none());
        // A carried harness whose source moved is said out loud.
        let stale = Brief {
            harness: Some(a_harness()),
            harness_stale: true,
            ..Brief::default()
        };
        assert_eq!(stale.harness_origin(), HarnessOrigin::Stale);
    }

    /// One harness, one number — whatever order the maps were built in.
    #[test]
    fn the_harness_digest_is_one_number_for_one_harness() {
        let harness = a_harness();
        let same = a_harness();
        assert_eq!(harness.digest(), same.digest());
        assert_eq!(harness.digest().len(), 64, "sha-256 hex");
        // Key order inside the schema does not move the digest …
        let mut reordered = a_harness();
        reordered.schema = Some(serde_json::json!({"properties": {"a": {}, "b": {}}, "type": "object"}));
        assert_eq!(reordered.digest(), harness.digest());
        // … but a different tool set, prompt or rule does.
        let mut other_tools = a_harness();
        other_tools.allowed_tools.insert("bash".to_string());
        assert_ne!(other_tools.digest(), harness.digest());
        let mut other_prompt = a_harness();
        other_prompt.system_prompt.push("Also write tests.".to_string());
        assert_ne!(other_prompt.digest(), harness.digest());
        let mut other_rules = a_harness();
        other_rules.permission_rules = None;
        assert_ne!(other_rules.digest(), harness.digest());
    }

    /// The stored copy is the harness as resolved, but for the MCP route.
    #[test]
    fn a_stored_harness_leaves_the_parents_mcp_tools_out() {
        let directory = tempfile::tempdir().expect("tempdir");
        a_harness().write(directory.path()).expect("write harness");
        let stored = ResolvedHarness::read(directory.path()).expect("read");
        assert_eq!(stored, ResolvedHarness { mcp: None, ..a_harness() });
        assert!(ResolvedHarness::read(&directory.path().join("absent")).is_none());
    }

    /// The rule config round-trips through its wire shape.
    #[test]
    fn permission_rules_round_trip_through_the_runtime_type() {
        let rules = PermissionRules {
            allow: vec!["read_file".to_string()],
            deny: vec!["bash(rm *)".to_string()],
            ask: vec!["write_file".to_string()],
            rules: vec!["bash(git *)=allow".to_string()],
        };
        let config = rules.to_config();
        assert_eq!(config.allow(), ["read_file".to_string()]);
        assert_eq!(config.deny(), ["bash(rm *)".to_string()]);
        assert_eq!(config.ask(), ["write_file".to_string()]);
        assert_eq!(config.rules(), ["bash(git *)=allow".to_string()]);
        assert_eq!(PermissionRules::from(&config), rules);
    }

    /// One table of numbers, one settings object over it.
    #[test]
    fn the_limits_table_reads_its_settings_overlay_and_ignores_nonsense() {
        let defaults = Limits::default();
        assert_eq!(Limits::from_settings(None), defaults);
        let settings = serde_json::json!({
            "subagents": {
                "idleBudgetMs": 5000,
                "parentLivenessGraceMs": 1500,
                "parentLivenessPollMs": 0,
                "channelTimeoutMs": "fast",
                "closeGraceMs": 700
            }
        });
        let limits = Limits::from_settings(Some(&settings));
        assert_eq!(limits.idle_budget, Duration::from_millis(5000));
        assert_eq!(limits.parent_liveness_grace, Duration::from_millis(1500));
        assert_eq!(limits.close_grace, Duration::from_millis(700));
        // Zero and a word are not durations — the defaults stand.
        assert_eq!(limits.parent_liveness_poll, defaults.parent_liveness_poll);
        assert_eq!(limits.channel_timeout, defaults.channel_timeout);
        assert_eq!(limits.result_poll, defaults.result_poll);
        assert_eq!(limits.pane_quiet, defaults.pane_quiet);
        // Nobody named a wall clock: the turn runs while the child works.
        assert_eq!(limits.pane_wall, None);
        assert!(
            matches!(limits.pane_budget(None), PaneBudget::Quiet { limit, .. } if limit == defaults.pane_quiet),
            "{:?}",
            limits.pane_budget(None)
        );

        // `paneBudgetMs` keeps the meaning it had when it was written — a
        // wall clock — and `paneQuietMs` is the progress budget.
        let settings = serde_json::json!({
            "subagents": { "paneBudgetMs": 7_200_000, "paneQuietMs": 900_000, "paneAskPollMs": 4_000 }
        });
        let limits = Limits::from_settings(Some(&settings));
        assert_eq!(limits.pane_quiet, Duration::from_millis(900_000));
        assert_eq!(limits.pane_ask_poll, Duration::from_millis(4_000));
        assert_eq!(limits.pane_budget(None), PaneBudget::Wall(Duration::from_millis(7_200_000)));
        // A caller's own limit is the nearer promise.
        assert_eq!(
            limits.pane_budget(Some(Duration::from_secs(5))),
            PaneBudget::Wall(Duration::from_secs(5))
        );
    }

    /// Turn results are one axis of files, and the closing document is
    /// separate from all of them.
    #[test]
    fn each_turn_has_its_own_result_file_and_the_closing_document_its_own() {
        let directory = tempfile::tempdir().expect("tempdir");
        assert_eq!(result_file_for_turn(0), "result.json");
        assert_eq!(result_file_for_turn(1), "result.json");
        assert_eq!(result_file_for_turn(2), "result-2.json");
        assert_eq!(result_file_for_turn(7), "result-7.json");

        let mut first = TeammateResult::new("agent-3", Exit::Ok);
        first.final_message = "first".to_string();
        first.write_turn(directory.path(), 1).expect("write turn 1");
        let mut second = TeammateResult::new("agent-3", Exit::Ok);
        second.final_message = "second".to_string();
        second.write_turn(directory.path(), 2).expect("write turn 2");
        assert_eq!(TeammateResult::read(directory.path()).unwrap().final_message, "first");
        assert_eq!(TeammateResult::read_turn(directory.path(), 1).unwrap().turn, Some(1));
        let read_second = TeammateResult::read_turn(directory.path(), 2).expect("turn 2");
        assert_eq!(read_second.final_message, "second");
        assert_eq!(read_second.turn, Some(2));
        assert!(TeammateResult::read_turn(directory.path(), 3).is_none());
        assert!(TeammateResult::read_final(directory.path()).is_none());

        let closed = TeammateResult::closed("agent-3", CloseReason::ParentLost);
        closed.write_final(directory.path()).expect("write final");
        let read_closed = TeammateResult::read_final(directory.path()).expect("final");
        assert_eq!(read_closed.exit, Exit::Closed);
        assert_eq!(read_closed.reason, Some(CloseReason::ParentLost));
        let raw: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(directory.path().join(RESULT_FINAL_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(raw["exit"], "closed");
        assert_eq!(raw["reason"], "parent_lost");
        // A v1 child's result (no `turn`) still reads as turn 1.
        let v1 = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            v1.path().join(RESULT_FILE),
            br#"{"version": 1, "agentId": "agent-old", "exit": "ok", "finalMessage": "done"}"#,
        )
        .unwrap();
        let old = TeammateResult::read(v1.path()).expect("v1 result reads");
        assert_eq!(old.final_message, "done");
        assert!(old.turn.is_none());
    }

    /// A child that left instead of answering is heard as `Closed`, and a
    /// cancelled wait knocks on the door before it kills the pane.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "sub-agent panes are a Unix-only road: zo runs the window's fake `tmux`, a POSIX sh script on every platform (crates/zerocode-shell/src/agent_teams.rs:490 install_shim), which Windows cannot start as a program"
    )]
    fn a_wait_for_a_later_turn_hears_a_closing_document_and_closes_politely_first() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let child = directory.path().join("agent-6");
        std::fs::create_dir_all(&child).expect("mkdir");
        TeammateResult::closed("agent-6", CloseReason::IdleBudget)
            .write_final(&child)
            .expect("write final");
        let named = PaneBudget::Wall(Duration::from_secs(5));
        let outcome = wait_for_turn_result(&tmux, &child, "%9", 2, named, &|| false, &|| {});
        match outcome {
            PaneOutcome::Closed(result) => assert_eq!(result.reason, Some(CloseReason::IdleBudget)),
            other => panic!("a closing document read as {other:?}"),
        }

        let knocked = std::cell::Cell::new(false);
        let cancelled = wait_for_turn_result(
            &tmux,
            directory.path(),
            "%9",
            2,
            PaneBudget::Wall(Duration::from_secs(30)),
            &|| true,
            &|| knocked.set(true),
        );
        assert_eq!(cancelled, PaneOutcome::Cancelled);
        assert!(knocked.get(), "the door was not tried before the pane was killed");
        assert!(tmux_log(directory.path()).iter().any(|line| line == "kill-pane -t %9"));
    }

    /// A one-line JSON-RPC server that answers the way a child's channel does.
    ///
    /// `answers` is what it says to `session.steer`; everything else gets an
    /// `-32601`. Frames without `jsonrpc` are streamed first so the client
    /// proves it skips them.
    fn fake_channel(answers: serde_json::Value) -> (ChannelCoordinates, std::thread::JoinHandle<Vec<serde_json::Value>>) {
        use std::io::{BufRead as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr").to_string();
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let Ok((stream, _)) = listener.accept() else {
                return seen;
            };
            let mut reader = std::io::BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let request: serde_json::Value = serde_json::from_str(line.trim()).expect("json");
            seen.push(request.clone());
            let mut writer = stream;
            let _ = writeln!(writer, r#"{{"type":"turn","turn_id":7,"phase":"start"}}"#);
            let id = request["id"].as_u64().unwrap_or_default();
            let response = if request["method"] == channel_method::STEER {
                serde_json::json!({"jsonrpc": "2.0", "id": id, "result": answers})
            } else {
                serde_json::json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "no such method"}})
            };
            let _ = writeln!(writer, "{response}");
            seen
        });
        (
            ChannelCoordinates {
                addr,
                token: Some("s3cret".to_string()),
                session_id: "child-session".to_string(),
            },
            handle,
        )
    }

    /// The channel file carries the token that opens the child's channel: it
    /// is this user's alone, and no temporary file is left beside it.
    #[cfg(unix)]
    #[test]
    fn a_channel_file_is_written_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let directory = tempfile::tempdir().expect("tempdir");
        let channel_file = directory.path().join("nested").join(CHANNEL_FILE);
        let coordinates = ChannelCoordinates {
            addr: "127.0.0.1:4321".to_string(),
            token: Some("fixture-channel-token".to_string()),
            session_id: "child-session".to_string(),
        };
        coordinates.write(&channel_file).expect("write channel file");
        coordinates.write(&channel_file).expect("rewrite channel file");
        let mode = std::fs::metadata(&channel_file).expect("stat").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the channel file is the owner's alone");
        assert_eq!(ChannelCoordinates::read(&channel_file).expect("read"), coordinates);
        let names: Vec<_> = std::fs::read_dir(channel_file.parent().expect("parent"))
            .expect("list")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from(CHANNEL_FILE)], "no temporary file is left");
    }

    /// The receipt is read off the child's own answer: a turn id means the
    /// words landed in a running turn, none means an idle child opened its
    /// next turn with them, and nobody home is a rejection with the reason.
    #[test]
    fn a_steer_over_the_channel_reads_its_receipt_off_the_answer() {
        let directory = tempfile::tempdir().expect("tempdir");
        let channel_file = directory.path().join(CHANNEL_FILE);

        let (running, seen) = fake_channel(serde_json::json!({"turn_id": 7}));
        running.write(&channel_file).expect("write channel file");
        assert_eq!(ChannelCoordinates::read(&channel_file).expect("read"), running);
        let outcome = steer_over_channel(&channel_file, "look again", Duration::from_secs(5));
        assert_eq!(outcome.receipt, SteerReceipt::Consumed);
        assert_eq!(outcome.turn_id, Some(7));
        assert!(outcome.delivered());
        let requests = seen.join().expect("server");
        assert_eq!(requests[0]["method"], channel_method::STEER);
        assert_eq!(requests[0]["params"]["text"], "look again");
        assert_eq!(requests[0]["params"]["id"], "child-session");
        assert_eq!(requests[0]["token"], "s3cret", "the token rides every call");

        let (idle, seen) = fake_channel(serde_json::json!({"turn_id": null, "receipt": "queued"}));
        idle.write(&channel_file).expect("write channel file");
        let outcome = steer_over_channel(&channel_file, "one more", Duration::from_secs(5));
        assert_eq!(outcome.receipt, SteerReceipt::Queued);
        assert!(outcome.turn_id.is_none());
        let _ = seen.join();

        // Nobody home: the listener is gone.
        let (gone, seen) = fake_channel(serde_json::Value::Null);
        gone.write(&channel_file).expect("write channel file");
        let probe = gone.alive(Duration::from_secs(5));
        assert!(probe, "a live listener answers, even with a refusal");
        let _ = seen.join();
        // The thread accepted once and left; the port is closed now.
        let outcome = steer_over_channel(&channel_file, "anyone?", Duration::from_millis(500));
        assert_eq!(outcome.receipt, SteerReceipt::Rejected);
        assert!(!outcome.delivered());
        assert!(outcome.reason.as_deref().is_some_and(|why| why.contains("unreachable")), "{outcome:?}");
        assert!(!gone.alive(Duration::from_millis(500)));
        assert!(!parent_channel_alive(&channel_file, Duration::from_millis(500)));

        // And a missing file is a rejection that names the file, not a panic.
        std::fs::remove_file(&channel_file).unwrap();
        let outcome = steer_over_channel(&channel_file, "anyone?", Duration::from_millis(500));
        assert_eq!(outcome.receipt, SteerReceipt::Rejected);
        assert!(outcome.reason.as_deref().is_some_and(|why| why.contains("channel file")), "{outcome:?}");
        assert!(!parent_channel_alive(&channel_file, Duration::from_millis(500)));
    }

    /// The receipt vocabulary and its one old boolean.
    #[test]
    fn receipts_spell_themselves_and_only_a_rejection_is_undelivered() {
        assert_eq!(SteerReceipt::Consumed.as_str(), "consumed");
        assert_eq!(SteerReceipt::Queued.as_str(), "queued");
        assert_eq!(SteerReceipt::Rejected.as_str(), "rejected");
        assert!(SteerReceipt::Consumed.delivered());
        assert!(SteerReceipt::Queued.delivered());
        assert!(!SteerReceipt::Rejected.delivered());
        let json = serde_json::to_value(SteerOutcome::rejected("gone")).unwrap();
        assert_eq!(json, serde_json::json!({"receipt": "rejected", "reason": "gone"}));
        let json = serde_json::to_value(SteerOutcome::consumed(Some(3))).unwrap();
        assert_eq!(json, serde_json::json!({"receipt": "consumed", "turnId": 3}));
        for reason in [
            CloseReason::ParentLost,
            CloseReason::IdleBudget,
            CloseReason::ClosedByParent,
            CloseReason::UserExit,
            CloseReason::LaneDone,
            CloseReason::Delivered,
        ] {
            assert_eq!(serde_json::to_value(reason).unwrap(), reason.as_str());
        }
    }

    /// The two words the parent says after reading an answer only release a
    /// pane (t-11753): a pane a person pressed a key in declines them, and
    /// every other word still ends it, attended or not.
    #[test]
    fn a_release_is_declined_only_by_a_pane_a_person_touched() {
        for release in [CloseReason::LaneDone, CloseReason::Delivered] {
            assert!(release.is_release(), "{release:?}");
            assert!(release.keeps_standing(true), "{release:?} to a touched pane");
            assert!(!release.keeps_standing(false), "{release:?} to an untouched pane");
        }
        for order in [
            CloseReason::ParentLost,
            CloseReason::IdleBudget,
            CloseReason::ClosedByParent,
            CloseReason::UserExit,
        ] {
            assert!(!order.is_release(), "{order:?}");
            assert!(!order.keeps_standing(true), "{order:?} ends even a touched pane");
        }
        assert_eq!(CloseReason::Delivered.as_str(), "delivered");
    }

    /// The parent's own channel is a process fact, declared once.
    #[test]
    fn the_parent_channel_is_declared_and_read_back() {
        let _guard = crate::test_env_lock();
        assert!(parent_channel().is_none() || parent_channel().is_some());
        declare_parent_channel(Some(PathBuf::from("/tmp/zo-events-42.addr")));
        assert_eq!(parent_channel(), Some(PathBuf::from("/tmp/zo-events-42.addr")));
        declare_parent_channel(None);
        assert!(parent_channel().is_none());
    }

    /// A `tmux` that records what it was asked and answers like the window's.
    ///
    /// A shell script rather than a Rust double, because the thing under test
    /// is a PROCESS BOUNDARY: the argv this module hands `Command`, and the
    /// stdout it reads back. A trait object would test neither.
    ///
    /// `panes` is the shell words the fake prints for `list-panes`, one id a
    /// line (`"'%9'"`, `"'%1' '%2'"`); they are kept in the directory's `panes`
    /// file, which a test may rewrite to take a pane out of the table.
    fn fake_tmux(directory: &Path, panes: &str) -> PathBuf {
        let mut lines = String::new();
        for word in panes.split_whitespace() {
            lines.push_str(word.trim_matches('\''));
            lines.push('\n');
        }
        std::fs::write(directory.join("panes"), lines).expect("write panes");
        link_fake_tmux(directory)
    }

    /// The one script every fake `tmux` is: written once, run once before any
    /// test uses it, and reached through a symlink in each test's directory,
    /// from which it finds that test's `panes` and `tmux.log` (beside the path
    /// it was called by).
    ///
    /// A script written for each test cost each test the first exec of a new
    /// file, and this machine checks those one at a time: about 0.35 s for one,
    /// 0.8 s for four at once, seconds for the tests of a parallel suite (a
    /// probe in `reports/t-17057/spawn-latency-probe.txt`; a second exec of the
    /// same script was 7 ms with 64 at once). The waits' first ask of tmux
    /// blocked for that long, so an answer was heard a second late, a 300 ms
    /// limit ended after three, and a channel was not held within 700 ms — in
    /// the tests that ran together, and not in one that ran alone. Every test
    /// gets its fake here, so the one exec that is slow is made once, before
    /// any of them starts its clock: they wait for it inside `get_or_init`,
    /// where nothing is being timed.
    fn shared_fake_tmux() -> &'static Path {
        static SCRIPT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        SCRIPT.get_or_init(|| {
            // Kept for the life of the process (named so that one left behind is
            // recognised); the tests' own directories are what is cleaned up.
            let home: &'static tempfile::TempDir = Box::leak(Box::new(
                tempfile::Builder::new()
                    .prefix("zo-fake-tmux-")
                    .tempdir()
                    .expect("tempdir"),
            ));
            let script = home.path().join("tmux");
            std::fs::write(
                &script,
                "#!/bin/sh\n\
                 here=\"${0%/*}\"\n\
                 printf '%s\\n' \"$*\" >> \"$here/tmux.log\"\n\
                 case \"$1\" in\n\
                 split-window) echo '%9' ;;\n\
                 list-panes) cat \"$here/panes\" ;;\n\
                 kill-pane) : ;;\n\
                 esac\n",
            )
            .expect("write fake tmux");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
                    .expect("chmod");
            }
            // The first exec is the slow one; do it here, while the tests that
            // need the script wait for it, and not inside a test's wait. A
            // file that was just written can be refused once ("text file
            // busy") when another test's child is between its fork and its
            // exec, so a refusal is tried again.
            for _ in 0..50 {
                if std::process::Command::new(&script).arg("warm").output().is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            script
        })
    }

    /// A symlink named `tmux` in `directory` to the shared script.
    fn link_fake_tmux(directory: &Path) -> PathBuf {
        let link = directory.join("tmux");
        let _ = std::fs::remove_file(&link);
        #[cfg(unix)]
        std::os::unix::fs::symlink(shared_fake_tmux(), &link).expect("link fake tmux");
        #[cfg(not(unix))]
        std::fs::copy(shared_fake_tmux(), &link).expect("copy fake tmux");
        link
    }

    fn tmux_log(directory: &Path) -> Vec<String> {
        std::fs::read_to_string(directory.join("tmux.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn the_first_child_of_a_wave_cuts_sideways_and_the_rest_stack_under_it() {
        let directory = tempfile::tempdir().expect("tempdir");
        let child = directory.path().join("agent-3");
        let spec = SplitSpec {
            directory: &child,
            agent_id: "agent-3",
            program: "/opt/zo",
            model: Some("claude-fable-5-1"),
            effort: None,
            wave_index: 0,
            resume_transcript: None,
        };
        let first = split_argv(&spec);
        assert_eq!(
            first,
            [
                "split-window",
                "-h",
                "-d",
                "-P",
                "-F",
                "#{pane_id}",
                "-e",
                "ZO_AGENT_ID=agent-3",
                "--",
                "/opt/zo",
                "--teammate",
                &child.to_string_lossy(),
                "--model",
                "claude-fable-5-1",
            ]
        );
        let stacked = split_argv(&SplitSpec {
            wave_index: 1,
            model: None,
            effort: Some("high"),
            ..spec
        });
        assert_eq!(stacked[1], "-v", "the second child halved the leader again");
        assert!(stacked.ends_with(&["--effort".to_string(), "high".to_string()]));
        // `--` is what keeps zo's own flags out of tmux's parse.
        let separator = stacked
            .iter()
            .position(|word| word == "--")
            .expect("no separator");
        assert!(stacked[separator + 1].ends_with("zo"));
    }

    /// One identity, one row (t-3024).
    ///
    /// The `SubagentStart` hook names the helper by its `agent_id`, and the
    /// window stands a row for it; the split stands a PANE row for the same
    /// helper. Unless the split carries that same id, nothing links the two
    /// and the person sees one helper drawn twice. The pair rides as tmux's
    /// own `-e KEY=VALUE`, BEFORE `--`, because after it the words are zo's.
    #[test]
    fn the_split_names_the_child_by_the_id_the_hook_already_said() {
        let directory = tempfile::tempdir().expect("tempdir");
        let child = directory.path().join("agent-1757000000000");
        let argv = split_argv(&SplitSpec {
            directory: &child,
            agent_id: "agent-1757000000000",
            program: "zo",
            model: None,
            effort: None,
            wave_index: 0,
            resume_transcript: None,
        });
        let flag = argv
            .iter()
            .position(|word| word == "-e")
            .expect("the split carries no environment pair");
        assert_eq!(argv[flag + 1], "ZO_AGENT_ID=agent-1757000000000");
        let separator = argv
            .iter()
            .position(|word| word == "--")
            .expect("no separator");
        assert!(flag < separator, "the pair is tmux's, not zo's: {argv:?}");
        // Exactly one pair: a second `-e` would be a second identity.
        assert_eq!(argv.iter().filter(|word| *word == "-e").count(), 1);
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "sub-agent panes are a Unix-only road: zo runs the window's fake `tmux`, a POSIX sh script on every platform (crates/zerocode-shell/src/agent_teams.rs:490 install_shim), which Windows cannot start as a program"
    )]
    fn a_split_asks_the_multiplexer_and_reads_the_pane_id_back() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%1'"));
        let child = directory.path().join("agent-4");
        let pane = tmux
            .split(&SplitSpec {
                directory: &child,
                agent_id: "agent-4",
                program: "zo",
                model: None,
                effort: None,
                wave_index: 0,
                resume_transcript: None,
            })
            .expect("split");
        assert_eq!(pane, "%9", "the pane id came from tmux's own answer");
        let asked = tmux_log(directory.path());
        assert_eq!(asked.len(), 1);
        assert!(asked[0].starts_with(
            "split-window -h -d -P -F #{pane_id} -e ZO_AGENT_ID=agent-4 -- zo --teammate"
        ));
        assert!(asked[0].contains("agent-4"));
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "sub-agent panes are a Unix-only road: zo runs the window's fake `tmux`, a POSIX sh script on every platform (crates/zerocode-shell/src/agent_teams.rs:490 install_shim), which Windows cannot start as a program"
    )]
    fn a_result_that_appears_is_the_answer_and_a_pane_that_vanishes_is_not() {
        let directory = tempfile::tempdir().expect("tempdir");
        // `%9` is listed, so the pane is alive; the result is already there.
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let child = directory.path().join("agent-5");
        std::fs::create_dir_all(&child).expect("mkdir");
        let mut wrote = TeammateResult::new("agent-5", Exit::Ok);
        wrote.final_message = "three edges".to_string();
        wrote.write(&child).expect("write result");
        let outcome = wait_for_result(
            &tmux,
            &child,
            "%9",
            PaneBudget::Wall(std::time::Duration::from_secs(5)),
            &|| false,
        );
        assert_eq!(outcome, PaneOutcome::Finished(Box::new(wrote)));

        // The same wait, with the pane gone and nothing written: a child that
        // died is said so rather than waited out.
        let empty = tempfile::tempdir().expect("tempdir");
        let gone = Tmux::at(fake_tmux(empty.path(), "'%1'"));
        assert_eq!(
            wait_for_result(
                &gone,
                empty.path(),
                "%9",
                PaneBudget::Wall(std::time::Duration::from_secs(5)),
                &|| false
            ),
            PaneOutcome::Vanished
        );
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "sub-agent panes are a Unix-only road: zo runs the window's fake `tmux`, a POSIX sh script on every platform (crates/zerocode-shell/src/agent_teams.rs:490 install_shim), which Windows cannot start as a program"
    )]
    fn a_cancelled_turn_ends_the_pane_it_opened() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let outcome = wait_for_result(
            &tmux,
            directory.path(),
            "%9",
            PaneBudget::Wall(std::time::Duration::from_secs(30)),
            &|| true,
        );
        assert_eq!(outcome, PaneOutcome::Cancelled);
        let asked = tmux_log(directory.path());
        assert!(
            asked.iter().any(|line| line == "kill-pane -t %9"),
            "the cancelled child's pane was left running: {asked:?}"
        );
    }

    #[test]
    #[cfg_attr(
        windows,
        ignore = "sub-agent panes are a Unix-only road: zo runs the window's fake `tmux`, a POSIX sh script on every platform (crates/zerocode-shell/src/agent_teams.rs:490 install_shim), which Windows cannot start as a program"
    )]
    fn a_budget_that_runs_out_ends_the_pane_and_says_so() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let outcome = wait_for_result(
            &tmux,
            directory.path(),
            "%9",
            PaneBudget::Wall(std::time::Duration::ZERO),
            &|| false,
        );
        assert_eq!(outcome, PaneOutcome::TimedOut);
        assert!(tmux_log(directory.path())
            .iter()
            .any(|line| line == "kill-pane -t %9"));
    }

    /// How many times the multiplexer was asked which panes stand: one process
    /// spawn each.
    fn pane_asks(directory: &Path) -> usize {
        tmux_log(directory)
            .iter()
            .filter(|line| line.starts_with("list-panes"))
            .count()
    }

    /// A pane child at work costs its parent no process spawns (t-17057).
    ///
    /// The wait spawned `tmux list-panes` at every 250 ms look — four spawns a
    /// second for each child for as long as it worked, twelve `__posix_spawn`
    /// samples in three seconds in the person's own pane (t-11961 cause 5). A
    /// child that is working is not something to look at: its answer arrives by
    /// itself, and so would its death.
    #[test]
    fn a_pane_child_at_work_costs_the_parent_no_tmux_spawns() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let child = directory.path().join("agent-20");
        std::fs::create_dir_all(&child).expect("mkdir");
        let outcome = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                wait_for_result(
                    &tmux,
                    &child,
                    "%9",
                    PaneBudget::Wall(Duration::from_secs(60)),
                    &|| false,
                )
            });
            std::thread::sleep(Duration::from_millis(1400));
            TeammateResult::new("agent-20", Exit::Ok)
                .write(&child)
                .expect("write result");
            waiting.join().expect("the wait")
        });
        assert!(matches!(outcome, PaneOutcome::Finished(_)), "{outcome:?}");
        let asked = pane_asks(directory.path());
        assert!(
            asked <= 1,
            "the parent asked tmux {asked} times while its child worked for 1.4 s: {:?}",
            tmux_log(directory.path())
        );
    }

    /// An answer is heard as it lands, not at the next look (t-17057).
    ///
    /// A wait that looks every quarter second hears a child that answered just
    /// after a look a quarter second late. The answer is landed here the moment
    /// after tmux was asked for the second time, which is a look that has just
    /// been made; a wait that asks tmux once is given the same time to settle.
    #[test]
    fn a_result_is_heard_as_it_lands_and_not_at_the_next_look() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let child = directory.path().join("agent-21");
        std::fs::create_dir_all(&child).expect("mkdir");
        let (outcome, lag) = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                let outcome = wait_for_result(
                    &tmux,
                    &child,
                    "%9",
                    PaneBudget::Wall(Duration::from_secs(60)),
                    &|| false,
                );
                (outcome, std::time::Instant::now())
            });
            let settle_until = std::time::Instant::now() + Duration::from_millis(1200);
            while std::time::Instant::now() < settle_until && pane_asks(directory.path()) < 2 {
                std::thread::sleep(Duration::from_millis(2));
            }
            let landed = std::time::Instant::now();
            TeammateResult::new("agent-21", Exit::Ok)
                .write(&child)
                .expect("write result");
            let (outcome, heard) = waiting.join().expect("the wait");
            (outcome, heard.duration_since(landed))
        });
        assert!(matches!(outcome, PaneOutcome::Finished(_)), "{outcome:?}");
        assert!(
            lag < Duration::from_millis(100),
            "the answer was heard {lag:?} after it landed"
        );
    }

    /// A parent's cancel is answered promptly while its child works (t-17057).
    ///
    /// The cancel flag is the caller's own closure, so the wait can only look at
    /// it; how often is what this pins. It was every 250 ms, and a wait that
    /// stops asking the world every quarter second must not stop asking this.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "sub-agent panes are a Unix-only road: zo runs the window's fake `tmux`, a POSIX sh script on every platform (crates/zerocode-shell/src/agent_teams.rs:490 install_shim), which Windows cannot start as a program"
    )]
    fn a_cancel_raised_while_the_child_works_ends_the_pane_within_two_looks() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let child = directory.path().join("agent-23");
        std::fs::create_dir_all(&child).expect("mkdir");
        let raised = std::sync::atomic::AtomicBool::new(false);
        let (outcome, lag) = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                let outcome = wait_for_result(
                    &tmux,
                    &child,
                    "%9",
                    PaneBudget::Wall(Duration::from_secs(60)),
                    &|| raised.load(std::sync::atomic::Ordering::SeqCst),
                );
                (outcome, std::time::Instant::now())
            });
            std::thread::sleep(Duration::from_millis(300));
            let cancelled_at = std::time::Instant::now();
            raised.store(true, std::sync::atomic::Ordering::SeqCst);
            let (outcome, heard) = waiting.join().expect("the wait");
            (outcome, heard.duration_since(cancelled_at))
        });
        assert_eq!(outcome, PaneOutcome::Cancelled);
        assert!(
            lag < Duration::from_millis(2500),
            "a cancel took {lag:?} to end the pane"
        );
        assert!(
            tmux_log(directory.path()).iter().any(|line| line == "kill-pane -t %9"),
            "the cancelled child's pane was left standing"
        );
    }

    /// A clock that stands still until the wait rests, and then moves on by
    /// `step` — after which `on_rest` runs, the child's side of that step.
    struct SteppedClock<'a> {
        at: std::cell::Cell<std::time::Instant>,
        step: Duration,
        on_rest: &'a dyn Fn(Duration),
        started: std::time::Instant,
    }

    impl<'a> SteppedClock<'a> {
        fn new(step: Duration, on_rest: &'a dyn Fn(Duration)) -> Self {
            let started = std::time::Instant::now();
            Self {
                at: std::cell::Cell::new(started),
                step,
                on_rest,
                started,
            }
        }

        fn elapsed(&self) -> Duration {
            self.at.get().duration_since(self.started)
        }
    }

    impl WaitClock for SteppedClock<'_> {
        fn now(&self) -> std::time::Instant {
            self.at.get()
        }

        fn rest(&self, _interval: Duration) {
            self.at.set(self.at.get() + self.step);
            (self.on_rest)(self.elapsed());
        }
    }

    /// The multiplexer is asked as the wait needs it, not at every look
    /// (t-17057): a child that answers after twenty looks a second apart used
    /// to cost twenty spawns.
    #[test]
    fn tmux_is_asked_every_few_seconds_and_not_at_every_look() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let child = directory.path().join("agent-22");
        std::fs::create_dir_all(&child).expect("mkdir");
        let agent = |elapsed: Duration| {
            if elapsed >= Duration::from_secs(20) {
                TeammateResult::new("agent-22", Exit::Ok)
                    .write(&child)
                    .expect("write result");
            }
        };
        let clock = SteppedClock::new(Duration::from_secs(1), &agent);
        let outcome = wait_for_turn_result_on(
            &clock,
            &tmux,
            &child,
            "%9",
            1,
            PaneBudget::Wall(Duration::from_secs(600)),
            &|| false,
            &|| {},
        );
        assert!(matches!(outcome, PaneOutcome::Finished(_)), "{outcome:?}");
        let asked = pane_asks(directory.path());
        assert!(
            asked <= 6,
            "twenty looks, a second apart, asked tmux {asked} times"
        );
    }

    /// The child's transcript, named where a pane child names it, with one
    /// more line of work on it.
    fn work_on_transcript(child: &Path, line: &str) {
        use std::io::Write as _;
        let transcript = child.join("session.jsonl");
        std::fs::write(child.join(TRANSCRIPT_FILE), transcript.display().to_string()).expect("name transcript");
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&transcript)
            .expect("open transcript");
        writeln!(file, "{line}").expect("append transcript");
    }

    /// A child that keeps working — a line on its transcript every minute —
    /// is waited for past the default budget, and its answer at minute 61 is
    /// read as an answer (t-11458).
    #[test]
    fn a_child_still_working_past_the_default_budget_is_not_closed() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let child = directory.path().join("agent-8");
        std::fs::create_dir_all(&child).expect("mkdir");
        let budget = Limits::default().pane_budget(None);
        let answer_at = Limits::default().pane_quiet + Duration::from_secs(60);
        let agent = |elapsed: Duration| {
            work_on_transcript(&child, &format!(r#"{{"type":"tool_use","at":{}}}"#, elapsed.as_secs()));
            if elapsed >= answer_at {
                let mut result = TeammateResult::new("agent-8", Exit::Ok);
                result.final_message = "done after an hour of work".to_string();
                result.write(&child).expect("write result");
            }
        };
        let clock = SteppedClock::new(Duration::from_secs(60), &agent);
        let outcome = wait_for_turn_result_on(&clock, &tmux, &child, "%9", 1, budget, &|| false, &|| {});
        match outcome {
            PaneOutcome::Finished(result) => assert_eq!(result.final_message, "done after an hour of work"),
            other => panic!("a child working every minute was ended at {:?}: {other:?}", clock.elapsed()),
        }
        assert!(
            !tmux_log(directory.path()).iter().any(|line| line == "kill-pane -t %9"),
            "a working child's pane was killed"
        );
    }

    /// The default budget with its quiet limit set to `limit`.
    fn quiet_budget(limit: Duration) -> PaneBudget {
        Limits {
            pane_quiet: limit,
            ..Limits::default()
        }
        .pane_budget(None)
    }

    /// A child's channel that answers every `session.list` the way a child
    /// does, carrying how many questions to a person stand open now
    /// (`asking`) and how many tool calls it is running (`running`). Serves
    /// until the handle is dropped.
    struct ListingChild {
        asking: std::sync::Arc<std::sync::atomic::AtomicU64>,
        running: std::sync::Arc<std::sync::atomic::AtomicU64>,
        done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl ListingChild {
        fn stand(child: &Path) -> Self {
            use std::io::{BufRead as _, Write as _};
            use std::sync::atomic::Ordering;
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
            listener.set_nonblocking(true).expect("nonblocking");
            ChannelCoordinates {
                addr: listener.local_addr().expect("addr").to_string(),
                token: None,
                session_id: "child-session".to_string(),
            }
            .write(&child.join(CHANNEL_FILE))
            .expect("write channel file");
            let asking = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            let running = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (serving, calls, stop) = (asking.clone(), running.clone(), done.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let Ok((stream, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    };
                    let _ = stream.set_nonblocking(false);
                    let mut reader = std::io::BufReader::new(stream.try_clone().expect("clone"));
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line);
                    let request: serde_json::Value = serde_json::from_str(line.trim()).unwrap_or_default();
                    let id = request["id"].as_u64().unwrap_or_default();
                    let response = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": [{
                            "id": "child-session",
                            "messages": 3,
                            LIST_ASKING: serving.load(Ordering::SeqCst),
                            LIST_RUNNING: calls.load(Ordering::SeqCst),
                        }],
                    });
                    let mut writer = stream;
                    let _ = writeln!(writer, "{response}");
                }
            });
            Self { asking, running, done }
        }

        fn set_asking(&self, open: u64) {
            self.asking.store(open, std::sync::atomic::Ordering::SeqCst);
        }

        fn set_running(&self, calls: u64) {
            self.running.store(calls, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl Drop for ListingChild {
        fn drop(&mut self) {
            self.done.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// A child waiting on a person — a permission prompt or a question it
    /// asked, open on its channel — is not a child that stopped: the quiet
    /// budget stands still while it waits and counts again from the moment
    /// the question is answered (t-11458). A person away for ninety minutes
    /// does not cost the child its turn.
    #[test]
    fn a_child_waiting_on_a_person_is_not_quiet_until_the_question_is_answered() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let child = directory.path().join("agent-12");
        std::fs::create_dir_all(&child).expect("mkdir");
        work_on_transcript(&child, r#"{"type":"tool_use","name":"bash"}"#);
        let listing = ListingChild::stand(&child);
        listing.set_asking(1);
        let quiet = Duration::from_secs(60 * 60);
        let asked_for = Duration::from_secs(90 * 60);
        let person = |elapsed: Duration| {
            if elapsed > asked_for {
                listing.set_asking(0);
            }
        };
        let clock = SteppedClock::new(Duration::from_secs(60), &person);
        let outcome = wait_for_turn_result_on(&clock, &tmux, &child, "%9", 1, quiet_budget(quiet), &|| false, &|| {});
        assert_eq!(outcome, PaneOutcome::TimedOut, "a child that never goes on is still ended");
        assert_eq!(
            clock.elapsed(),
            asked_for + quiet,
            "the quiet budget counts from the last look that saw the question open"
        );
    }

    /// A child running a tool call is working, however long the call takes.
    /// The call writes nothing to the transcript until it returns — one
    /// compile took seventeen minutes at load 150 — so a quiet clock that
    /// reads only the transcript ends the child at the hour in the middle of
    /// the build. The clock stands still while the call runs and counts again
    /// from the moment it returns (t-12076).
    #[test]
    fn a_child_running_a_tool_call_is_not_quiet_however_long_the_call_runs() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let child = directory.path().join("agent-13");
        std::fs::create_dir_all(&child).expect("mkdir");
        work_on_transcript(&child, r#"{"type":"tool_use","name":"bash"}"#);
        let listing = ListingChild::stand(&child);
        listing.set_running(1);
        let quiet = Duration::from_secs(60 * 60);
        let call_takes = Duration::from_secs(150 * 60);
        let build = |elapsed: Duration| {
            if elapsed > call_takes {
                listing.set_running(0);
            }
        };
        let clock = SteppedClock::new(Duration::from_secs(60), &build);
        let outcome = wait_for_turn_result_on(&clock, &tmux, &child, "%9", 1, quiet_budget(quiet), &|| false, &|| {});
        assert_eq!(outcome, PaneOutcome::TimedOut, "a child that never goes on is still ended");
        assert_eq!(
            clock.elapsed(),
            call_takes + quiet,
            "the quiet budget counts from the last look that saw the call running"
        );
    }

    /// A child that stops writing is ended once it has been quiet for the
    /// budget — counted from its last line, not from the start — and a
    /// transcript that was already there when the wait began is not progress.
    #[test]
    fn a_child_that_stops_making_progress_is_closed_a_quiet_budget_after_its_last_line() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let child = directory.path().join("agent-9");
        std::fs::create_dir_all(&child).expect("mkdir");
        work_on_transcript(&child, r#"{"type":"tool_result","turn":1}"#);
        let quiet = Duration::from_secs(60 * 60);
        let works_for = Duration::from_secs(10 * 60);
        let agent = |elapsed: Duration| {
            if elapsed <= works_for {
                work_on_transcript(&child, r#"{"type":"tool_use"}"#);
            }
        };
        let clock = SteppedClock::new(Duration::from_secs(60), &agent);
        let knocked = std::cell::Cell::new(false);
        let outcome = wait_for_turn_result_on(
            &clock,
            &tmux,
            &child,
            "%9",
            2,
            quiet_budget(quiet),
            &|| false,
            &|| knocked.set(true),
        );
        assert_eq!(outcome, PaneOutcome::TimedOut);
        assert_eq!(clock.elapsed(), works_for + quiet, "ended an hour after the last line");
        assert!(knocked.get(), "the door was not tried before the pane was killed");

        // No line at all in this turn: the hour counts from the start.
        let still = directory.path().join("agent-10");
        std::fs::create_dir_all(&still).expect("mkdir");
        work_on_transcript(&still, r#"{"type":"tool_result","turn":1}"#);
        let idle = SteppedClock::new(Duration::from_secs(60), &|_| {});
        let outcome = wait_for_turn_result_on(&idle, &tmux, &still, "%9", 2, quiet_budget(quiet), &|| false, &|| {});
        assert_eq!(outcome, PaneOutcome::TimedOut);
        assert_eq!(idle.elapsed(), quiet);
    }

    /// A limit somebody named is a wall clock: a child working every minute
    /// is still ended when it runs out.
    #[test]
    fn a_named_limit_ends_a_working_child_when_it_runs_out() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let child = directory.path().join("agent-11");
        std::fs::create_dir_all(&child).expect("mkdir");
        let agent = |_| work_on_transcript(&child, r#"{"type":"tool_use"}"#);
        let clock = SteppedClock::new(Duration::from_secs(60), &agent);
        let limit = Duration::from_secs(30 * 60);
        let named = Limits::default().pane_budget(Some(limit));
        assert_eq!(named, PaneBudget::Wall(limit));
        let outcome = wait_for_turn_result_on(&clock, &tmux, &child, "%9", 1, named, &|| false, &|| {});
        assert_eq!(outcome, PaneOutcome::TimedOut);
        assert_eq!(clock.elapsed(), limit);
    }

    /// What the parent's model reads when a pane is ended says which limit
    /// ended it.
    #[test]
    fn an_ended_pane_says_which_limit_ended_it() {
        let quiet = quiet_budget(Duration::from_secs(60 * 60)).ended_because();
        assert!(quiet.contains("no progress for 1h 0m"), "{quiet}");
        assert!(
            quiet.contains("running a tool call"),
            "a quiet pane says a running call would have counted: {quiet}"
        );
        let wall = PaneBudget::Wall(Duration::from_secs(30 * 60)).ended_because();
        assert!(wall.contains("within its limit of 30m"), "{wall}");
    }

    /// The one rule (t-12076): a limit somebody named is the only wall clock;
    /// otherwise the road's own quiet window applies, and it is progress that
    /// resets it. Every road — the pane's wait, a workflow phase, a fan-out's
    /// collection, an unattended turn — picks its rule here.
    #[test]
    fn the_one_age_rule_cuts_a_wall_by_age_and_a_quiet_window_by_silence() {
        let hour = Duration::from_secs(60 * 60);
        let day = Duration::from_secs(24 * 60 * 60);
        assert_eq!(AgeRule::of(None, hour), AgeRule::Quiet(hour), "nobody named a limit");
        assert_eq!(
            AgeRule::of(Some(day), hour),
            AgeRule::Wall(day),
            "a named limit is a wall, whatever the quiet window is"
        );

        let quiet = AgeRule::Quiet(hour);
        assert!(
            !quiet.reached(day, Duration::from_secs(59 * 60)),
            "a day of work is not a reason while progress keeps coming"
        );
        assert!(quiet.reached(Duration::from_secs(61 * 60), hour), "an hour of silence is");
        let wall = AgeRule::Wall(hour);
        assert!(!wall.reached(Duration::from_secs(59 * 60), hour), "a wall is not reached early");
        assert!(wall.reached(hour, Duration::ZERO), "a wall is reached working or not");

        assert_eq!(quiet.words(), "no progress for 1h 0m");
        assert_eq!(wall.words(), "its limit of 1h 0m");
        assert_eq!(AgeRule::Wall(Duration::from_secs(90)).words(), "its limit of 2m");
    }

    /// A child from before the `running` field still answers with `asking`;
    /// one from before `asking` says nothing about either.
    #[test]
    fn a_childs_standing_reads_what_it_says_and_no_more() {
        let directory = tempfile::tempdir().expect("tempdir");
        let child = directory.path().join("agent-14");
        std::fs::create_dir_all(&child).expect("mkdir");
        let listing = ListingChild::stand(&child);
        let coordinates = ChannelCoordinates::read(&child.join(CHANNEL_FILE)).expect("coordinates");
        let timeout = Duration::from_secs(3);
        assert_eq!(
            coordinates.standing(timeout),
            Some(ChildStanding { asking: 0, running: 0 })
        );
        assert!(!coordinates.standing(timeout).is_some_and(ChildStanding::is_occupied));
        listing.set_asking(1);
        listing.set_running(2);
        let standing = coordinates.standing(timeout).expect("standing");
        assert_eq!(standing, ChildStanding { asking: 1, running: 2 });
        assert!(standing.is_occupied());
        listing.set_asking(0);
        assert!(
            coordinates.standing(timeout).is_some_and(ChildStanding::is_occupied),
            "a running call alone is enough"
        );
    }

    /// A tmux that cannot be asked is not evidence a child died.
    #[test]
    fn an_unaskable_multiplexer_does_not_bury_a_working_child() {
        let tmux = Tmux::at("/nonexistent/tmux-that-is-not-there");
        assert!(tmux.pane_exists("%9"));
        assert!(!tmux.kill_pane("%9"));
    }

    /// Production reaches tmux through `PATH`, which is where the window's
    /// shim is put — so the bare name has to be what gets run.
    ///
    /// The name, not a resolved path: `Command` resolves it at spawn time,
    /// and resolving it here would pin whatever `PATH` said when this process
    /// started rather than what the window put in front of it.
    #[test]
    fn the_multiplexer_production_uses_is_the_one_on_the_path() {
        assert_eq!(Tmux::on_path().program(), std::ffi::OsStr::new("tmux"));
        assert_eq!(Tmux::default().program(), Tmux::on_path().program());
    }

    /// The child is THIS zo, not whatever `PATH` answers today.
    #[test]
    fn a_teammate_runs_the_binary_that_spawned_it_unless_its_path_needs_quoting() {
        let program = teammate_program();
        assert!(!program.is_empty());
        assert!(
            !program.chars().any(char::is_whitespace),
            "a program with a space arrives at the window as two words: {program}"
        );
    }

    #[test]
    fn a_half_written_document_is_never_the_one_a_reader_finds() {
        // The temporary is a sibling — a rename across a device boundary
        // degrades to a copy, which is the torn read this avoids — and it is
        // gone once the document is in place.
        let directory = tempfile::tempdir().expect("tempdir");
        let result = TeammateResult::new("agent-2", Exit::Cancelled);
        result.write(directory.path()).expect("write");
        let left: Vec<String> = std::fs::read_dir(directory.path())
            .expect("read dir")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, vec![RESULT_FILE.to_string()], "a temporary was left behind");
        // And a partial file under the real name reads as nothing rather than
        // as a finished run with an empty answer.
        std::fs::write(directory.path().join(RESULT_FILE), br#"{"version": 1, "agen"#)
            .expect("write");
        assert!(TeammateResult::read(directory.path()).is_none());
    }

    /// A tmux whose panes are whatever its `panes` file holds when it is asked
    /// — one id a line — so a test can take a pane out of the table.
    #[cfg(target_os = "macos")]
    fn fake_tmux_reading(directory: &Path) -> PathBuf {
        link_fake_tmux(directory)
    }

    /// A child's channel whose connections end when the test says its process
    /// ends: what a dying process does to the sockets it holds.
    #[cfg(target_os = "macos")]
    struct DyingChannel {
        held: std::sync::Arc<std::sync::Mutex<Vec<std::net::TcpStream>>>,
    }

    #[cfg(target_os = "macos")]
    impl DyingChannel {
        fn stand(child: &Path) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
            ChannelCoordinates {
                addr: listener.local_addr().expect("addr").to_string(),
                token: None,
                session_id: "child-session".to_string(),
            }
            .write(&child.join(CHANNEL_FILE))
            .expect("write channel file");
            let held = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let keeping = std::sync::Arc::clone(&held);
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    keeping.lock().expect("held").push(stream);
                }
            });
            Self { held }
        }

        fn connections(&self) -> usize {
            self.held.lock().expect("held").len()
        }

        fn die(&self) {
            self.held.lock().expect("held").clear();
        }
    }

    /// The cadence tests use: a channel is held from the first look, and tmux is
    /// left alone for half a minute unless something says otherwise.
    #[cfg(target_os = "macos")]
    fn watching_cadence() -> Cadence {
        Cadence {
            hold_after: Duration::ZERO,
            pane_ask_bare: Duration::from_secs(30),
            pane_ask_held: Duration::from_secs(30),
            ..Cadence::STANDARD
        }
    }

    /// A child that dies is learned from its channel closing, at once, with one
    /// ask of tmux to confirm it — not from an ask at every look (t-17057).
    #[cfg(target_os = "macos")]
    #[test]
    fn a_child_that_dies_is_learned_from_its_channel_closing_and_tmux_is_asked_to_confirm_once() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("panes"), "%9\n").expect("panes");
        let tmux = Tmux::at(fake_tmux_reading(directory.path()));
        let child = directory.path().join("agent-30");
        std::fs::create_dir_all(&child).expect("mkdir");
        let channel = DyingChannel::stand(&child);
        let (outcome, working_asks, lag) = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                let outcome = wait_with_cadence(
                    &SystemWaitClock,
                    &tmux,
                    &child,
                    "%9",
                    1,
                    PaneBudget::Wall(Duration::from_secs(60)),
                    &|| false,
                    &|| {},
                    watching_cadence(),
                );
                (outcome, std::time::Instant::now())
            });
            std::thread::sleep(Duration::from_millis(700));
            let working_asks = pane_asks(directory.path());
            assert_eq!(channel.connections(), 1, "the parent did not hold the child's channel");
            std::fs::write(directory.path().join("panes"), "").expect("the pane leaves the table");
            let died = std::time::Instant::now();
            channel.die();
            let (outcome, heard) = waiting.join().expect("the wait");
            (outcome, working_asks, heard.duration_since(died))
        });
        assert_eq!(outcome, PaneOutcome::Vanished);
        assert_eq!(working_asks, 1, "tmux was asked while the child worked");
        assert_eq!(pane_asks(directory.path()), 2, "the start and the confirmation, and no more");
        assert!(lag < Duration::from_millis(500), "the death was heard {lag:?} after it");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn channel_close_before_tmux_forgets_pane_rechecks_within_subsecond_not_five_seconds() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("panes"), "%9\n").expect("panes");
        let tmux = Tmux::at(fake_tmux_reading(directory.path()));
        let child = directory.path().join("agent-race");
        std::fs::create_dir_all(&child).expect("mkdir");
        let channel = DyingChannel::stand(&child);
        let (outcome, lag) = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                let outcome = wait_with_cadence(
                    &SystemWaitClock,
                    &tmux,
                    &child,
                    "%9",
                    1,
                    PaneBudget::Wall(Duration::from_secs(60)),
                    &|| false,
                    &|| {},
                    watching_cadence(),
                );
                (outcome, std::time::Instant::now())
            });
            std::thread::sleep(Duration::from_millis(250));
            let died = std::time::Instant::now();
            channel.die();
            // Simulate ZeroCode PTY reap lag: pane leaves 350ms AFTER TCP FIN.
            std::thread::sleep(Duration::from_millis(350));
            std::fs::write(directory.path().join("panes"), "").expect("pane leaves");
            let (outcome, heard) = waiting.join().expect("the wait");
            (outcome, heard.duration_since(died))
        });
        assert_eq!(outcome, PaneOutcome::Vanished);
        assert!(
            lag < Duration::from_millis(1500),
            "post-close recheck must not wait 5s/30s PANE_ASK_BARE (took {lag:?})"
        );
    }

    /// A child that answers and then exits is a result, not a death: its
    /// channel ends with its process, and the answer it wrote first is read
    /// before anything is asked of tmux (t-17057).
    #[cfg(target_os = "macos")]
    #[test]
    fn a_child_that_answers_and_exits_is_read_as_finished_and_not_as_dead() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("panes"), "%9\n").expect("panes");
        let tmux = Tmux::at(fake_tmux_reading(directory.path()));
        let child = directory.path().join("agent-31");
        std::fs::create_dir_all(&child).expect("mkdir");
        let channel = DyingChannel::stand(&child);
        let outcome = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                wait_with_cadence(
                    &SystemWaitClock,
                    &tmux,
                    &child,
                    "%9",
                    1,
                    PaneBudget::Wall(Duration::from_secs(60)),
                    &|| false,
                    &|| {},
                    watching_cadence(),
                )
            });
            std::thread::sleep(Duration::from_millis(500));
            // A well-behaved child writes, and then its pane and process go.
            let mut wrote = TeammateResult::new("agent-31", Exit::Ok);
            wrote.final_message = "done".to_string();
            wrote.write(&child).expect("write result");
            std::fs::write(directory.path().join("panes"), "").expect("the pane leaves the table");
            channel.die();
            waiting.join().expect("the wait")
        });
        match outcome {
            PaneOutcome::Finished(result) => assert_eq!(result.final_message, "done"),
            other => panic!("an answered child was read as {other:?}"),
        }
        assert_eq!(pane_asks(directory.path()), 1, "tmux was asked after the answer was there to read");
    }

    /// A channel that appears after the wait began — the child boots after its
    /// pane is cut — is held from the moment its file lands (t-17057).
    #[cfg(target_os = "macos")]
    #[test]
    fn a_channel_that_appears_late_is_held_from_the_moment_its_file_lands() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("panes"), "%9\n").expect("panes");
        let tmux = Tmux::at(fake_tmux_reading(directory.path()));
        let child = directory.path().join("agent-32");
        std::fs::create_dir_all(&child).expect("mkdir");
        let (outcome, connections_when_up) = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                wait_with_cadence(
                    &SystemWaitClock,
                    &tmux,
                    &child,
                    "%9",
                    1,
                    PaneBudget::Wall(Duration::from_secs(60)),
                    &|| false,
                    &|| {},
                    watching_cadence(),
                )
            });
            std::thread::sleep(Duration::from_millis(300));
            let channel = DyingChannel::stand(&child);
            std::thread::sleep(Duration::from_millis(400));
            let connections_when_up = channel.connections();
            std::fs::write(directory.path().join("panes"), "").expect("the pane leaves the table");
            channel.die();
            (waiting.join().expect("the wait"), connections_when_up)
        });
        assert_eq!(connections_when_up, 1, "the channel that landed was not held");
        assert_eq!(outcome, PaneOutcome::Vanished);
        assert_eq!(pane_asks(directory.path()), 2, "the start and the confirmation, and no more");
    }

    /// A limit that runs out is heard when it does, not at the next look: a
    /// watched wait rests no longer than what it has left.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_watched_wait_does_not_overshoot_a_short_limit_by_a_whole_look() {
        let directory = tempfile::tempdir().expect("tempdir");
        let tmux = Tmux::at(fake_tmux(directory.path(), "'%9'"));
        let child = directory.path().join("agent-33");
        std::fs::create_dir_all(&child).expect("mkdir");
        let started = std::time::Instant::now();
        let outcome = wait_for_result(
            &tmux,
            &child,
            "%9",
            PaneBudget::Wall(Duration::from_millis(300)),
            &|| false,
        );
        assert_eq!(outcome, PaneOutcome::TimedOut);
        let took = started.elapsed();
        assert!(
            took >= Duration::from_millis(300) && took < Duration::from_millis(900),
            "a 300 ms limit ended after {took:?}"
        );
    }

    /// What a wait may rest for without overshooting its limit.
    #[test]
    fn a_limit_says_how_long_is_left_of_it() {
        let hour = Duration::from_secs(3600);
        let quiet = AgeRule::Quiet(hour);
        assert_eq!(
            quiet.remaining(Duration::from_secs(5 * 3600), Duration::from_secs(600)),
            Duration::from_secs(3000),
            "a quiet limit counts from the last progress, not from the start"
        );
        let wall = AgeRule::Wall(hour);
        assert_eq!(wall.remaining(Duration::from_secs(900), Duration::from_secs(3000)), Duration::from_secs(2700));
        assert_eq!(wall.remaining(hour * 2, Duration::ZERO), Duration::ZERO, "a limit that is past has none left");
    }

    /// The one script every stalling `tmux` is (t-18917): the shared fake's
    /// verbs, except that a verb with a `stall-<verb>` file beside the link
    /// writes `<verb> <pid>` to `stalled` and then sleeps for as many seconds as
    /// the file says — through `exec`, so the pid it wrote is the process that
    /// sleeps. Written once and run once before any test uses it, as
    /// [`shared_fake_tmux`] is and for the same reason; the warm run goes down
    /// the stalling road too, so that `sleep`'s own first exec is not inside a
    /// timed wait either. The shared fake is left as it is: the pane probe
    /// measures with it.
    #[cfg(target_os = "macos")]
    fn shared_stalling_tmux() -> &'static Path {
        static SCRIPT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        SCRIPT.get_or_init(|| {
            let home: &'static tempfile::TempDir = Box::leak(Box::new(
                tempfile::Builder::new()
                    .prefix("zo-stalling-tmux-")
                    .tempdir()
                    .expect("tempdir"),
            ));
            let script = home.path().join("tmux");
            std::fs::write(
                &script,
                "#!/bin/sh\n\
                 here=\"${0%/*}\"\n\
                 printf '%s\\n' \"$*\" >> \"$here/tmux.log\"\n\
                 if [ -f \"$here/stall-$1\" ]; then\n\
                 read -r seconds < \"$here/stall-$1\"\n\
                 printf '%s %s\\n' \"$1\" \"$$\" >> \"$here/stalled\"\n\
                 exec sleep \"$seconds\"\n\
                 fi\n\
                 case \"$1\" in\n\
                 split-window) echo '%9' ;;\n\
                 list-panes) cat \"$here/panes\" ;;\n\
                 kill-pane) : ;;\n\
                 esac\n",
            )
            .expect("write stalling tmux");
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
                    .expect("chmod");
            }
            std::fs::write(home.path().join("stall-warm"), "0\n").expect("warm stall");
            for _ in 0..50 {
                if std::process::Command::new(&script).arg("warm").output().is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            script
        })
    }

    /// A tmux whose `list-panes` takes five seconds — a first exec on a loaded
    /// machine — and one that answers nothing within any of these tests: a hung
    /// server (t-18917).
    #[cfg(target_os = "macos")]
    const STALLS: [(&str, &[(&str, u64)]); 2] = [
        ("a slow list-panes", &[("list-panes", 5)]),
        ("a silent tmux", &[("list-panes", 10), ("kill-pane", 10)]),
    ];

    /// A test's own stalling `tmux`, in a directory of its own where `%9`
    /// stands; each `(verb, seconds)` of its stalls sleeps that long before it
    /// answers.
    ///
    /// Dropping it ends whatever stalled and is still this process's child, so
    /// that a test that failed — or ran before the fix — leaves nothing
    /// sleeping beside the tests that run with it. Only an unreaped child is
    /// signalled: `waitpid` answers for nothing else, so a pid the system has
    /// handed on since is never touched.
    #[cfg(target_os = "macos")]
    struct StallingTmux {
        tmux: Tmux,
        directory: tempfile::TempDir,
    }

    #[cfg(target_os = "macos")]
    impl StallingTmux {
        fn new(stalls: &[(&str, u64)]) -> Self {
            let directory = tempfile::tempdir().expect("tempdir");
            std::fs::write(directory.path().join("panes"), "%9\n").expect("panes");
            for (verb, seconds) in stalls {
                std::fs::write(directory.path().join(format!("stall-{verb}")), format!("{seconds}\n"))
                    .expect("stall file");
            }
            let link = directory.path().join("tmux");
            std::os::unix::fs::symlink(shared_stalling_tmux(), &link).expect("link stalling tmux");
            Self {
                tmux: Tmux::at(link),
                directory,
            }
        }

        fn path(&self) -> &Path {
            self.directory.path()
        }

        /// Every call that stalled, as `(verb, pid)`.
        fn stalled(&self) -> Vec<(String, i32)> {
            std::fs::read_to_string(self.path().join("stalled"))
                .unwrap_or_default()
                .lines()
                .filter_map(|line| {
                    let (verb, pid) = line.split_once(' ')?;
                    Some((verb.to_string(), pid.trim().parse().ok()?))
                })
                .collect()
        }

        /// The pid of the first `verb` call that stalled, once there is one.
        fn stalled_on(&self, verb: &str) -> i32 {
            let until = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                if let Some((_, pid)) = self.stalled().into_iter().find(|(asked, _)| asked == verb) {
                    return pid;
                }
                assert!(std::time::Instant::now() < until, "tmux was not asked `{verb}` within 2 s");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        /// Every call that stalled is gone soon after `ended`: one the wait was
        /// still waiting for ends with the wait, and a `kill-pane` it stopped
        /// waiting for ends within its own bound.
        fn assert_nothing_outlives(&self, ended: std::time::Instant, case: &str) {
            use nix::sys::signal::kill;
            use nix::unistd::Pid;
            let slack = Duration::from_millis(250);
            for (verb, pid) in self.stalled() {
                let bound = if verb == "kill-pane" { TMUX_ASK_BOUND + slack } else { slack };
                let pid = Pid::from_raw(pid);
                while kill(pid, None).is_ok() && ended.elapsed() < bound {
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(
                    kill(pid, None).is_err(),
                    "{case}: the `{verb}` tmux (pid {pid}) still ran {:?} after the wait ended",
                    ended.elapsed()
                );
            }
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for StallingTmux {
        fn drop(&mut self) {
            use nix::sys::signal::{kill, Signal};
            use nix::sys::wait::{waitpid, WaitPidFlag, WaitStatus};
            use nix::unistd::Pid;
            for (_, pid) in self.stalled() {
                let pid = Pid::from_raw(pid);
                if matches!(waitpid(pid, Some(WaitPidFlag::WNOHANG)), Ok(WaitStatus::StillAlive)) {
                    let _ = kill(pid, Signal::SIGKILL);
                }
            }
        }
    }

    /// [`wait_for_result`] on a thread of its own, heard on a channel, so that a
    /// test can stop waiting for a wait that does not end — which is what a
    /// wait on a silent tmux did — and fail instead of hanging.
    #[cfg(target_os = "macos")]
    fn wait_aside(
        tmux: &Tmux,
        child: &Path,
        budget: PaneBudget,
        cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> std::sync::mpsc::Receiver<(PaneOutcome, std::time::Instant)> {
        let (tmux, child, cancel) = (tmux.clone(), child.to_path_buf(), std::sync::Arc::clone(cancel));
        let (tell, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let outcome = wait_for_result(&tmux, &child, "%9", budget, &|| {
                cancel.load(std::sync::atomic::Ordering::SeqCst)
            });
            let _ = tell.send((outcome, std::time::Instant::now()));
        });
        heard
    }

    /// A limit is kept whatever tmux does (t-18917). The wait asked tmux from
    /// inside its own loop with no limit on the ask, so a limit ended when the
    /// ask did: a 300 ms one at 3.26 s in the tests that ran together, and
    /// never with a tmux that does not answer.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_limit_is_kept_while_tmux_is_slow_or_silent() {
        for (case, stalls) in STALLS {
            let stalling = StallingTmux::new(stalls);
            let child = stalling.path().join("agent-40");
            std::fs::create_dir_all(&child).expect("mkdir");
            let never = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let started = std::time::Instant::now();
            let waiting = wait_aside(&stalling.tmux, &child, PaneBudget::Wall(Duration::from_millis(300)), &never);
            let (outcome, ended) = waiting
                .recv_timeout(Duration::from_secs(3))
                .unwrap_or_else(|_| panic!("{case}: a 300 ms limit had not ended the wait 3 s after it began"));
            assert_eq!(outcome, PaneOutcome::TimedOut, "{case}");
            let took = ended.duration_since(started);
            assert!(
                took >= Duration::from_millis(300) && took < Duration::from_millis(900),
                "{case}: a 300 ms limit ended after {took:?}"
            );
            stalling.assert_nothing_outlives(ended, case);
        }
    }

    /// An answer that lands while tmux is being asked is heard as it lands
    /// (t-18917), not when the ask ends: it was heard 1.69 s late in the tests
    /// that ran together, and never with a tmux that does not answer.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_answer_that_lands_while_tmux_is_asked_is_heard_at_once() {
        for (case, stalls) in STALLS {
            let stalling = StallingTmux::new(stalls);
            let child = stalling.path().join("agent-41");
            std::fs::create_dir_all(&child).expect("mkdir");
            let never = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let waiting = wait_aside(&stalling.tmux, &child, PaneBudget::Wall(Duration::from_secs(60)), &never);
            stalling.stalled_on("list-panes");
            let landed = std::time::Instant::now();
            TeammateResult::new("agent-41", Exit::Ok)
                .write(&child)
                .expect("write result");
            let (outcome, heard) = waiting
                .recv_timeout(Duration::from_secs(3))
                .unwrap_or_else(|_| panic!("{case}: an answer that landed was not heard within 3 s"));
            assert!(matches!(outcome, PaneOutcome::Finished(_)), "{case}: {outcome:?}");
            let lag = heard.duration_since(landed);
            assert!(
                lag < Duration::from_millis(100),
                "{case}: the answer was heard {lag:?} after it landed"
            );
            stalling.assert_nothing_outlives(heard, case);
        }
    }

    /// A cancel raised while tmux is being asked ends the wait within one look
    /// (t-18917): the cancel is looked at every [`LOOK_EVERY`] at most, and the
    /// end's own `kill-pane` is waited for [`PANE_KILL_WAIT`] at most. It used to
    /// wait for the ask: five seconds for a slow tmux, for ever for a silent one.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_cancel_while_tmux_is_asked_ends_the_wait_within_a_look() {
        for (case, stalls) in STALLS {
            let stalling = StallingTmux::new(stalls);
            let child = stalling.path().join("agent-42");
            std::fs::create_dir_all(&child).expect("mkdir");
            let raised = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let waiting = wait_aside(&stalling.tmux, &child, PaneBudget::Wall(Duration::from_secs(60)), &raised);
            stalling.stalled_on("list-panes");
            let cancelled_at = std::time::Instant::now();
            raised.store(true, std::sync::atomic::Ordering::SeqCst);
            let (outcome, ended) = waiting
                .recv_timeout(Duration::from_secs(3))
                .unwrap_or_else(|_| panic!("{case}: a cancel had not ended the wait 3 s after it was raised"));
            assert_eq!(outcome, PaneOutcome::Cancelled, "{case}");
            let lag = ended.duration_since(cancelled_at);
            let one_look = LOOK_EVERY + PANE_KILL_WAIT + Duration::from_millis(250);
            assert!(lag < one_look, "{case}: a cancel took {lag:?} to end the wait");
            assert!(
                tmux_log(stalling.path()).iter().any(|line| line == "kill-pane -t %9"),
                "{case}: the cancelled child's pane was not ended"
            );
            stalling.assert_nothing_outlives(ended, case);
        }
    }

    /// A silent tmux holds a question no longer than its bound (t-18917). The
    /// question whether the pane stands — which a clock that does not listen
    /// asks where it is — is given up at [`TMUX_ASK_BOUND`] with the pane taken
    /// as standing, and a `kill-pane` is waited for [`PANE_KILL_WAIT`] and then
    /// left to finish within its own bound — its tmux still stalling when the
    /// call returns, which no clock on a loaded machine can blur. Both used to
    /// wait as long as tmux took.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_silent_tmux_holds_a_question_no_longer_than_its_bound() {
        let stalling = StallingTmux::new(STALLS[1].1);
        let asking = stalling.tmux.clone();
        let (tell, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let stands = asking.pane_exists("%9");
            let _ = tell.send((stands, started.elapsed(), std::time::Instant::now()));
        });
        let (stands, took, ended) = heard
            .recv_timeout(TMUX_ASK_BOUND + Duration::from_secs(2))
            .expect("a silent tmux held the question past its bound");
        assert!(stands, "a tmux that said nothing was read as a pane that is gone");
        assert!(
            took >= TMUX_ASK_BOUND && took < TMUX_ASK_BOUND + Duration::from_millis(500),
            "the question was given up after {took:?}"
        );
        stalling.assert_nothing_outlives(ended, "list-panes");

        let killing = stalling.tmux.clone();
        let (tell, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let ended_it = killing.kill_pane("%9");
            let _ = tell.send((ended_it, started.elapsed(), std::time::Instant::now()));
        });
        let (ended_it, took, ended) = heard
            .recv_timeout(TMUX_ASK_BOUND + Duration::from_secs(2))
            .expect("a silent tmux held kill-pane past its wait");
        assert!(!ended_it, "a kill-pane nobody answered was read as done");
        assert!(took >= PANE_KILL_WAIT, "kill-pane was waited for only {took:?}");
        // Where the wait ended is read off the tmux, not the clock (t-98328):
        // the clock read 687.9 ms on a loaded CI Mac for a wait that is 250 ms
        // and has no spawn inside it — the tmux is started on the ask's own
        // thread. The ask answers only once its tmux has exited or been ended
        // and reaped, so a `kill-pane` tmux that still stalls after
        // `kill_pane` returned proves the call stopped at its own
        // `PANE_KILL_WAIT` and waited neither for tmux's answer nor for the
        // ask's end at `TMUX_ASK_BOUND`.
        let pid = nix::unistd::Pid::from_raw(stalling.stalled_on("kill-pane"));
        assert!(
            nix::sys::signal::kill(pid, None).is_ok(),
            "kill-pane returned after {took:?}, only once its tmux (pid {pid}) had answered or been ended"
        );
        stalling.assert_nothing_outlives(ended, "kill-pane");
    }

    /// A spawn the system holds — a first exec it checks, a stuck
    /// `syspolicyd` — is not given up on and asked again beside itself
    /// (t-18917): a wait has one tmux question out at a time, so a held spawn
    /// costs it one thread, not one every few seconds. Given up at
    /// [`TMUX_ASK_BOUND`], the question was asked again at the next look that
    /// was due; with tmux asked every half second, five seconds would have
    /// asked it twice. No test can make the system hold a spawn, so the hold
    /// is stood in for by the ask itself (`held_spawns`, tests only).
    #[cfg(target_os = "macos")]
    #[test]
    fn a_held_spawn_is_not_asked_again_beside_itself() {
        let directory = tempfile::tempdir().expect("tempdir");
        let program = fake_tmux(directory.path(), "'%9'");
        tmux_ask::held_spawns::hold(program.as_os_str(), Duration::from_secs(12));
        let tmux = Tmux::at(&program);
        let child = directory.path().join("agent-43");
        std::fs::create_dir_all(&child).expect("mkdir");
        let cadence = Cadence {
            pane_ask_bare: Duration::from_millis(500),
            ..Cadence::STANDARD
        };
        let outcome = wait_with_cadence(
            &SystemWaitClock,
            &tmux,
            &child,
            "%9",
            1,
            PaneBudget::Wall(Duration::from_secs(5)),
            &|| false,
            &|| {},
            cadence,
        );
        assert_eq!(outcome, PaneOutcome::TimedOut);
        assert_eq!(
            tmux_ask::held_spawns::asked(program.as_os_str(), "list-panes"),
            1,
            "a held question was asked again beside itself"
        );
    }

    /// A tmux is asked in a process group of its own (t-18917), so that ending
    /// it ends what it started — the window's tmux is `sh` running `curl` in a
    /// subshell — and never this process's own group.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_tmux_is_asked_in_a_process_group_of_its_own() {
        use nix::unistd::{getpgid, getpgrp, Pid};
        let stalling = StallingTmux::new(STALLS[1].1);
        let asking = stalling.tmux.clone();
        std::thread::spawn(move || asking.pane_exists("%9"));
        let pid = Pid::from_raw(stalling.stalled_on("list-panes"));
        let group = getpgid(Some(pid)).expect("the stalled tmux's group");
        assert_eq!(group, pid, "the tmux does not lead a group of its own");
        assert_ne!(group, getpgrp(), "the tmux was asked in this process's own group");
    }

    /// The script of a CUTTING `tmux` (t-19898): a server that opens the pane of
    /// a `split-window` first — it writes the pane into its table, `panes`, with
    /// the command the pane started with — and answers after, or never. Every
    /// verb stalls as the stalling fake's do (a `stall-<verb>` file writes
    /// `<verb> <pid>` to `stalled` and sleeps through `exec`), and a
    /// `delay-<verb>` file sleeps and then answers. The other switches are one
    /// file each beside the link: `refuse-split-window` (its words are the
    /// refusal), `silent-split-window` (cuts, exits 0, prints no id) and
    /// `no-start-command` (a `list-panes` that cannot print
    /// `#{pane_start_command}`, as the window's tmux cannot).
    #[cfg(target_os = "macos")]
    const CUTTING_TMUX: &str = r#"#!/bin/sh
here="${0%/*}"
printf '%s\n' "$*" >> "$here/tmux.log"
stall() {
  if [ -f "$here/stall-$1" ]; then
    read -r seconds < "$here/stall-$1"
    printf '%s %s\n' "$1" "$$" >> "$here/stalled"
    exec sleep "$seconds"
  fi
}
delay() {
  if [ -f "$here/delay-$1" ]; then
    read -r seconds < "$here/delay-$1"
    sleep "$seconds"
  fi
}
case "$1" in
split-window)
  if [ -f "$here/refuse-split-window" ]; then
    cat "$here/refuse-split-window" >&2
    exit 1
  fi
  read -r number < "$here/next"
  printf '%s\n' "$((number + 1))" > "$here/next"
  while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
  shift
  printf '%%%s %s\n' "$number" "$*" >> "$here/panes"
  stall split-window
  delay split-window
  if [ ! -f "$here/silent-split-window" ]; then
    printf '%%%s\n' "$number"
  fi
  ;;
list-panes)
  stall list-panes
  case "$*" in
  *pane_start_command*)
    if [ -f "$here/no-start-command" ]; then
      cut -d' ' -f1 "$here/panes"
    else
      cat "$here/panes"
    fi
    ;;
  *) cut -d' ' -f1 "$here/panes" ;;
  esac
  ;;
kill-pane)
  stall kill-pane
  while [ "$#" -gt 0 ] && [ "$1" != "-t" ]; do shift; done
  grep -v "^$2 " "$here/panes" > "$here/panes.next"
  mv "$here/panes.next" "$here/panes"
  ;;
warm) stall warm ;;
esac
"#;

    /// The one cutting `tmux`, written once and run once before any test uses
    /// it, as [`shared_stalling_tmux`] is and for the same reason.
    #[cfg(target_os = "macos")]
    fn shared_cutting_tmux() -> &'static Path {
        static SCRIPT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        SCRIPT.get_or_init(|| {
            let home: &'static tempfile::TempDir = Box::leak(Box::new(
                tempfile::Builder::new()
                    .prefix("zo-cutting-tmux-")
                    .tempdir()
                    .expect("tempdir"),
            ));
            let script = home.path().join("tmux");
            std::fs::write(&script, CUTTING_TMUX).expect("write cutting tmux");
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
                    .expect("chmod");
            }
            std::fs::write(home.path().join("stall-warm"), "0\n").expect("warm stall");
            for _ in 0..50 {
                if std::process::Command::new(&script).arg("warm").output().is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            script
        })
    }

    #[cfg(target_os = "macos")]
    impl StallingTmux {
        /// A cutting tmux ([`shared_cutting_tmux`]) whose table holds `panes`,
        /// one `%<id> <start command>` a line, and whose next pane is `%12`.
        /// `stalls` are `(verb, seconds)` as for [`Self::new`]; `files` are the
        /// other switches, `(name, contents)`.
        fn cutting(stalls: &[(&str, u64)], panes: &str, files: &[(&str, &str)]) -> Self {
            let directory = tempfile::tempdir().expect("tempdir");
            std::fs::write(directory.path().join("panes"), panes).expect("panes");
            std::fs::write(directory.path().join("next"), "12\n").expect("next pane");
            for (verb, seconds) in stalls {
                std::fs::write(directory.path().join(format!("stall-{verb}")), format!("{seconds}\n"))
                    .expect("stall file");
            }
            for (name, contents) in files {
                std::fs::write(directory.path().join(name), contents).expect("switch file");
            }
            let link = directory.path().join("tmux");
            std::os::unix::fs::symlink(shared_cutting_tmux(), &link).expect("link cutting tmux");
            Self {
                tmux: Tmux::at(link),
                directory,
            }
        }

        /// The ids in the table of panes the cutting tmux keeps.
        fn standing(&self) -> Vec<String> {
            std::fs::read_to_string(self.path().join("panes"))
                .unwrap_or_default()
                .lines()
                .filter_map(|line| line.split(' ').next().map(str::to_string))
                .collect()
        }

        /// Every call that stalled is gone within `within` of now: one a bound
        /// ended is ended by then, and none was left for a wait to find.
        fn assert_stalled_gone(&self, within: Duration, case: &str) {
            use nix::sys::signal::kill;
            use nix::unistd::Pid;
            let until = std::time::Instant::now() + within;
            for (verb, pid) in self.stalled() {
                let pid = Pid::from_raw(pid);
                while kill(pid, None).is_ok() && std::time::Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(kill(pid, None).is_err(), "{case}: the `{verb}` tmux (pid {pid}) still ran {within:?} after the split came back");
            }
        }
    }

    /// The panes of a window a split is opened in: the parent's own, and
    /// another helper's, which a given-up split must never close.
    #[cfg(target_os = "macos")]
    const A_WINDOW_BEFORE_THE_SPLIT: &str =
        "%1 /bin/zsh\n%7 /opt/zo --teammate /store/agent-other --model m\n";

    /// A split bound a test can afford, and long enough that a split which
    /// answers inside it is not taken for one that did not.
    #[cfg(target_os = "macos")]
    const TEST_SPLIT_BOUND: Duration = Duration::from_millis(400);

    /// The first child of a wave, run by a stand-in for zo.
    #[cfg(target_os = "macos")]
    fn split_of<'a>(directory: &'a Path, agent_id: &'a str) -> SplitSpec<'a> {
        SplitSpec {
            directory,
            agent_id,
            program: "/opt/zo",
            model: None,
            effort: None,
            wave_index: 0,
            resume_transcript: None,
        }
    }

    /// A split that came back, and when it began and came back.
    #[cfg(target_os = "macos")]
    struct SplitBack {
        fake: StallingTmux,
        child: PathBuf,
        answer: Result<String, String>,
        began: std::time::Instant,
        ended: std::time::Instant,
    }

    /// Open a pane for `agent-60` through a cutting tmux that `stalls`, with
    /// `bound` for the split, and hear `split` come back — or fail, as the
    /// test it is in, when it has not come back `within` the time it began. A
    /// split with no bound comes back when tmux does, which for a tmux that
    /// never answers is not within any `within`.
    #[cfg(target_os = "macos")]
    fn split_through(
        stalls: &[(&str, u64)],
        files: &[(&str, &str)],
        bound: Duration,
        within: Duration,
    ) -> SplitBack {
        let fake = StallingTmux::cutting(stalls, A_WINDOW_BEFORE_THE_SPLIT, files);
        let tmux = fake.tmux.clone().with_split_bound(bound);
        let child = fake.path().join("agent-60");
        std::fs::create_dir_all(&child).expect("mkdir");
        let (tell, heard) = std::sync::mpsc::channel();
        let began = std::time::Instant::now();
        {
            let child = child.clone();
            std::thread::spawn(move || {
                let answer = tmux.split(&split_of(&child, "agent-60"));
                let _ = tell.send((answer, std::time::Instant::now()));
            });
        }
        let (answer, ended) = heard.recv_timeout(within).unwrap_or_else(|_| {
            panic!("a split-window that tmux never answered was still waited for {within:?} after its {bound:?} bound")
        });
        SplitBack {
            fake,
            child,
            answer,
            began,
            ended,
        }
    }

    /// A split-window that tmux never answers is given up at its bound
    /// (t-19898), and what it started is gone with it. It ran as long as tmux
    /// stalled: `Command::output()` has no limit, so a hung server held the
    /// spawn of a helper for as long as it hung.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_split_that_tmux_never_answers_is_given_up_at_its_bound() {
        let back = split_through(
            &[("split-window", 10)],
            &[],
            TEST_SPLIT_BOUND,
            TEST_SPLIT_BOUND + Duration::from_secs(2),
        );
        let words = back.answer.clone().expect_err("a split nobody answered was read as a pane");
        let took = back.ended.duration_since(back.began);
        assert!(
            took >= TEST_SPLIT_BOUND && took < TEST_SPLIT_BOUND + Duration::from_millis(800),
            "a split was given up after {took:?}"
        );
        assert!(
            words.contains("split-window") && words.contains("400 ms"),
            "the words do not say what was given up, or when: {words}"
        );
        back.fake.assert_stalled_gone(Duration::from_millis(250), "an unanswered split");
    }

    /// A pane the server had already cut for a split that was given up is
    /// closed (t-19898): found by what it was started with — the helper's own
    /// id, which is the last word of the directory it was told to work in — and
    /// by that alone, so the parent's pane and another helper's stand.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_given_up_split_closes_the_pane_the_server_had_cut_for_it() {
        let back = split_through(
            &[("split-window", 10)],
            &[],
            TEST_SPLIT_BOUND,
            TEST_SPLIT_BOUND + Duration::from_secs(2),
        );
        let words = back.answer.clone().expect_err("a split nobody answered was read as a pane");
        let asked = tmux_log(back.fake.path());
        assert!(
            asked.iter().any(|line| line == "list-panes -F #{pane_id} #{pane_start_command}"),
            "tmux was not asked what each pane started with: {asked:?}"
        );
        assert_eq!(
            asked.iter().filter(|line| line.starts_with("kill-pane")).collect::<Vec<_>>(),
            ["kill-pane -t %12"],
            "the pane the server cut was not the one closed, or not the only one"
        );
        assert_eq!(back.fake.standing(), ["%1", "%7"], "a pane that was not this helper's was closed");
        assert!(words.contains("%12") && words.contains("closed"), "the words do not say what was closed: {words}");
    }

    /// A split that is given up withdraws its helper (t-19898): a pane the
    /// server opens after the parent stopped waiting finds the note before it
    /// finds a brief. The window answers a split after it has opened the pane,
    /// but a window that is busy opens it late — after the parent has gone — and
    /// nothing can be looked up then.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_given_up_split_withdraws_its_helper() {
        let back = split_through(
            &[("split-window", 10)],
            &[],
            TEST_SPLIT_BOUND,
            TEST_SPLIT_BOUND + Duration::from_secs(2),
        );
        assert!(
            split_given_up(&back.child),
            "a split that was given up left no note for a pane that opens late"
        );
    }

    /// The next brief a parent writes takes the note away (t-19898): a child
    /// that is cut again for the same helper — a resume — must not leave at
    /// once on the strength of an attempt that is over.
    #[test]
    fn a_brief_written_renews_what_a_given_up_split_withdrew() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join(SPLIT_GIVEN_UP_FILE), "").expect("note");
        assert!(split_given_up(directory.path()));
        Brief {
            version: PROTOCOL_VERSION,
            agent_id: "agent-61".to_string(),
            prompt: "Count the edges of the map.".to_string(),
            ..Brief::default()
        }
        .write(directory.path())
        .expect("write brief");
        assert!(
            !split_given_up(directory.path()),
            "a brief written after a given-up split left the helper withdrawn"
        );
    }

    /// A tmux that says nothing at all — to the split, to the look for the pane
    /// it may have cut, to a `kill-pane` — leaves no tmux of ours running
    /// (t-19898), is not asked to kill what it cannot be asked about, and the
    /// words say so. The look is given up at [`TMUX_ASK_BOUND`], so the split
    /// comes back one bound and one look after it began.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_tmux_that_answers_nothing_at_all_leaves_nothing_running() {
        let back = split_through(
            &[("split-window", 10), ("list-panes", 10), ("kill-pane", 10)],
            &[],
            TEST_SPLIT_BOUND,
            TEST_SPLIT_BOUND + TMUX_ASK_BOUND + Duration::from_secs(2),
        );
        let words = back.answer.clone().expect_err("a split nobody answered was read as a pane");
        let took = back.ended.duration_since(back.began);
        // The look was waited for, whole, after the split's own wait; and no
        // longer than that — the two bounds are all that holds the split.
        assert!(
            took >= TMUX_ASK_BOUND && took < TEST_SPLIT_BOUND + TMUX_ASK_BOUND + Duration::from_millis(800),
            "a split and the look for its pane were given up after {took:?}"
        );
        let asked = tmux_log(back.fake.path());
        assert!(
            !asked.iter().any(|line| line.starts_with("kill-pane")),
            "a pane was killed on a tmux that could not say which: {asked:?}"
        );
        let stalled: Vec<String> = back.fake.stalled().into_iter().map(|(verb, _)| verb).collect();
        assert_eq!(stalled, ["split-window", "list-panes"], "tmux was not asked exactly once for each");
        back.fake.assert_stalled_gone(Duration::from_millis(250), "a silent tmux");
        assert!(split_given_up(&back.child), "the helper was not withdrawn");
        assert!(words.contains("nor the look"), "the words do not say the look went unanswered: {words}");
    }

    /// A tmux that cannot say what a pane started with — the window's — gets
    /// the look and nothing more (t-19898). A pane that is new since the split
    /// began is not this helper's for being new: two splits run side by side, and
    /// the other's pane stands at the same moment. The note is what keeps that
    /// pane from working.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_tmux_that_cannot_say_what_a_pane_started_with_is_never_guessed_at() {
        let back = split_through(
            &[("split-window", 10)],
            &[("no-start-command", "")],
            TEST_SPLIT_BOUND,
            TEST_SPLIT_BOUND + Duration::from_secs(2),
        );
        let words = back.answer.clone().expect_err("a split nobody answered was read as a pane");
        let asked = tmux_log(back.fake.path());
        assert_eq!(asked.iter().filter(|line| line.starts_with("list-panes")).count(), 1, "{asked:?}");
        assert!(
            !asked.iter().any(|line| line.starts_with("kill-pane")),
            "a pane was closed that nothing said was this helper's: {asked:?}"
        );
        assert_eq!(back.fake.standing(), ["%1", "%7", "%12"]);
        assert!(split_given_up(&back.child), "the helper was not withdrawn");
        assert!(
            words.contains("withdrawn") && !words.contains("closed"),
            "the words claim a pane was closed: {words}"
        );
    }

    /// A split that cuts a pane and exits without its id is cleaned up the
    /// same way (t-19898): the pane is there and nobody holds its id, which is
    /// the one thing a `kill-pane` needs.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_split_that_cuts_a_pane_and_names_none_is_cleaned_up_too() {
        let fake = StallingTmux::cutting(
            &[],
            A_WINDOW_BEFORE_THE_SPLIT,
            &[("silent-split-window", "")],
        );
        let tmux = fake.tmux.clone().with_split_bound(Duration::from_secs(2));
        let child = fake.path().join("agent-62");
        std::fs::create_dir_all(&child).expect("mkdir");
        let words = tmux
            .split(&split_of(&child, "agent-62"))
            .expect_err("a split that named no pane was read as one");
        assert!(
            words.starts_with("tmux cut a pane and did not say which") && words.contains("%12"),
            "{words}"
        );
        assert!(
            tmux_log(fake.path()).iter().any(|line| line == "kill-pane -t %12"),
            "the pane that was cut with no id was left standing"
        );
        assert!(split_given_up(&child), "the helper was not withdrawn");
    }

    /// A refusal keeps tmux's words, asks nothing more, and withdraws its helper
    /// (t-19898). The window says why a pane could not be opened — an unattended
    /// login it could not confirm — and the agent that asked reads it; a tmux
    /// that refused has cut no pane, so none is looked for. But a refusal is not
    /// always the last word: the window's bridge refuses after its own deadline,
    /// "tmux: timed out waiting for the window", and an effect the window had
    /// already admitted may still finish — a pane opened after the parent was
    /// told no, whose child would run with nobody waiting.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_refused_split_keeps_tmuxs_words_asks_nothing_more_and_withdraws_its_helper() {
        for refusal in [
            "tmux: could not open a pane: an unattended worker cannot start",
            "tmux: timed out waiting for the window",
        ] {
            let fake = StallingTmux::cutting(
                &[],
                A_WINDOW_BEFORE_THE_SPLIT,
                &[("refuse-split-window", &format!("{refusal}\n"))],
            );
            let tmux = fake.tmux.clone().with_split_bound(Duration::from_secs(2));
            let child = fake.path().join("agent-63");
            std::fs::create_dir_all(&child).expect("mkdir");
            let words = tmux
                .split(&split_of(&child, "agent-63"))
                .expect_err("a refused split was read as a pane");
            assert_eq!(words, refusal);
            assert_eq!(tmux_log(fake.path()).len(), 1, "{refusal}: a refusal was followed by more questions");
            assert!(split_given_up(&child), "{refusal}: a refused split left its helper to a pane that opens late");
        }
    }

    /// A failed split leaves one note in its helper's own directory and makes no
    /// directory of its own (t-19898). The note has one fixed name that is
    /// written over, never added to: a refusal met three times for one helper
    /// leaves the one file, and the directory is the one the failed spawn had
    /// already made for the helper's brief — a directory that is not there is
    /// not made for a note.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_failed_split_leaves_one_note_in_its_helpers_directory_and_makes_no_directory() {
        let fake = StallingTmux::cutting(
            &[],
            A_WINDOW_BEFORE_THE_SPLIT,
            &[("refuse-split-window", "tmux: timed out waiting for the window\n")],
        );
        let tmux = fake.tmux.clone().with_split_bound(Duration::from_secs(2));
        let child = fake.path().join("agent-65");
        std::fs::create_dir_all(&child).expect("mkdir");
        for _ in 0..3 {
            tmux.split(&split_of(&child, "agent-65"))
                .expect_err("a refused split was read as a pane");
        }
        let left: Vec<String> = std::fs::read_dir(&child)
            .expect("the helper's directory")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, [SPLIT_GIVEN_UP_FILE], "a refused split left more than its one note: {left:?}");
        let nowhere = fake.path().join("agent-66");
        tmux.split(&split_of(&nowhere, "agent-66"))
            .expect_err("a refused split was read as a pane");
        assert!(!nowhere.exists(), "a failed split made a directory for its note");
    }

    /// A split that answers late but inside its bound is not given up
    /// (t-19898): a window that opens a pane in a second or two on a slow
    /// machine is a window that works, and the bound is there for the one that
    /// does not.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_slow_split_inside_its_bound_is_not_given_up() {
        let fake = StallingTmux::cutting(
            &[],
            A_WINDOW_BEFORE_THE_SPLIT,
            &[("delay-split-window", "0.6\n")],
        );
        let tmux = fake.tmux.clone().with_split_bound(Duration::from_secs(2));
        let child = fake.path().join("agent-64");
        std::fs::create_dir_all(&child).expect("mkdir");
        let began = std::time::Instant::now();
        let pane = tmux.split(&split_of(&child, "agent-64")).expect("a slow split was given up");
        let took = began.elapsed();
        assert_eq!(pane, "%12");
        assert!(
            took >= Duration::from_millis(600) && took < Duration::from_millis(1800),
            "a slow split took {took:?}"
        );
        assert_eq!(tmux_log(fake.path()).len(), 1, "a split that answered was followed by more questions");
        assert!(!split_given_up(&child), "a split that answered withdrew its helper");
    }

    /// The bound production runs a split under is the split's own, above the
    /// bound of a question (t-19898).
    #[test]
    fn the_production_bound_is_a_split_bound_above_the_bound_of_a_question() {
        assert_eq!(Tmux::on_path().split_bound, TMUX_SPLIT_BOUND);
        assert_eq!(Tmux::at("/opt/tmux").split_bound, TMUX_SPLIT_BOUND);
        assert!(TMUX_SPLIT_BOUND > TMUX_ASK_BOUND);
    }

    /// A child's channel as its parent meets it: it takes connections and says
    /// nothing unasked. Each connection is read to its end on a thread of its
    /// own, so one that is held open blocks nobody.
    fn stand_silent_channel(child: &Path) {
        use std::io::Read as _;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        ChannelCoordinates {
            addr: listener.local_addr().expect("addr").to_string(),
            token: None,
            session_id: "child-session".to_string(),
        }
        .write(&child.join(CHANNEL_FILE))
        .expect("write channel file");
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut stream = stream;
                    let mut sink = [0_u8; 64];
                    while stream.read(&mut sink).is_ok_and(|read| read > 0) {}
                });
            }
        });
    }

    /// A measurement, not a check: what three helpers working in panes cost
    /// their parent, and how soon their answers are heard (t-17057).
    /// `tools/tui-bench/pane_probe.py` runs it before and after a change to the
    /// wait and reads the CPU of this process between the two markers it prints.
    ///
    /// `PANE_PROBE_DIR` is where the fake tmux keeps its log,
    /// `PANE_PROBE_SECONDS` how long the children work (default 20),
    /// `PANE_PROBE_ROUNDS` how many times an answer is landed at another phase
    /// of a quarter second (default 8), and `PANE_PROBE_CHANNELS=1` gives each
    /// child a channel, as a child of this zo has one.
    #[test]
    #[ignore = "a measurement: run by tools/tui-bench/pane_probe.py"]
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::too_many_lines
    )] // a percentile index over a few dozen samples; one measurement, two phases
    fn pane_probe_three_helpers_at_work() {
        let Some(base) = std::env::var_os("PANE_PROBE_DIR").map(PathBuf::from) else {
            return;
        };
        let number = |name: &str, default: u64| {
            std::env::var(name)
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(default)
        };
        let seconds = number("PANE_PROBE_SECONDS", 20);
        let rounds = number("PANE_PROBE_ROUNDS", 8);
        let channels = std::env::var("PANE_PROBE_CHANNELS").is_ok_and(|value| value == "1");
        std::fs::create_dir_all(&base).expect("mkdir");
        let tmux = Tmux::at(fake_tmux(&base, "'%1' '%2' '%3'"));
        let tmux = &tmux;
        let say = |tag: &str, fields: &serde_json::Value| {
            println!("PANE_PROBE {tag} {fields}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
        };
        let stand = |name: String| {
            let child = base.join(name);
            std::fs::create_dir_all(&child).expect("mkdir child");
            if channels {
                stand_silent_channel(&child);
            }
            child
        };
        let hour = PaneBudget::Wall(Duration::from_secs(3600));

        let children: Vec<PathBuf> = (0..3).map(|n| stand(format!("work-{n}"))).collect();
        let asked_before = pane_asks(&base);
        say(
            "work_start",
            &serde_json::json!({ "children": 3, "seconds": seconds, "channels": channels }),
        );
        let started = std::time::Instant::now();
        std::thread::scope(|scope| {
            let waits: Vec<_> = children
                .iter()
                .enumerate()
                .map(|(n, child)| {
                    scope.spawn(move || wait_for_result(tmux, child, &format!("%{}", n + 1), hour, &|| false))
                })
                .collect();
            std::thread::sleep(Duration::from_secs(seconds));
            say(
                "work_end",
                &serde_json::json!({
                    "tmux_asks": pane_asks(&base) - asked_before,
                    "seconds": started.elapsed().as_secs_f64(),
                }),
            );
            for child in &children {
                TeammateResult::new("probe", Exit::Ok).write(child).expect("write result");
            }
            for wait in waits {
                assert!(matches!(wait.join().expect("the wait"), PaneOutcome::Finished(_)));
            }
        });

        let mut lags: Vec<f64> = Vec::new();
        for round in 0..rounds {
            let dirs: Vec<PathBuf> = (0..3).map(|n| stand(format!("round-{round}-{n}"))).collect();
            std::thread::scope(|scope| {
                let waits: Vec<_> = dirs
                    .iter()
                    .enumerate()
                    .map(|(n, child)| {
                        scope.spawn(move || {
                            let outcome = wait_for_result(tmux, child, &format!("%{}", n + 1), hour, &|| false);
                            (outcome, std::time::Instant::now())
                        })
                    })
                    .collect();
                std::thread::sleep(Duration::from_millis(300 + (round * 83) % 250));
                let landed: Vec<std::time::Instant> = dirs
                    .iter()
                    .map(|child| {
                        let at = std::time::Instant::now();
                        TeammateResult::new("probe", Exit::Ok).write(child).expect("write result");
                        at
                    })
                    .collect();
                for (wait, at) in waits.into_iter().zip(landed) {
                    let (outcome, heard) = wait.join().expect("the wait");
                    assert!(matches!(outcome, PaneOutcome::Finished(_)), "{outcome:?}");
                    lags.push(heard.duration_since(at).as_secs_f64() * 1000.0);
                }
            });
        }
        lags.sort_by(f64::total_cmp);
        let at = |share: f64| lags[(((lags.len() - 1) as f64) * share).round() as usize];
        say(
            "latency",
            &serde_json::json!({
                "samples": lags.len(),
                "p50_ms": at(0.5),
                "p90_ms": at(0.9),
                "max_ms": at(1.0),
            }),
        );
    }
}
