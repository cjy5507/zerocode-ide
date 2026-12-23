//! Core Bot identity, runtime binding, registry validation, and bounded
//! channel ring buffer types.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::{BotTurnWork, BotsError, SCHEMA_VERSION, zo_isolation};

/// Maximum bots permitted in a single workspace/user `BotRegistry`.
pub const MAX_BOTS: usize = 64;
/// Maximum byte/character length for a validated bot identifier.
pub const MAX_BOT_ID_LEN: usize = 48;
/// Maximum byte length for a bot's display name.
pub const MAX_BOT_NAME_LEN: usize = 64;
/// Maximum pending human messages retained for one bot, including paused messages.
pub const MAX_QUEUED_HUMAN_MESSAGES_PER_BOT: usize = 5;
/// How long one endpoint bot turn may run before its process group is stopped
/// (5 minutes). A fixed bound, not a setting; a relay hop is held to what is
/// left of the chain's own deadline.
pub const ZO_BOT_TURN_TIMEOUT_SECS: u64 = 300;
/// Longest endpoint base URL a bot may keep.
pub const MAX_ENDPOINT_URL_LEN: usize = 512;
/// Longest endpoint model name a bot may keep.
pub const MAX_ENDPOINT_MODEL_ID_LEN: usize = 128;
/// Maximum backup accounts a person may authorize on one BotBinding.
/// Chosen, not measured: 3 backups allow primary + 3 fallbacks (4 accounts total)
/// while bounding configuration validation and UI list height.
pub const MAX_BOT_BACKUP_ACCOUNTS: usize = 3;
/// Maximum automatic account failover transitions permitted within one bot turn.
/// Chosen, not measured: 1 hop (at most 2 total attempts) avoids spin loops during outages.
pub const MAX_ACCOUNT_FAILOVER_HOPS_PER_TURN: usize = 1;

/// Backing agent provider bound to a Bot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotProvider {
    Claude,
    Codex,
    Antigravity,
    Acp,
    /// One OpenAI-compatible endpoint the person names, reached by an isolated
    /// `zo` with no account login ([`BotSpec::custom_endpoint`]).
    #[serde(rename = "zo_endpoint")]
    ZoEndpoint,
}

/// Wire transport protocol selected for a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotWireKind {
    ClaudeStream,
    AppServer,
    Acp,
    Pending,
    ZoEndpoint,
}

impl BotProvider {
    /// Returns the structured wire protocol this provider uses when driven without a TTY.
    #[must_use]
    pub const fn wire_kind(self) -> BotWireKind {
        match self {
            Self::Claude => BotWireKind::ClaudeStream,
            Self::Codex => BotWireKind::AppServer,
            Self::Acp => BotWireKind::Acp,
            Self::Antigravity => BotWireKind::Pending,
            Self::ZoEndpoint => BotWireKind::ZoEndpoint,
        }
    }

    /// Whether the bot names its own endpoint instead of using a signed-in account.
    #[must_use]
    pub const fn uses_custom_endpoint(self) -> bool {
        matches!(self, Self::ZoEndpoint)
    }

    /// Whether multiple bot conversations share one OS child process on this provider.
    #[must_use]
    pub const fn supports_multiplexing(self) -> bool {
        matches!(self, Self::Codex | Self::Acp)
    }

    /// Whether the wire accepts mid-turn steering without cancelling the active turn.
    #[must_use]
    pub const fn supports_mid_turn_steer(self) -> bool {
        matches!(self, Self::Claude | Self::Codex)
    }

    /// Whether distinct accounts share one global slot and require serialization.
    #[must_use]
    pub const fn requires_slot_serialization(self) -> bool {
        matches!(self, Self::Antigravity)
    }
}

/// Cute avatar live mood state synchronized with CSS keyframe animations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotMood {
    #[default]
    Idle,
    Working,
    Waiting,
    Responded,
    Failed,
    Asleep,
}

/// Visual identity of a Bot character rendered with shared `<defs>` SVG primitives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotAppearance {
    pub shape: String,
    pub palette: String,
    #[serde(default)]
    pub mood: BotMood,
}

/// Bound provider, managed account (`short_profile_id`), model, reasoning effort, and ACP agent slug.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotRuntimeBinding {
    pub provider: BotProvider,
    #[serde(default)]
    pub account_id: Option<String>,
    pub model: String,
    #[serde(default)]
    pub effort: Option<String>,
    /// Cataloged ACP agent slug (`"opencode"`, `"gemini"`, `"goose"`) when `provider == Acp`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_agent_id: Option<String>,
    /// Opt-in same-provider backup account IDs for automatic `RateLimited` failover.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub backup_account_ids: Vec<String>,
    /// Opt-in YOLO mode: auto-approves tool permissions without asking. Always defaults to `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub yolo: bool,
}

