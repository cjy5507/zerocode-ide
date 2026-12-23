//! Pure domain model, persistent memory compiler, bounded peer-relay FSM, and
//! routine scheduler for ZeroCode Bots.
//!
//! The domain rules operate on explicit values and timestamps. `zo_isolation`
//! is a separate process-launch boundary that prepares files and a child environment.
//!
//! Wire & disk naming follows the crate-wide rule: **`snake_case` everywhere**.

pub mod memory;
pub mod model;
pub mod relay;
pub mod room;
pub mod routine;
pub mod work;
pub mod zo_isolation;

pub use memory::{
    CompiledTurnContext, MAX_MEMORY_BYTES, MAX_ROLE_BYTES, MemoryDocument, RoleDocument,
    SECTION_DECISIONS, SECTION_FACTS, SECTION_OPEN_THREADS, TurnContextCursor,
    compile_turn_context_for_session,
};
pub use model::{
    BotActivityKind, BotAppearance, BotCustomEndpoint, BotMessageAttachmentMeta, BotMood,
    BotProvider, BotRegistry, BotRuntimeBinding, BotSpec, BotTurnErrorKind, BotTurnMetrics,
    BotUsageRollupRow, BotWireKind, BotWorkspaceBrief, ChannelMessage, ChannelMessageKind,
    ChannelUsageRollup, ComposerAttachmentInput, DiscussionPhase,
    MAX_ACCOUNT_FAILOVER_HOPS_PER_TURN, MAX_BOT_BACKUP_ACCOUNTS, MAX_BOT_ID_LEN, MAX_BOT_NAME_LEN,
    MAX_BOTS, MAX_ENDPOINT_MODEL_ID_LEN, MAX_ENDPOINT_URL_LEN, MAX_QUEUED_HUMAN_MESSAGES_PER_BOT,
    QueuedHumanMessage, QueuedMessageStatus, TurnFailure, ZO_BOT_TURN_TIMEOUT_SECS,
    uncached_input_tokens,
};
pub use relay::{
    ChainClock, ChairTriageOutcome, DEFAULT_RESOURCE_LEASE_MS, DelegationOutcome, DelegationPlan,
    DelegationStatus, DiscussionRole, MAX_COMPACT_ROSTER_BYTES, MAX_PEER_REPLIES,
    MAX_PEER_REPLY_CHARS, MAX_REBUTTAL_SPEAKERS, MAX_RESOURCE_LOCKS, MAX_ROOM_MEMBERS,
    MAX_ROOM_TOPIC_CHARS, MAX_ROSTER_MEMORY_BYTES, MAX_ROSTER_ROLE_BYTES, MAX_ROSTER_TOTAL_BYTES,
    MAX_SHARE_CHARS, PlannedShare, RelayDecision, RelayDenyReason, RelayGuardState, ResourceKey,
    ResourceLease, ResourceLockTable, RosterMember, TurnHand, WINDING_DOWN_DIRECTIVE,
    build_compact_member_roster, build_compact_member_roster_with_hints, build_member_roster,
    chair_triage_input, classify_chair_triage_reply, delegation_input, delegation_ledger,
    delegation_member_kind, delegation_outcomes, delegation_split_input, delegation_turns,
    discussion_input, discussion_reply, discussion_turns, extra_round_max_turns, is_pass_reply,
    parallel_discussion_max_turns, parallel_opening_input, parse_delegation_plan,
    parse_mentioned_bot_ids, rebuttal_input, select_rebuttal_speakers, strip_solo_marker,
};
pub use room::{MemberOutcome, MemberState, RoomMode, RoomPreferences, RoomResult};
pub use routine::{
    FATIGUE_FAILURE_LIMIT, MAX_ACTIVE_ROUTINES, MAX_ROUTINES_TOTAL, MIN_INTERVAL_MS, RoutineRecord,
    RoutineScheduler, RoutineSpec, RoutineTickAction,
};
pub use work::{BotTurnWork, BotWorkList};

