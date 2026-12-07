//! Core Bot identity, runtime binding, registry validation, and bounded
//! channel ring buffer types.

use std::collections::{HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::{BotsError, SCHEMA_VERSION};

/// Maximum bots permitted in a single workspace/user `BotRegistry`.
pub const MAX_BOTS: usize = 64;
/// Default number of hot messages kept per channel in RAM.
pub const HOT_RING_CAP: usize = 200;
/// Maximum byte/character length for a validated bot identifier.
pub const MAX_BOT_ID_LEN: usize = 48;
/// Maximum byte length for a bot's display name.
pub const MAX_BOT_NAME_LEN: usize = 64;

/// Backing agent provider bound to a Bot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotProvider {
    Claude,
    Codex,
    Antigravity,
    Acp,
    LocalOpenai,
}

/// Wire transport protocol selected for a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotWireKind {
    ClaudeStream,
    AppServer,
    Acp,
    Pending,
}

impl BotProvider {
    /// Returns the structured wire protocol this provider uses when driven without a TTY.
    #[must_use]
    pub const fn wire_kind(self) -> BotWireKind {
        match self {
            Self::Claude => BotWireKind::ClaudeStream,
            Self::Codex => BotWireKind::AppServer,
            Self::Acp => BotWireKind::Acp,
            Self::Antigravity | Self::LocalOpenai => BotWireKind::Pending,
        }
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

/// Bound provider, managed account (`short_profile_id`), model, and reasoning effort.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotRuntimeBinding {
    pub provider: BotProvider,
    #[serde(default)]
    pub account_id: Option<String>,
    pub model: String,
    #[serde(default)]
    pub effort: Option<String>,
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
        if self.binding.model.trim().is_empty() {
            return Err(BotsError::InvalidBindingModel(self.binding.model.clone()));
        }
        Ok(())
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
    ApprovalRequest,
    ApprovalResolution,
    SystemHandoff,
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
}

/// Fixed-capacity hot ring buffer for in-RAM channel transcript entries.
#[derive(Clone, Debug)]
pub struct ChannelRing {
    cap: usize,
    items: VecDeque<ChannelMessage>,
    dropped_count: u64,
}

impl Default for ChannelRing {
    fn default() -> Self {
        Self::with_capacity(HOT_RING_CAP)
    }
}

impl ChannelRing {
    /// Creates a bounded ring buffer retaining at most `cap.max(1)` hot messages.
    #[must_use]
    pub fn with_capacity(cap: usize) -> Self {
        let bounded_cap = cap.max(1);
        Self {
            cap: bounded_cap,
            items: VecDeque::with_capacity(bounded_cap),
            dropped_count: 0,
        }
    }

    /// Pushes `msg`, evicting the oldest entry if the ring is already at capacity.
    pub fn push(&mut self, msg: ChannelMessage) {
        if self.items.len() >= self.cap && self.items.pop_front().is_some() {
            self.dropped_count = self.dropped_count.saturating_add(1);
        }
        self.items.push_back(msg);
    }

    /// Total number of messages evicted from RAM over the lifetime of this ring.
    #[must_use]
    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    /// Current number of hot messages resident in RAM.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` when no messages are buffered in RAM.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Iterates buffered messages from oldest to newest.
    pub fn iter(&self) -> impl Iterator<Item = &ChannelMessage> {
        self.items.iter()
    }

    /// Returns up to `limit` newest messages in chronological order.
    #[must_use]
    pub fn tail(&self, limit: usize) -> Vec<&ChannelMessage> {
        let keep = limit.min(self.items.len());
        let skip = self.items.len().saturating_sub(keep);
        self.items.iter().skip(skip).collect()
    }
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
            },
            workspace_path: Some("/Users/dev/acme".to_string()),
            created_at_ms: 1_700_000_000_000,
            updated_at_ms: 1_700_000_000_000,
        }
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
    }

    #[test]
    fn channel_ring_evicts_oldest_and_preserves_fifo_order() {
        let mut ring = ChannelRing::default();
        for seq in 0..250_u64 {
            ring.push(ChannelMessage {
                seq,
                channel_id: "ch-main".to_string(),
                sender_id: "bot-01".to_string(),
                kind: ChannelMessageKind::Bot,
                text: format!("msg-{seq}"),
                reply_to_seq: None,
                created_at_ms: 1_000 + i64::try_from(seq).expect("seq fits i64"),
            });
        }
        assert_eq!(ring.len(), HOT_RING_CAP);
        assert_eq!(ring.dropped_count(), 50);
        let first_seq = ring.iter().next().map(|m| m.seq);
        let last_seq = ring.tail(1).first().map(|m| m.seq);
        assert_eq!(first_seq, Some(50));
        assert_eq!(last_seq, Some(249));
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
}