impl BotRuntimeBinding {
    /// Validates binding model, provider-specific backup accounts, and deduplication.
    ///
    /// # Errors
    /// Returns [`BotsError`] if the model is empty or `backup_account_ids` violates provider/count/uniqueness rules.
    pub fn validate(&self) -> Result<(), BotsError> {
        if self.model.trim().is_empty() {
            return Err(BotsError::InvalidBindingModel(self.model.clone()));
        }
        if !matches!(self.provider, BotProvider::Claude | BotProvider::Codex) {
            if !self.backup_account_ids.is_empty() {
                return Err(BotsError::InvalidBackupAccounts(
                    "backup_accounts_unsupported_for_provider".to_string(),
                ));
            }
            return Ok(());
        }
        if self.backup_account_ids.len() > MAX_BOT_BACKUP_ACCOUNTS {
            return Err(BotsError::InvalidBackupAccounts(
                "too_many_backup_accounts".to_string(),
            ));
        }
        let primary = self
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let mut seen = HashSet::with_capacity(self.backup_account_ids.len());
        for raw in &self.backup_account_ids {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(BotsError::InvalidBackupAccounts(
                    "empty_backup_account_id".to_string(),
                ));
            }
            if primary == Some(trimmed) {
                return Err(BotsError::InvalidBackupAccounts(
                    "backup_matches_primary".to_string(),
                ));
            }
            if !seen.insert(trimmed) {
                return Err(BotsError::InvalidBackupAccounts(
                    "duplicate_backup_account".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// The one endpoint a [`BotProvider::ZoEndpoint`] bot talks to. It holds no API
/// key: a key lives only in the keychain item the window keeps for the bot, so
/// the registry file never carries one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotCustomEndpoint {
    pub base_url: String,
    pub model_id: String,
}

impl BotCustomEndpoint {
    /// # Errors
    /// Returns [`BotsError::InvalidCustomEndpoint`] for a URL or model name the
    /// isolated launch would refuse, or one past its length bound.
    pub fn validate(&self) -> Result<(), BotsError> {
        let refused = |reason: &str| Err(BotsError::InvalidCustomEndpoint(reason.to_string()));
        if self.base_url.len() > MAX_ENDPOINT_URL_LEN {
            return refused("the endpoint address is too long");
        }
        if self.model_id.len() > MAX_ENDPOINT_MODEL_ID_LEN {
            return refused("the endpoint model name is too long");
        }
        zo_isolation::validate_bot_endpoint(&self.base_url, &self.model_id)
            .map_err(|error| BotsError::InvalidCustomEndpoint(error.to_string()))
    }
}

/// Full persisted metadata for a single Bot (`< 4 KB` in RAM when idle).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotSpec {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub appearance: BotAppearance,
    pub binding: BotRuntimeBinding,
    #[serde(default)]
    pub workspace_path: Option<String>,
    /// `Some` exactly when the provider is [`BotProvider::ZoEndpoint`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_endpoint: Option<BotCustomEndpoint>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Validates a bot identifier (`[a-z0-9][a-z0-9_-]*`, 1..=48 chars, no path traversal).
///
/// # Errors
/// Returns [`BotsError::InvalidBotId`] if the identifier violates naming or safety rules.
pub fn validate_bot_id(id: &str) -> Result<(), BotsError> {
    if id.is_empty() || id.len() > MAX_BOT_ID_LEN {
        return Err(BotsError::InvalidBotId(id.to_string()));
    }
    let bytes = id.as_bytes();
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    let rest_ok = bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_');
    if !first_ok || !rest_ok {
        return Err(BotsError::InvalidBotId(id.to_string()));
    }
    Ok(())
}

impl BotSpec {
    /// Validates all structural constraints on a [`BotSpec`].
    ///
    /// # Errors
    /// Returns an explicit [`BotsError`] describing the invalid field.
    pub fn validate(&self) -> Result<(), BotsError> {
        validate_bot_id(&self.id)?;
        let trimmed_name = self.name.trim();
        if trimmed_name.is_empty() || self.name.len() > MAX_BOT_NAME_LEN {
            return Err(BotsError::InvalidBotName(self.name.clone()));
        }
        self.binding.validate()?;
        self.validate_acp_binding()?;
        self.validate_endpoint_binding()
    }

    fn validate_acp_binding(&self) -> Result<(), BotsError> {
        let acp_id = self
            .binding
            .acp_agent_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if self.binding.provider == BotProvider::Acp {
            match acp_id {
                Some(id) if crate::agent::acp_bot_wire_road(id).is_some() => Ok(()),
                other => Err(BotsError::InvalidAcpAgent(
                    other.unwrap_or_default().to_string(),
                )),
            }
        } else if let Some(id) = acp_id {
            Err(BotsError::InvalidAcpAgent(id.to_string()))
        } else {
            Ok(())
        }
    }

    /// An endpoint bot is exactly its endpoint: no account and no effort, and
    /// the model shown is the model called. Any other bot has no endpoint.
    fn validate_endpoint_binding(&self) -> Result<(), BotsError> {
        let refused = |reason: &str| Err(BotsError::InvalidCustomEndpoint(reason.to_string()));
        match (
            self.binding.provider.uses_custom_endpoint(),
            &self.custom_endpoint,
        ) {
            (false, None) => Ok(()),
            (false, Some(_)) => refused("only an endpoint bot has an endpoint"),
            (true, None) => refused("an endpoint bot needs an endpoint"),
            (true, Some(endpoint)) => {
                endpoint.validate()?;
                if self.binding.model.trim() != endpoint.model_id.trim() {
                    return Err(BotsError::InvalidBindingModel(self.binding.model.clone()));
                }
                let named = |value: &Option<String>| {
                    value
                        .as_deref()
                        .is_some_and(|value| !value.trim().is_empty())
                };
                if named(&self.binding.account_id) || named(&self.binding.effort) {
                    return refused("an endpoint bot has no account and no effort");
                }
                Ok(())
            }
        }
    }
}

/// Persisted Bot registry (`bots/registry.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotRegistry {
    pub schema_version: u32,
    #[serde(default)]
    pub bots: Vec<BotSpec>,
}

impl Default for BotRegistry {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            bots: Vec::new(),
        }
    }
}

impl BotRegistry {
    /// Validates schema version, registry capacity, every entry, and ID uniqueness.
    ///
    /// # Errors
    /// Returns [`BotsError`] on schema mismatch, capacity overflow, duplicate IDs, or invalid bot fields.
    pub fn validate(&self) -> Result<(), BotsError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(BotsError::UnsupportedSchemaVersion(self.schema_version));
        }
        if self.bots.len() > MAX_BOTS {
            return Err(BotsError::RegistryCapExceeded { max: MAX_BOTS });
        }
        let mut seen = HashSet::with_capacity(self.bots.len());
        for bot in &self.bots {
            bot.validate()?;
            if !seen.insert(bot.id.as_str()) {
                return Err(BotsError::DuplicateBotId(bot.id.clone()));
            }
        }
        Ok(())
    }

    /// Inserts a validated [`BotSpec`] if capacity and uniqueness allow.
    ///
    /// # Errors
    /// Returns [`BotsError`] if validation fails, capacity is full, or `bot.id` already exists.
    pub fn add_bot(&mut self, bot: BotSpec) -> Result<(), BotsError> {
        bot.validate()?;
        if self.bots.len() >= MAX_BOTS {
            return Err(BotsError::RegistryCapExceeded { max: MAX_BOTS });
        }
        if self.bots.iter().any(|existing| existing.id == bot.id) {
            return Err(BotsError::DuplicateBotId(bot.id));
        }
        self.bots.push(bot);
        Ok(())
    }

    /// Replaces an existing bot record in place by `bot.id`.
    ///
    /// # Errors
    /// Returns [`BotsError::BotNotFound`] or field validation error if invalid.
    pub fn update_bot(&mut self, bot: BotSpec) -> Result<(), BotsError> {
        bot.validate()?;
        let Some(slot) = self.bots.iter_mut().find(|existing| existing.id == bot.id) else {
            return Err(BotsError::BotNotFound(bot.id));
        };
        *slot = bot;
        Ok(())
    }

    /// Removes and returns a bot by `id`.
    ///
    /// # Errors
    /// Returns [`BotsError::BotNotFound`] when no bot matches `id`.
    pub fn remove_bot(&mut self, id: &str) -> Result<BotSpec, BotsError> {
        let Some(pos) = self.bots.iter().position(|existing| existing.id == id) else {
            return Err(BotsError::BotNotFound(id.to_string()));
        };
        Ok(self.bots.remove(pos))
    }

    /// Looks up a bot by `id`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&BotSpec> {
        self.bots.iter().find(|existing| existing.id == id)
    }
}