/// On-disk schema version for `bots/registry.json`.
pub const SCHEMA_VERSION: u32 = 1;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Domain errors for ZeroCode Bots pure logic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotsError {
    InvalidBotId(String),
    InvalidBotName(String),
    InvalidBindingModel(String),
    InvalidAcpAgent(String),
    InvalidBackupAccounts(String),
    InvalidCustomEndpoint(String),
    DuplicateBotId(String),
    BotNotFound(String),
    RegistryCapExceeded { max: usize },
    UnsupportedSchemaVersion(u32),
    RoleDocumentEmpty,
    RoleDocumentTooLarge { actual: usize, max: usize },
    HumanHandRequired,
    ResourceConflict { holder_bot_id: String },
    ResourceNotHeld,
    ResourceLockCapExceeded { max: usize },
    InvalidRoutineId(String),
    DuplicateRoutineId(String),
    RoutineNotFound(String),
    RoutineIntervalTooShort { actual_ms: i64, min_ms: i64 },
    ActiveRoutineCapExceeded { max: usize },
    TotalRoutineCapExceeded { max: usize },
}

impl std::fmt::Display for BotsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidBotId(id) => write!(f, "invalid bot id `{id}`"),
            Self::InvalidBotName(name) => write!(f, "invalid bot name `{name}`"),
            Self::InvalidBindingModel(model) => write!(f, "invalid binding model `{model}`"),
            Self::InvalidAcpAgent(_) => f.write_str("acp_agent_not_allowed"),
            Self::InvalidBackupAccounts(reason) => f.write_str(reason),
            Self::InvalidCustomEndpoint(reason) => write!(f, "invalid bot endpoint: {reason}"),
            Self::DuplicateBotId(id) => write!(f, "duplicate bot id `{id}`"),
            Self::BotNotFound(id) => write!(f, "bot not found `{id}`"),
            Self::RegistryCapExceeded { max } => {
                write!(f, "bot registry capacity exceeded (max {max})")
            }
            Self::UnsupportedSchemaVersion(ver) => {
                write!(f, "unsupported bots schema version `{ver}`")
            }
            Self::RoleDocumentEmpty => f.write_str("ROLE.md cannot be empty"),
            Self::RoleDocumentTooLarge { actual, max } => {
                write!(f, "ROLE.md size {actual} exceeds limit {max} bytes")
            }
            Self::HumanHandRequired => {
                f.write_str("this action requires direct human input (TurnHand::Person)")
            }
            Self::ResourceConflict { holder_bot_id } => {
                write!(f, "resource already leased by bot `{holder_bot_id}`")
            }
            Self::ResourceNotHeld => f.write_str("resource lease not held by caller"),
            Self::ResourceLockCapExceeded { max } => {
                write!(f, "resource lock table capacity exceeded (max {max})")
            }
            Self::InvalidRoutineId(id) => write!(f, "invalid routine id `{id}`"),
            Self::DuplicateRoutineId(id) => write!(f, "duplicate routine id `{id}`"),
            Self::RoutineNotFound(id) => write!(f, "routine not found `{id}`"),
            Self::RoutineIntervalTooShort { actual_ms, min_ms } => {
                write!(
                    f,
                    "routine interval {actual_ms}ms is below minimum {min_ms}ms"
                )
            }
            Self::ActiveRoutineCapExceeded { max } => {
                write!(f, "active routine capacity exceeded (max {max})")
            }
            Self::TotalRoutineCapExceeded { max } => {
                write!(f, "total routine capacity exceeded (max {max})")
            }
        }
    }
}

impl std::error::Error for BotsError {}

/// Deterministic 64-bit FNV-1a hash (pinned algorithm, compiler-independent).
#[must_use]
pub fn fnv1a_bytes(bytes: &[u8]) -> u64 {
    bytes.iter().fold(FNV_OFFSET_BASIS, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
    })
}