/// Origin category of a message inside a Bot channel transcript.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMessageKind {
    Human,
    Bot,
    PeerRelay,
    Agreement,
    Objection,
    Clarification,
    Addition,
    SystemHandoff,
    /// A turn that did not run: its text is why — its fixed reason's word
    /// ([`TurnFailure::word`]) — not the bot's words.
    TurnFailed,
    /// A turn the person stopped after it had changed a file or run a command:
    /// its metrics say which. It keeps no words: the window says who was stopped.
    TurnStopped,
    /// A member that had nothing new to add in an extra round of a room's
    /// discussion. It keeps no words: the window says who stood aside.
    DiscussionSkip,
    /// The chair's closing turn of a room's discussion, written as the labelled
    /// lines `relay::CONCLUSION_DIRECTIVE` asks for.
    DiscussionConclusion,
    /// The chair's first turn of a delegation: the plan that hands each member
    /// a share, written as the `DELEGATE:` lines behind the delegation card.
    DelegationPlan,
    /// A member's answer to its share whose turn went on to ask the person for
    /// something that was not granted: the words stand, and the member is
    /// marked as waiting on the person.
    DelegationWaiting,
    /// The chair's closing turn of a delegation, written as the four labelled
    /// lines `relay::RESULT_LABELS` asks for.
    DelegationResult,
    /// The saved per-member result of a room request, excluded from model history.
    RoomResult,
    /// Opaque reference to the checkout created from a room card. Never sent to a model.
    IdeWork,
}

/// Why a bot's turn did not run, as a routine's record, the room and the
/// bots' history keep it: one of a few fixed reasons the window words in the
/// person's language — never the words the turn failed with, since a CLI's
/// diagnostic may name an account or carry a token (review 1.1.200, round 3,
/// item 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnFailure {
    /// This connection cannot receive an attached image.
    ImageUnsupported,
    AttachmentAccess,
    InvalidPlan,
    MemberBusy,
    /// An independent lookup could not be run with the required restrictions.
    ResearchUnavailable,
    /// The person did not answer the bot's question or approval in time.
    Unanswered,
    /// The account the bot is bound to was not confirmed as the one its CLI
    /// would run as.
    Account,
    /// Anything else: the CLI did not start, failed, timed out or gave no answer.
    Run,
}

impl TurnFailure {
    /// The word a room keeps for it: the text of a `TurnFailed` line.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::ImageUnsupported => "image_unsupported",
            Self::AttachmentAccess => "attachment_access",
            Self::InvalidPlan => "invalid_plan",
            Self::MemberBusy => "member_busy",
            Self::ResearchUnavailable => "research_unavailable",
            Self::Unanswered => "unanswered",
            Self::Account => "account",
            Self::Run => "run",
        }
    }

    /// Read back from a `TurnFailed` line: any other text — a diagnostic an
    /// older build kept there included — reads as [`Self::Run`], never as
    /// itself.
    #[must_use]
    pub fn from_word(word: &str) -> Self {
        [
            Self::ImageUnsupported,
            Self::AttachmentAccess,
            Self::InvalidPlan,
            Self::MemberBusy,
            Self::ResearchUnavailable,
            Self::Unanswered,
            Self::Account,
        ]
        .into_iter()
        .find(|reason| reason.word() == word)
        .unwrap_or(Self::Run)
    }
}

/// Whether a saved human message may be sent without another person action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueuedMessageStatus {
    Pending,
    PausedTakeover,
    PausedTurnFailed,
    /// The person pressed Stop on the bot's turn: what they queued behind it
    /// waits for them to resume it.
    PausedStopped,
    StoppedOnRestart,
}

/// One message the person queued for a specific bot and room.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedHumanMessage {
    pub id: String,
    pub channel_id: String,
    pub bot_id: String,
    pub text: String,
    pub force_reanchor: bool,
    pub created_ms: i64,
    pub status: QueuedMessageStatus,
}

/// Live activity state reported while a Bot turn is executing tools or thinking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotActivityKind {
    #[default]
    Thinking,
    ReadingFile,
    Searching,
    EditingFile,
    RunningCommand,
    WaitingApproval,
    WritingReply,
}

impl BotActivityKind {
    /// Classifies a tool event (`kind`, `tool_name`) into a [`BotActivityKind`].
    #[must_use]
    pub fn from_tool_signal(kind: &str, tool_name: &str) -> Self {
        Self::classify_signal(tool_name)
            .or_else(|| Self::classify_signal(kind))
            .unwrap_or(Self::Thinking)
    }

    fn classify_signal(signal: &str) -> Option<Self> {
        let s = signal.trim().to_ascii_lowercase();
        if s.is_empty() {
            return None;
        }
        let has_token = |tokens: &[&str]| {
            s.split(|c: char| !c.is_alphanumeric())
                .any(|tok| tokens.contains(&tok))
        };

        if has_token(&["read", "cat", "ls", "readfile", "viewfile", "listdir"])
            || s.contains("read_file")
            || s.contains("view_file")
            || s.contains("list_dir")
        {
            return Some(Self::ReadingFile);
        }
        if has_token(&["search", "web", "grep", "glob", "find", "fetch"])
            || s.contains("search")
            || s.contains("grep")
            || s.contains("glob")
            || s.contains("fetch")
            || s.starts_with("web")
        {
            return Some(Self::Searching);
        }
        if has_token(&["edit", "write", "patch", "createfile", "applypatch"])
            || s.contains("create_file")
            || s.contains("apply_patch")
            || s.contains("patch")
            || s.contains("write")
            || s.starts_with("edit")
            || s.ends_with("edit")
        {
            return Some(Self::EditingFile);
        }
        if has_token(&["command", "bash", "sh", "pwsh", "powershell", "exec"])
            || s.contains("run_command")
            || s.contains("command")
            || s.contains("bash")
            || s.contains("pwsh")
            || s.contains("powershell")
            || s.contains("exec")
        {
            return Some(Self::RunningCommand);
        }
        None
    }
}

/// Actionable failure category classified from a Bot turn error detail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotTurnErrorKind {
    ImageUnsupported,
    AttachmentAccess,
    InvalidPlan,
    Unanswered,
    AuthRequired,
    RateLimited,
    CliMissing,
    EndpointUnreachable,
    TimedOut,
    ExecutionFailed,
}

impl BotTurnErrorKind {
    /// Classifies an error detail string (and account-mismatch flag) into a [`BotTurnErrorKind`].
    #[must_use]
    pub fn classify(detail: &str, is_account: bool) -> Self {
        if is_account {
            return Self::AuthRequired;
        }
        let lower = detail.to_ascii_lowercase();
        if [
            "rate limit",
            "usage limit",
            "usage_limit_reached",
            "429",
            "too many requests",
            "quota",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
        {
            return Self::RateLimited;
        }
        if [
            "auth",
            "login",
            "unauthorized",
            "401",
            "403",
            "signed in",
            "account",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
        {
            return Self::AuthRequired;
        }
        if ["not found on path", "not installed", "no such file"]
            .iter()
            .any(|needle| lower.contains(needle))
        {
            return Self::CliMissing;
        }
        if ["timed out", "timeout", "print_timeout"]
            .iter()
            .any(|needle| lower.contains(needle))
        {
            return Self::TimedOut;
        }
        if [
            "connection refused",
            "dns",
            "connect",
            "unreachable",
            "endpoint",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
        {
            return Self::EndpointUnreachable;
        }
        Self::ExecutionFailed
    }
}

/// Phase of a 2-wave room discussion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscussionPhase {
    Conversation,
    Review,
    /// Everyone is answering once, without a formal discussion.
    Replies,
    Opening,
    Rebuttal,
    Synthesizing,
    Done,
    Stopped,
}

/// File or line-range attachment sent from the composer into a Bot turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerAttachmentInput {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_start: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
}

/// Persisted attachment metadata stored on a [`ChannelMessage`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotMessageAttachmentMeta {
    pub display_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_start: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<u32>,
    pub byte_len: usize,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_rel_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_image: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_fingerprint: Option<String>,
}

/// Timing, tokens and work recorded for a completed Bot turn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotTurnMetrics {
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub warm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    /// What the turn did beside answering. Absent when it did nothing else, and
    /// on a road that reports no calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<BotTurnWork>,
}

/// Compact workspace snapshot surfaced alongside a Bot channel header.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotWorkspaceBrief {
    pub workspace_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub modified_count: usize,
    pub untracked_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hot_files: Vec<String>,
}

/// Single persisted event inside a channel transcript (`channels/<id>.jsonl`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelMessage {
    pub seq: u64,
    pub channel_id: String,
    pub sender_id: String,
    pub kind: ChannelMessageKind,
    pub text: String,
    #[serde(default)]
    pub reply_to_seq: Option<u64>,
    pub created_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<BotTurnMetrics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<BotMessageAttachmentMeta>>,
}

impl ChannelMessage {
    /// Adds the card for a confirmed plan at transport time only. The transcript
    /// keeps the original words, even after members have left the room.
    #[must_use]
    pub fn for_window(&self) -> impl Serialize + '_ {
        #[derive(Serialize)]
        struct WindowMessage<'a> {
            #[serde(flatten)]
            message: &'a ChannelMessage,
            #[serde(skip_serializing_if = "Option::is_none")]
            delegation_plan: Option<super::relay::DelegationPlanView<'a>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            room_result: Option<super::RoomResult>,
        }

        WindowMessage {
            message: self,
            room_result: (self.kind == ChannelMessageKind::RoomResult)
                .then(|| serde_json::from_str(&self.text).ok())
                .flatten(),
            delegation_plan: if self.kind == ChannelMessageKind::DelegationPlan {
                super::relay::delegation_plan_view(&self.text, None)
            } else {
                None
            },
        }
    }
}

/// Normalizes reported `input_tokens` into uncached input tokens for offline pricing.
/// Claude reports uncached `input_tokens` separately from `cache_read_input_tokens`;
/// Codex/OpenAI and Gemini report `input_tokens` inclusive of cached tokens.
/// Passing `provider: None` (for a deleted bot) classifies by model name directly.
#[must_use]
pub fn uncached_input_tokens(
    provider: Option<BotProvider>,
    model: &str,
    input: u64,
    cached: u64,
) -> u64 {
    match provider {
        Some(BotProvider::Claude) => input,
        Some(BotProvider::Codex) => input.saturating_sub(cached),
        Some(BotProvider::Antigravity | BotProvider::Acp | BotProvider::ZoEndpoint) | None => {
            if model.trim().to_ascii_lowercase().starts_with("claude") {
                input
            } else {
                input.saturating_sub(cached)
            }
        }
    }
}

/// Per-bot offline token and estimated USD cost rollup inside a room.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BotUsageRollupRow {
    pub bot_id: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub turns: usize,
    pub warm_turns: usize,
    pub priced_turns: usize,
    pub unpriced_turns: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_cost_usd: Option<f64>,
}

/// Offline token and estimated USD cost rollup across all bots in a room.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChannelUsageRollup {
    pub channel_id: String,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_cached_tokens: u64,
    pub total_turns: usize,
    pub warm_turns: usize,
    pub priced_turns: usize,
    pub unpriced_turns: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_cost_usd: Option<f64>,
    pub by_bot: Vec<BotUsageRollupRow>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bot(id: &str) -> BotSpec {
        BotSpec {
            id: id.to_string(),
            name: format!("Bot {id}"),
            summary: "Research and summarize project changes.".to_string(),
            appearance: BotAppearance {
                shape: "bloub".to_string(),
                palette: "emerald".to_string(),
                mood: BotMood::Idle,
            },
            binding: BotRuntimeBinding {
                provider: BotProvider::Codex,
                account_id: Some("profile-a1".to_string()),
                model: "gpt-6.2-astra".to_string(),
                effort: Some("high".to_string()),
                acp_agent_id: None,
                backup_account_ids: Vec::new(),
                yolo: false,
            },
            workspace_path: Some("/Users/dev/acme".to_string()),
            custom_endpoint: None,
            created_at_ms: 1_700_000_000_000,
            updated_at_ms: 1_700_000_000_000,
        }
    }

    fn endpoint_bot(id: &str, base_url: &str, model_id: &str) -> BotSpec {
        BotSpec {
            binding: BotRuntimeBinding {
                provider: BotProvider::ZoEndpoint,
                account_id: None,
                model: model_id.to_string(),
                effort: None,
                acp_agent_id: None,
                backup_account_ids: Vec::new(),
                yolo: false,
            },
            custom_endpoint: Some(BotCustomEndpoint {
                base_url: base_url.to_string(),
                model_id: model_id.to_string(),
            }),
            ..sample_bot(id)
        }
    }

    /// A failed turn's word is the name its reason is saved under, and any
    /// other text a room holds — an older build's diagnostic — reads as a
    /// run that failed, never as itself (review 1.1.200, round 3, item 5).
    #[test]
    fn a_turn_failure_reads_back_from_its_word_and_from_nothing_else() {
        for failure in [
            TurnFailure::Account,
            TurnFailure::Run,
            TurnFailure::MemberBusy,
            TurnFailure::AttachmentAccess,
            TurnFailure::ImageUnsupported,
            TurnFailure::InvalidPlan,
            TurnFailure::Unanswered,
        ] {
            assert_eq!(
                serde_json::to_string(&failure).expect("serialize"),
                format!("\"{}\"", failure.word())
            );
            assert_eq!(TurnFailure::from_word(failure.word()), failure);
        }
        assert_eq!(
            TurnFailure::from_word("agy exited with status 1: account"),
            TurnFailure::Run
        );
    }

    #[test]
    fn validates_bot_ids_and_rejects_traversal_or_uppercase() {
        assert!(validate_bot_id("bot-research_01").is_ok());
        assert!(validate_bot_id("a").is_ok());
        assert!(validate_bot_id(&"a".repeat(MAX_BOT_ID_LEN)).is_ok());

        for bad in [
            "",
            "../etc",
            "bot/sub",
            "BotUpper",
            "-leading-dash",
            "bot space",
            "bot.dot",
            &"a".repeat(MAX_BOT_ID_LEN + 1),
        ] {
            assert!(
                matches!(validate_bot_id(bad), Err(BotsError::InvalidBotId(_))),
                "expected invalid bot id for `{bad}`"
            );
        }
    }

    #[test]
    fn registry_enforces_cap_uniqueness_and_crud() {
        let mut reg = BotRegistry::default();
        for idx in 0..MAX_BOTS {
            reg.add_bot(sample_bot(&format!("bot-{idx:02}")))
                .expect("within registry cap");
        }
        assert_eq!(reg.bots.len(), MAX_BOTS);
        assert_eq!(
            reg.add_bot(sample_bot("bot-overflow")),
            Err(BotsError::RegistryCapExceeded { max: MAX_BOTS })
        );

        let mut dup_check = BotRegistry::default();
        dup_check.add_bot(sample_bot("bot-a")).expect("first ok");
        assert_eq!(
            dup_check.add_bot(sample_bot("bot-a")),
            Err(BotsError::DuplicateBotId("bot-a".to_string()))
        );

        let mut updated = sample_bot("bot-a");
        updated.name = "Renamed".to_string();
        dup_check.update_bot(updated).expect("update ok");
        assert_eq!(
            dup_check.get("bot-a").map(|b| b.name.as_str()),
            Some("Renamed")
        );
        assert!(dup_check.remove_bot("bot-a").is_ok());
        assert!(dup_check.get("bot-a").is_none());
    }

    #[test]
    fn provider_capability_matrix_matches_wire_and_acp_contract() {
        assert_eq!(BotProvider::Codex.wire_kind(), BotWireKind::AppServer);
        assert!(BotProvider::Codex.supports_multiplexing());
        assert!(BotProvider::Codex.supports_mid_turn_steer());
        assert!(!BotProvider::Codex.requires_slot_serialization());

        assert_eq!(BotProvider::Acp.wire_kind(), BotWireKind::Acp);
        assert!(BotProvider::Acp.supports_multiplexing());
        assert!(!BotProvider::Acp.supports_mid_turn_steer());

        assert_eq!(BotProvider::Claude.wire_kind(), BotWireKind::ClaudeStream);
        assert!(!BotProvider::Claude.supports_multiplexing());
        assert!(BotProvider::Claude.supports_mid_turn_steer());

        assert_eq!(BotProvider::Antigravity.wire_kind(), BotWireKind::Pending);
        assert!(BotProvider::Antigravity.requires_slot_serialization());

        // An endpoint bot is one on-demand process: no multiplexing, no steering, no slot.
        let endpoint = BotProvider::ZoEndpoint;
        assert_eq!(endpoint.wire_kind(), BotWireKind::ZoEndpoint);
        assert!(endpoint.uses_custom_endpoint());
        assert!(!endpoint.supports_multiplexing());
        assert!(!endpoint.supports_mid_turn_steer());
        assert!(!endpoint.requires_slot_serialization());
        for account_provider in [
            BotProvider::Claude,
            BotProvider::Codex,
            BotProvider::Antigravity,
            BotProvider::Acp,
        ] {
            assert!(!account_provider.uses_custom_endpoint());
        }
    }

    #[test]
    fn serde_uses_snake_case_everywhere() {
        let bot = sample_bot("bot-serde");
        let json = serde_json::to_string(&bot).expect("serialize");
        assert!(json.contains("\"created_at_ms\""));
        assert!(json.contains("\"account_id\""));
        assert!(json.contains("\"mood\":\"idle\""));
        assert!(json.contains("\"provider\":\"codex\""));
        let round_trip: BotSpec = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(round_trip, bot);
    }

    /// A registry written before endpoint bots existed has no `custom_endpoint`
    /// and no `zo_endpoint` provider, and must read back unchanged; a bot that
    /// has no endpoint writes none, so older files stay byte-compatible.
    #[test]
    fn a_registry_from_before_endpoint_bots_still_reads_and_writes_the_same() {
        let old = r#"{"id":"bot-old","name":"Old","summary":"s",
            "appearance":{"shape":"bloub","palette":"emerald"},
            "binding":{"provider":"claude","model":"auto"},
            "created_at_ms":1,"updated_at_ms":2}"#;
        let spec: BotSpec = serde_json::from_str(old).expect("an older registry entry reads");
        assert_eq!(spec.custom_endpoint, None);
        assert_eq!(spec.binding.provider, BotProvider::Claude);
        assert!(spec.validate().is_ok());
        let written = serde_json::to_value(&spec).expect("serialize");
        assert!(
            written.get("custom_endpoint").is_none(),
            "a bot without an endpoint writes no endpoint key"
        );
    }

    #[test]
    fn an_endpoint_bot_serializes_as_zo_endpoint_and_keeps_no_key() {
        let bot = endpoint_bot(
            "bot-local",
            "http://127.0.0.1:11434/v1",
            "qwen2.5-coder:14b",
        );
        let json = serde_json::to_value(&bot).expect("serialize");
        assert_eq!(json["binding"]["provider"], "zo_endpoint");
        assert_eq!(
            json["custom_endpoint"],
            serde_json::json!({
                "base_url": "http://127.0.0.1:11434/v1",
                "model_id": "qwen2.5-coder:14b",
            }),
            "the endpoint is its address and model name and nothing else: no key field exists"
        );
        let round_trip: BotSpec = serde_json::from_value(json).expect("deserialize");
        assert_eq!(round_trip, bot);
        assert_eq!(
            serde_json::to_string(&BotWireKind::ZoEndpoint).expect("serialize"),
            "\"zo_endpoint\""
        );
    }

    #[test]
    fn an_endpoint_bot_needs_a_valid_endpoint_and_no_other_bot_has_one() {
        let mut registry = BotRegistry::default();
        registry
            .add_bot(endpoint_bot(
                "bot-local",
                "http://127.0.0.1:11434/v1",
                "qwen2.5-coder:14b",
            ))
            .expect("a local endpoint bot is valid");
        // Plaintext to a public name is fine while no key rides on it.
        registry
            .add_bot(endpoint_bot(
                "bot-public",
                "http://models.example.com/v1",
                "m",
            ))
            .expect("a keyless public endpoint is valid");

        let mut missing = endpoint_bot("bot-missing", "http://127.0.0.1/v1", "m");
        missing.custom_endpoint = None;
        assert!(matches!(
            missing.validate(),
            Err(BotsError::InvalidCustomEndpoint(_))
        ));

        let mut stray = sample_bot("bot-stray");
        stray.custom_endpoint = Some(BotCustomEndpoint {
            base_url: "http://127.0.0.1/v1".to_string(),
            model_id: "m".to_string(),
        });
        assert!(matches!(
            stray.validate(),
            Err(BotsError::InvalidCustomEndpoint(_))
        ));

        for bad_url in [
            "",
            "ftp://models.example.com/v1",
            "http://user:secret@127.0.0.1/v1",
            "http://127.0.0.1/v1?token=x",
        ] {
            assert!(
                matches!(
                    endpoint_bot("bot-bad", bad_url, "m").validate(),
                    Err(BotsError::InvalidCustomEndpoint(_))
                ),
                "{bad_url:?}"
            );
        }
        for bad_model in ["a b", "https://x/y"] {
            assert!(
                matches!(
                    endpoint_bot("bot-bad", "http://127.0.0.1/v1", bad_model).validate(),
                    Err(BotsError::InvalidCustomEndpoint(_))
                ),
                "{bad_model:?}"
            );
        }
        let too_long_url = format!("http://127.0.0.1/{}", "a".repeat(MAX_ENDPOINT_URL_LEN));
        assert!(
            endpoint_bot("bot-long", &too_long_url, "m")
                .validate()
                .is_err()
        );
        let too_long_model = "m".repeat(MAX_ENDPOINT_MODEL_ID_LEN + 1);
        assert!(
            endpoint_bot("bot-long", "http://127.0.0.1/v1", &too_long_model)
                .validate()
                .is_err()
        );

        // What the form shows is what is called, and an endpoint bot has no account.
        let mut shown_differs = endpoint_bot("bot-shown", "http://127.0.0.1/v1", "real-model");
        shown_differs.binding.model = "other-model".to_string();
        assert!(matches!(
            shown_differs.validate(),
            Err(BotsError::InvalidBindingModel(_))
        ));
        let mut with_account = endpoint_bot("bot-acct", "http://127.0.0.1/v1", "m");
        with_account.binding.account_id = Some("profile-a1".to_string());
        assert!(with_account.validate().is_err());
        let mut with_effort = endpoint_bot("bot-eff", "http://127.0.0.1/v1", "m");
        with_effort.binding.effort = Some("high".to_string());
        assert!(with_effort.validate().is_err());
        // An empty account or effort is the same as none.
        let mut blank = endpoint_bot("bot-blank", "http://127.0.0.1/v1", "m");
        blank.binding.account_id = Some("  ".to_string());
        blank.binding.effort = Some(String::new());
        assert!(blank.validate().is_ok());
    }

    #[test]
    fn the_endpoint_turn_timeout_is_a_five_minute_constant() {
        assert_eq!(ZO_BOT_TURN_TIMEOUT_SECS, 300);
    }

    #[test]
    fn activity_kind_classifies_tool_signals_without_false_positives() {
        for tool in [
            "read",
            "read_file",
            "view_file",
            "cat",
            "ls",
            "list_dir",
            "Read",
        ] {
            assert_eq!(
                BotActivityKind::from_tool_signal("tool_use", tool),
                BotActivityKind::ReadingFile,
                "{tool}"
            );
        }
        for tool in [
            "search",
            "web",
            "grep",
            "glob",
            "find",
            "fetch",
            "WebSearch",
            "WebFetch",
        ] {
            assert_eq!(
                BotActivityKind::from_tool_signal("tool_use", tool),
                BotActivityKind::Searching,
                "{tool}"
            );
        }
        for tool in [
            "edit",
            "write",
            "patch",
            "create_file",
            "apply_patch",
            "MultiEdit",
        ] {
            assert_eq!(
                BotActivityKind::from_tool_signal("tool_use", tool),
                BotActivityKind::EditingFile,
                "{tool}"
            );
        }
        for tool in [
            "command",
            "bash",
            "sh",
            "pwsh",
            "powershell",
            "run_command",
            "exec",
        ] {
            assert_eq!(
                BotActivityKind::from_tool_signal("tool_use", tool),
                BotActivityKind::RunningCommand,
                "{tool}"
            );
        }
        assert_eq!(
            BotActivityKind::from_tool_signal("command", ""),
            BotActivityKind::RunningCommand
        );
        for fallback in ["", "list_tools", "show_status", "category", "thread"] {
            assert_eq!(
                BotActivityKind::from_tool_signal("thinking", fallback),
                BotActivityKind::Thinking,
                "{fallback}"
            );
        }
    }

    #[test]
    fn turn_error_kind_classifies_actionable_failures() {
        assert_eq!(
            BotTurnErrorKind::classify("unknown error", true),
            BotTurnErrorKind::AuthRequired
        );
        for msg in [
            "HTTP 401 unauthorized",
            "Please login to continue",
            "403 Forbidden",
            "Not signed in",
            "account mismatch",
        ] {
            assert_eq!(
                BotTurnErrorKind::classify(msg, false),
                BotTurnErrorKind::AuthRequired,
                "{msg}"
            );
        }
        for msg in [
            "HTTP 429 Too Many Requests",
            "rate limit exceeded",
            "quota exhausted",
            "The usage limit has been reached for your account",
            "usage_limit_reached",
        ] {
            assert_eq!(
                BotTurnErrorKind::classify(msg, false),
                BotTurnErrorKind::RateLimited,
                "{msg}"
            );
        }
        assert_eq!(
            BotTurnErrorKind::classify("server overloaded", false),
            BotTurnErrorKind::ExecutionFailed
        );
        for msg in [
            "codex not found on PATH",
            "claude CLI not installed",
            "no such file or directory",
        ] {
            assert_eq!(
                BotTurnErrorKind::classify(msg, false),
                BotTurnErrorKind::CliMissing,
                "{msg}"
            );
        }
        for msg in ["turn timed out", "request timeout", "print_timeout 300s"] {
            assert_eq!(
                BotTurnErrorKind::classify(msg, false),
                BotTurnErrorKind::TimedOut,
                "{msg}"
            );
        }
        for msg in [
            "connection refused",
            "DNS lookup failed",
            "failed to connect",
            "host unreachable",
            "bad endpoint",
        ] {
            assert_eq!(
                BotTurnErrorKind::classify(msg, false),
                BotTurnErrorKind::EndpointUnreachable,
                "{msg}"
            );
        }
        assert_eq!(
            BotTurnErrorKind::classify("exit code 1", false),
            BotTurnErrorKind::ExecutionFailed
        );
    }

    #[test]
    fn old_confirmed_plan_shows_the_executed_shares_only_on_the_wire() {
        let lead = "Example:\n```\nDELEGATE:\nbot-a: example only\n\n```";
        let tail = "~~~\nbot-a: another example\n~~~";
        let text = format!(
            "{lead}\n\n`DELEGATE:`\n1. @BOT-B：real\twork\n2) `bot-gone`: SKIP — (busy)\n{tail}"
        );
        let old = serde_json::json!({
            "seq": 7, "channel_id": "room-1", "sender_id": "chair", "kind": "delegation_plan",
            "text": text, "reply_to_seq": 6, "created_at_ms": 123456,
        });
        let message: ChannelMessage = serde_json::from_value(old.clone()).expect("old transcript");
        assert_eq!(serde_json::to_value(&message).unwrap(), old, "disk format");
        let mut expected = old;
        expected["delegation_plan"] = serde_json::json!({
            "lead": lead, "tail": tail,
            "shares": [
                { "id": "bot-b", "skipped": false, "text": "real work" },
                { "id": "bot-gone", "skipped": true, "text": "busy" },
            ],
        });
        let wire = serde_json::to_value(message.for_window()).expect("window message");
        assert_eq!(wire, expected, "raw text and metadata survive transport");

        let members = ["bot-a".into(), "bot-b".into(), "bot-gone".into()];
        let plan = crate::bots::parse_delegation_plan(&text, &members).expect("original room");
        assert_eq!(
            plan.assigned().collect::<Vec<_>>(),
            [("bot-b", "real work")]
        );
        assert!(crate::bots::parse_delegation_plan(&text, &members[..2]).is_none());
    }

    #[test]
    fn ordinary_messages_and_unreadable_plans_keep_only_the_original_words() {
        for (kind, text) in [
            ("bot", "DELEGATE:\nbot-a: work"),
            ("human", "DELEGATE:\nbot-a: work"),
            ("delegation_plan", "~~~\nDELEGATE:\nbot-a: example\n~~~"),
            ("delegation_plan", "DELEGATE:\nbot-a: work\nBOT-A: skip"),
            ("delegation_plan", "DELEGATE:\nbot-a: work\n\nBOT-A: again"),
            ("delegation_plan", "DELEGATE:\nbot-a: SKIP"),
            ("delegation_plan", "DELEGATE:\nbad id: work"),
        ] {
            let message: ChannelMessage = serde_json::from_value(serde_json::json!({
                "seq": 1, "channel_id": "room-1", "sender_id": "chair", "kind": kind,
                "text": text, "created_at_ms": 123456,
            }))
            .unwrap();
            let wire = serde_json::to_value(message.for_window()).unwrap();
            assert!(wire.get("delegation_plan").is_none(), "{kind}: {text}");
            assert_eq!(wire["text"], text);
        }
    }

    #[test]
    fn channel_message_preserves_backward_compat_and_skips_none_fields() {
        let old_jsonl = r#"{"seq":7,"channel_id":"room-1","sender_id":"bot-a","kind":"bot","text":"hello","reply_to_seq":6,"created_at_ms":123456}"#;
        let parsed: ChannelMessage = serde_json::from_str(old_jsonl).expect("old jsonl parses");
        assert_eq!(parsed.metrics, None);
        assert_eq!(parsed.attachments, None);

        let reserialized = serde_json::to_value(&parsed).expect("serialize");
        assert!(reserialized.get("metrics").is_none());
        assert!(reserialized.get("attachments").is_none());

        let with_meta = ChannelMessage {
            seq: 8,
            channel_id: "room-1".to_string(),
            sender_id: "bot-a".to_string(),
            kind: ChannelMessageKind::Bot,
            text: "checked /Users/dev/acme".to_string(),
            reply_to_seq: None,
            created_at_ms: 123_457,
            metrics: Some(BotTurnMetrics {
                duration_ms: 950,
                model: "gpt-6.2-astra".to_string(),
                warm: true,
                input_tokens: Some(120),
                output_tokens: Some(45),
                cached_tokens: Some(80),
                work: None,
            }),
            attachments: Some(vec![BotMessageAttachmentMeta {
                display_path: "/Users/dev/acme/src/lib.rs".to_string(),
                line_start: Some(10),
                line_end: Some(25),
                byte_len: 512,
                truncated: false,
                ..BotMessageAttachmentMeta::default()
            }]),
        };
        let json = serde_json::to_value(&with_meta).expect("serialize with meta");
        assert_eq!(json["metrics"]["duration_ms"], 950);
        assert_eq!(json["metrics"]["warm"], true);
        assert_eq!(
            json["attachments"][0]["display_path"],
            "/Users/dev/acme/src/lib.rs"
        );
        let round_trip: ChannelMessage = serde_json::from_value(json).expect("round trip");
        assert_eq!(round_trip, with_meta);

        let phase_json = serde_json::to_string(&DiscussionPhase::Synthesizing).expect("phase");
        assert_eq!(phase_json, "\"synthesizing\"");
        let brief = BotWorkspaceBrief {
            workspace_name: "acme".to_string(),
            branch: Some("main".to_string()),
            modified_count: 2,
            untracked_count: 1,
            hot_files: vec!["src/lib.rs".to_string()],
        };
        assert_eq!(
            serde_json::from_value::<BotWorkspaceBrief>(
                serde_json::to_value(&brief).expect("brief")
            )
            .expect("brief back"),
            brief
        );
    }

    #[test]
    fn uncached_input_tokens_normalizes_by_provider_and_model() {
        // Claude reports input_tokens already excluding cached tokens.
        assert_eq!(
            uncached_input_tokens(Some(BotProvider::Claude), "claude-opus-4-6", 1_000, 800),
            1_000
        );
        // Codex reports input_tokens inclusive of cached tokens.
        assert_eq!(
            uncached_input_tokens(Some(BotProvider::Codex), "gpt-5.4", 1_000, 800),
            200
        );
        assert_eq!(
            uncached_input_tokens(Some(BotProvider::Codex), "gpt-5.4", 500, 900),
            0
        );
        // Antigravity / Acp / ZoEndpoint / deleted bot (None) branch on claude vs non-claude model names.
        assert_eq!(
            uncached_input_tokens(
                Some(BotProvider::Antigravity),
                "claude-sonnet-4-6",
                1_200,
                900
            ),
            1_200
        );
        assert_eq!(
            uncached_input_tokens(Some(BotProvider::Antigravity), "gemini-3-pro", 1_200, 900),
            300
        );
        assert_eq!(
            uncached_input_tokens(Some(BotProvider::Acp), "gemini-2.5-pro", 2_000, 500),
            1_500
        );
        assert_eq!(
            uncached_input_tokens(None, "claude-opus-4-6", 1_000, 600),
            1_000
        );
        assert_eq!(uncached_input_tokens(None, "gpt-5.4", 1_000, 600), 400);
        assert_eq!(
            uncached_input_tokens(Some(BotProvider::ZoEndpoint), "claude-haiku-4-5", 400, 200),
            400
        );
        assert_eq!(
            uncached_input_tokens(Some(BotProvider::ZoEndpoint), "qwen3-coder", 400, 100),
            300
        );
    }

    #[test]
    fn acp_binding_requires_allowlisted_agent_id() {
        let mut bot = sample_bot("bot-acp");
        bot.binding = BotRuntimeBinding {
            provider: BotProvider::Acp,
            account_id: None,
            model: "auto".to_string(),
            effort: None,
            acp_agent_id: Some("opencode".to_string()),
            backup_account_ids: Vec::new(),
            yolo: false,
        };
        assert!(bot.validate().is_ok());

        for allowed in ["opencode", "gemini", "goose"] {
            bot.binding.acp_agent_id = Some(allowed.to_string());
            assert!(bot.validate().is_ok(), "{allowed} should validate");
        }

        for denied in [Some("bash"), Some("antigravity"), Some(""), None] {
            bot.binding.acp_agent_id = denied.map(str::to_string);
            let err = bot.validate().expect_err("denied acp agent must fail");
            assert_eq!(err.to_string(), "acp_agent_not_allowed");
        }
    }

    #[test]
    fn backup_account_ids_enforce_provider_cap_dedup_and_primary_exclusion() {
        let mut claude_bot = sample_bot("bot-claude-failover");
        claude_bot.binding.provider = BotProvider::Claude;
        claude_bot.binding.account_id = Some("acct-1".to_string());
        claude_bot.binding.backup_account_ids = vec![
            "acct-2".to_string(),
            "acct-3".to_string(),
            "acct-4".to_string(),
        ];
        assert!(claude_bot.validate().is_ok());

        let mut too_many = claude_bot.clone();
        too_many
            .binding
            .backup_account_ids
            .push("acct-5".to_string());
        assert_eq!(
            too_many.validate().unwrap_err().to_string(),
            "too_many_backup_accounts"
        );

        let mut dup = claude_bot.clone();
        dup.binding.backup_account_ids = vec!["acct-2".to_string(), "acct-2".to_string()];
        assert_eq!(
            dup.validate().unwrap_err().to_string(),
            "duplicate_backup_account"
        );

        let mut same_primary = claude_bot.clone();
        same_primary.binding.backup_account_ids = vec!["acct-1".to_string()];
        assert_eq!(
            same_primary.validate().unwrap_err().to_string(),
            "backup_matches_primary"
        );

        let mut codex_bot = sample_bot("bot-codex-failover");
        codex_bot.binding.provider = BotProvider::Codex;
        codex_bot.binding.backup_account_ids = vec!["profile-b1".to_string()];
        assert!(codex_bot.validate().is_ok());

        for unsupported in [
            BotProvider::Antigravity,
            BotProvider::Acp,
            BotProvider::ZoEndpoint,
        ] {
            let mut other = sample_bot("bot-unsupported");
            other.binding.provider = unsupported;
            other.binding.account_id = None;
            other.binding.effort = None;
            other.binding.acp_agent_id =
                (unsupported == BotProvider::Acp).then(|| "opencode".to_string());
            other.custom_endpoint =
                (unsupported == BotProvider::ZoEndpoint).then(|| BotCustomEndpoint {
                    base_url: "http://127.0.0.1:11434/v1".to_string(),
                    model_id: "gpt-6.2-astra".to_string(),
                });
            other.binding.backup_account_ids = vec!["acct-2".to_string()];
            assert_eq!(
                other.validate().unwrap_err().to_string(),
                "backup_accounts_unsupported_for_provider",
                "{unsupported:?} must reject backup_account_ids"
            );
        }
    }
}
