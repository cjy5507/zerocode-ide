//! Crash-safe on-disk persistence for ZeroCode Bots:
//! - `<config_root>/bots/registry.json` via `atomic_file::write_atomically`
//! - `<config_root>/bots/bots/<bot_id>/ROLE.md` sealed `0600` (`write_atomically_sealed`)
//! - `<config_root>/bots/bots/<bot_id>/MEMORY.md`
//! - `<config_root>/bots/pending_queue.json` sealed `0600`
//! - `<config_root>/bots/channels_meta.json` sealed `0600`: the names people gave
//!   their rooms; a room's id stays the ASCII file name it is kept under
//! - `<config_root>/bots/channels/<channel_id>.jsonl` append-only log with 8 KiB
//!   byte-boundary reverse chunk pagination (no `.idx` sidecar required)

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use zerocode_core::atomic_file::{write_atomically, write_atomically_sealed};
use zerocode_core::bots::model::validate_bot_id;
use zerocode_core::bots::{
    BotRegistry, BotSpec, ChannelMessage, MAX_MEMORY_BYTES, MAX_ROOM_MEMBERS, MAX_ROOM_TOPIC_CHARS,
    MemoryDocument, QueuedHumanMessage, QueuedMessageStatus, RoleDocument, RoomPreferences,
    RoutineScheduler, SECTION_DECISIONS, SECTION_FACTS, SECTION_OPEN_THREADS, TurnContextCursor,
    TurnHand, delegation_turns, extra_round_max_turns, fnv1a_bytes, parallel_discussion_max_turns,
};
#[cfg(test)]
use zerocode_core::bots::{RosterMember, build_member_roster};

const BOTS_DIR: &str = "bots";
const REGISTRY_FILE: &str = "registry.json";
const ROUTINES_FILE: &str = "routines.json";
const PENDING_QUEUE_FILE: &str = "pending_queue.json";
const CHANNELS_META_FILE: &str = "channels_meta.json";
const BOTS_SUBDIR: &str = "bots";
const CHANNELS_SUBDIR: &str = "channels";
const ROLE_FILE: &str = "ROLE.md";
const MEMORY_FILE: &str = "MEMORY.md";
pub(crate) const MEMORY_HEADINGS: [&str; 3] =
    [SECTION_FACTS, SECTION_DECISIONS, SECTION_OPEN_THREADS];
const WORKSPACE_SUBDIR: &str = "workspace";
const REVERSE_CHUNK_BYTES: u64 = 8_192;
pub(crate) const MAX_SINGLE_LINE_BYTES: usize = 16 * 1024 * 1024;
/// The most characters a person may give a room as its name.
pub(crate) const MAX_CHANNEL_NAME_CHARS: usize = 40;
/// The room every install has, which no name or meta file is needed for.
const MAIN_CHANNEL: &str = "ch-main";
/// How much of a typed name a generated room id may borrow: `ch-` and a
/// numbered suffix still fit the id's 48 bytes.
const MAX_ID_SLUG_CHARS: usize = 24;

/// Single reverse-paginated page from `channels/<channel_id>.jsonl`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ChannelPage {
    pub(crate) messages: Vec<ChannelMessage>,
    pub(crate) next_before_offset: Option<u64>,
    pub(crate) has_more: bool,
}

/// Persisted identity & working-memory docs read for a Bot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct BotDocsPayload {
    pub(crate) bot_id: String,
    pub(crate) role_md: String,
    pub(crate) memory_md: String,
    pub(crate) role_bytes: usize,
    pub(crate) memory_bytes: usize,
    pub(crate) cursor: TurnContextCursor,
}

pub(crate) fn bots_root(config_root: &Path) -> PathBuf {
    config_root.join(BOTS_DIR)
}

fn registry_path(config_root: &Path) -> PathBuf {
    bots_root(config_root).join(REGISTRY_FILE)
}

fn routines_path(config_root: &Path) -> PathBuf {
    bots_root(config_root).join(ROUTINES_FILE)
}

fn channels_meta_path(config_root: &Path) -> PathBuf {
    bots_root(config_root).join(CHANNELS_META_FILE)
}

fn bot_dir(config_root: &Path, bot_id: &str) -> Result<PathBuf, String> {
    validate_bot_id(bot_id).map_err(|err| err.to_string())?;
    Ok(bots_root(config_root).join(BOTS_SUBDIR).join(bot_id))
}

/// The folder a bot runs in when the person chose none: an empty one of its
/// own beside its docs (`bots/bots/<id>/workspace`), removed with the bot.
/// Never the window's config folder itself, which holds the account logins
/// and the shared Claude home (review 1.1.200, item 1) — nor wherever a link
/// standing in its place leads, which `create_dir_all` walks through: the
/// folder must resolve to itself under the config folder's real location, or
/// the turn refuses (round 2, item 4).
pub(crate) fn bot_workspace_dir(config_root: &Path, bot_id: &str) -> Result<PathBuf, String> {
    let dir = bot_dir(config_root, bot_id)?.join(WORKSPACE_SUBDIR);
    ensure_dir(&dir)?;
    let real = |path: &Path| {
        fs::canonicalize(path).map_err(|err| format!("failed resolving {}: {err}", path.display()))
    };
    let resolved = real(&dir)?;
    if resolved != bot_dir(&real(config_root)?, bot_id)?.join(WORKSPACE_SUBDIR) {
        return Err(format!(
            "bot `{bot_id}`'s own folder {} leads to {}; it runs only in that folder itself",
            dir.display(),
            resolved.display()
        ));
    }
    Ok(dir)
}

pub(crate) fn channel_path(config_root: &Path, channel_id: &str) -> Result<PathBuf, String> {
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    Ok(bots_root(config_root)
        .join(CHANNELS_SUBDIR)
        .join(format!("{channel_id}.jsonl")))
}

fn ensure_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|err| format!("failed creating {}: {err}", dir.display()))
}

pub(crate) fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        write_atomically_sealed(path, bytes, Some(0o600), |temp| {
            fs::set_permissions(temp, fs::Permissions::from_mode(0o600))
        })
        .map_err(|err| format!("failed writing {}: {err}", path.display()))
    }
    #[cfg(not(unix))]
    {
        write_atomically_sealed(path, bytes, None, |_| Ok(()))
            .map_err(|err| format!("failed writing {}: {err}", path.display()))
    }
}

/// Loads `bots/registry.json`, returning an empty validated registry if not yet created.
pub(crate) fn load_registry(config_root: &Path) -> Result<BotRegistry, String> {
    let path = registry_path(config_root);
    if !path.exists() {
        return Ok(BotRegistry::default());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|err| format!("failed reading {}: {err}", path.display()))?;
    let registry: BotRegistry =
        serde_json::from_str(&raw).map_err(|err| format!("invalid registry JSON: {err}"))?;
    registry.validate().map_err(|err| err.to_string())?;
    Ok(registry)
}

/// Atomically writes `bots/registry.json` after full domain validation.
pub(crate) fn save_registry(config_root: &Path, registry: &BotRegistry) -> Result<(), String> {
    registry.validate().map_err(|err| err.to_string())?;
    let dir = bots_root(config_root);
    ensure_dir(&dir)?;
    let bytes = serde_json::to_vec_pretty(registry)
        .map_err(|err| format!("failed serializing registry: {err}"))?;
    write_atomically(&registry_path(config_root), &bytes)
        .map_err(|err| format!("failed writing registry: {err}"))
}

/// Loads `bots/routines.json`, returning an empty scheduler if not yet saved.
pub(crate) fn load_routines(config_root: &Path) -> Result<RoutineScheduler, String> {
    let bytes = match fs::read(routines_path(config_root)) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RoutineScheduler::default());
        }
        Err(_) => return Err("routines_unavailable".into()),
    };
    let schedule: RoutineScheduler =
        serde_json::from_slice(&bytes).map_err(|_| "routines_unavailable")?;
    let mut ids = BTreeSet::new();
    for record in schedule.list() {
        record.spec.validate().map_err(|_| "routines_unavailable")?;
        if !ids.insert(&record.spec.id) {
            return Err("routines_unavailable".into());
        }
    }
    Ok(schedule)
}

/// Atomically writes `bots/routines.json`.
pub(crate) fn save_routines(
    config_root: &Path,
    scheduler: &RoutineScheduler,
) -> Result<(), String> {
    let dir = bots_root(config_root);
    ensure_dir(&dir)?;
    let bytes = serde_json::to_vec_pretty(scheduler)
        .map_err(|err| format!("failed serializing routines: {err}"))?;
    write_atomically(&routines_path(config_root), &bytes)
        .map_err(|err| format!("failed writing routines: {err}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum QueueLoadWarning {
    PreservedAside,
    LeftUntouched,
    RestartNotSaved,
}

/// Loads the queue and stops pending entries before it can be used.
pub(crate) fn load_pending_human_queue(
    config_root: &Path,
) -> Result<(Vec<QueuedHumanMessage>, Option<QueueLoadWarning>), QueueLoadWarning> {
    let path = bots_root(config_root).join(PENDING_QUEUE_FILE);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(QueueLoadWarning::LeftUntouched),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), None)),
        Err(_) => return Err(QueueLoadWarning::LeftUntouched),
    }
    let raw = fs::read(&path).map_err(|_| QueueLoadWarning::LeftUntouched)?;
    let Ok(mut entries) = serde_json::from_slice::<Vec<QueuedHumanMessage>>(&raw) else {
        return if preserve_corrupt_queue(&path).is_ok() {
            Ok((Vec::new(), Some(QueueLoadWarning::PreservedAside)))
        } else {
            Err(QueueLoadWarning::LeftUntouched)
        };
    };
    let mut changed = false;
    for entry in &mut entries {
        if entry.status == QueuedMessageStatus::Pending {
            entry.status = QueuedMessageStatus::StoppedOnRestart;
            changed = true;
        }
    }
    let warning = (changed && save_pending_human_queue(config_root, &entries).is_err())
        .then_some(QueueLoadWarning::RestartNotSaved);
    Ok((entries, warning))
}

fn preserve_corrupt_queue(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let backup = path.with_file_name(format!("pending_queue.corrupt.{timestamp}.json"));
    // Reserve the name before renaming so an earlier backup is never replaced.
    drop(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&backup)?,
    );
    if let Err(err) = fs::rename(path, &backup) {
        let _ = fs::remove_file(backup);
        return Err(err);
    }
    Ok(())
}

pub(crate) fn save_pending_human_queue(
    config_root: &Path,
    entries: &[QueuedHumanMessage],
) -> Result<(), String> {
    let dir = bots_root(config_root);
    ensure_dir(&dir)?;
    let bytes = serde_json::to_vec(entries)
        .map_err(|err| format!("failed encoding pending bot messages: {err}"))?;
    write_private_file(&dir.join(PENDING_QUEUE_FILE), &bytes)
}

/// Ensures default `ROLE.md` and `MEMORY.md` exist when creating a Bot.
pub(crate) fn ensure_bot_docs(
    config_root: &Path,
    bot: &BotSpec,
    initial_role: Option<&str>,
) -> Result<(), String> {
    let dir = bot_dir(config_root, &bot.id)?;
    ensure_dir(&dir)?;

    let role_path = dir.join(ROLE_FILE);
    if !role_path.exists() {
        let default_role = match initial_role {
            Some(text) if !text.trim().is_empty() => text.to_string(),
            _ => format!("# {}\n{}\n", bot.name, bot.summary),
        };
        let validated = RoleDocument::parse(&default_role).map_err(|err| err.to_string())?;
        write_private_file(&role_path, validated.as_str().as_bytes())?;
    }

    let mem_path = dir.join(MEMORY_FILE);
    if !mem_path.exists() {
        let rendered = MemoryDocument::default().render();
        write_atomically(&mem_path, rendered.as_bytes())
            .map_err(|err| format!("failed writing {}: {err}", mem_path.display()))?;
    }

    Ok(())
}

/// Removes a Bot's on-disk directory when deleted by the user.
pub(crate) fn remove_bot_dir(config_root: &Path, bot_id: &str) -> Result<(), String> {
    let dir = bot_dir(config_root, bot_id)?;
    if dir.exists() {
        fs::remove_dir_all(&dir)
            .map_err(|err| format!("failed removing {}: {err}", dir.display()))?;
    }
    Ok(())
}

/// Reads `ROLE.md` and `MEMORY.md` for `bot_id`.
pub(crate) fn read_bot_docs(config_root: &Path, bot_id: &str) -> Result<BotDocsPayload, String> {
    let dir = bot_dir(config_root, bot_id)?;
    let role_path = dir.join(ROLE_FILE);
    let mem_path = dir.join(MEMORY_FILE);

    let role_md = if role_path.exists() {
        fs::read_to_string(&role_path)
            .map_err(|err| format!("failed reading {}: {err}", role_path.display()))?
    } else {
        format!("# {bot_id}\nHelpful workspace assistant.\n")
    };
    let memory_md = if mem_path.exists() {
        fs::read_to_string(&mem_path)
            .map_err(|err| format!("failed reading {}: {err}", mem_path.display()))?
    } else {
        MemoryDocument::default().render()
    };

    Ok(BotDocsPayload {
        bot_id: bot_id.to_string(),
        role_bytes: role_md.len(),
        memory_bytes: memory_md.len(),
        role_md,
        memory_md,
        cursor: TurnContextCursor::default(),
    })
}

/// Prompt compilation tolerates a preamble and evicts old entries. A person's
/// edit must not silently discard either.
pub(crate) fn editable_memory(raw: &str) -> Result<MemoryDocument, String> {
    if let Some(first) = raw.lines().map(str::trim).find(|line| !line.is_empty())
        && !MEMORY_HEADINGS.contains(&first)
    {
        return Err("memory_heading_required".into());
    }
    let doc = MemoryDocument::parse(raw);
    if doc.rendered_len() > MAX_MEMORY_BYTES {
        return Err("memory_too_large".into());
    }
    Ok(doc)
}

/// Validates and atomically writes `ROLE.md` (0600) and, when `memory_md` is
/// `Some`, bounded `MEMORY.md`. When `memory_md` is `None`, `MEMORY.md` on disk
/// is never modified and is read only to populate the returned payload.
pub(crate) fn save_bot_docs(
    config_root: &Path,
    bot_id: &str,
    role_md: &str,
    memory_md: Option<&str>,
) -> Result<BotDocsPayload, String> {
    let dir = bot_dir(config_root, bot_id)?;
    ensure_dir(&dir)?;

    let validated_role = RoleDocument::parse(role_md).map_err(|err| err.to_string())?;
    let mem_path = dir.join(MEMORY_FILE);
    let rendered_mem = if let Some(raw_mem) = memory_md {
        editable_memory(raw_mem)?.render()
    } else if mem_path.exists() {
        fs::read_to_string(&mem_path)
            .map_err(|err| format!("failed reading {}: {err}", mem_path.display()))?
    } else {
        MemoryDocument::default().render()
    };
    write_private_file(&dir.join(ROLE_FILE), validated_role.as_str().as_bytes())?;
    if memory_md.is_some() {
        write_atomically(&mem_path, rendered_mem.as_bytes())
            .map_err(|err| format!("failed writing MEMORY.md: {err}"))?;
    }

    Ok(BotDocsPayload {
        bot_id: bot_id.to_string(),
        role_bytes: validated_role.as_str().len(),
        memory_bytes: rendered_mem.len(),
        role_md: validated_role.as_str().to_string(),
        memory_md: rendered_mem,
        cursor: TurnContextCursor::default(),
    })
}

/// What a room carries beyond its id: the name its person gave it, and when it
/// was made (the order the window lists new rooms in).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ChannelMeta {
    #[serde(default, skip_serializing_if = "RoomPreferences::is_default")]
    pub(crate) preferences: RoomPreferences,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) created_ms: Option<i64>,
    /// The bots that talk in this room, in order: the first is the chair, who
    /// opens a discussion and closes it. Fewer than two means a room of one bot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) member_bot_ids: Vec<String>,
    // Older files omitted an explicitly empty list. Only a new, positive
    // marker can safely keep a main room following the registry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    registry_members: bool,
    /// What the room is about, in a line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) topic: Option<String>,
    /// Source message sequences already persisted into bot memory for this room.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) saved_memory_seqs: BTreeSet<u64>,
    /// Origin room and cutoff sequence when this room was forked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) forked_from: Option<ChannelForkOrigin>,
}

impl ChannelMeta {
    fn initial(id: &str) -> Self {
        Self {
            registry_members: id == MAIN_CHANNEL,
            ..Self::default()
        }
    }

    fn resolved(mut self, bots: &[String]) -> Self {
        if self.registry_members && bots.len() >= 2 {
            self.member_bot_ids = bots.to_vec();
        }
        self
    }
}

/// Origin room and cutoff sequence for a forked channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ChannelForkOrigin {
    pub(crate) channel_id: String,
    pub(crate) seq: u64,
}

/// Outcome returned after rewinding a room to `up_to_seq`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct RewindChannelOutcome {
    pub(crate) channel_id: String,
    pub(crate) up_to_seq: u64,
    pub(crate) removed_count: usize,
    pub(crate) has_undo_backup: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ChannelsMetaFile {
    #[serde(default)]
    channels: BTreeMap<String, ChannelMeta>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    retired_ids: BTreeSet<String>,
}

/// A room as the window lists it: the id it is kept under, and the name its
/// person gave it, if they gave one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct BotChannelInfo {
    pub(crate) id: String,
    pub(crate) preferences: RoomPreferences,
    pub(crate) display_name: Option<String>,
    pub(crate) topic: Option<String>,
    pub(crate) member_bot_ids: Vec<String>,
    pub(crate) discussion_max_turns: usize,
    pub(crate) extra_round_max_turns: usize,
    pub(crate) delegation_max_turns: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) saved_memory_seqs: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) forked_from: Option<ChannelForkOrigin>,
}

impl BotChannelInfo {
    fn of(id: String, meta: ChannelMeta) -> Self {
        let member_count = meta.member_bot_ids.len();
        Self {
            id,
            preferences: meta.preferences,
            display_name: meta.display_name,
            topic: meta.topic,
            member_bot_ids: meta.member_bot_ids,
            discussion_max_turns: parallel_discussion_max_turns(member_count),
            extra_round_max_turns: extra_round_max_turns(member_count),
            delegation_max_turns: usize::from(delegation_turns(member_count)),
            saved_memory_seqs: meta.saved_memory_seqs.into_iter().collect(),
            forked_from: meta.forked_from,
        }
    }
}

/// One writer at a time reads, changes and saves the names, so two rooms made
/// at once keep both.
static CHANNELS_META_LOCK: Mutex<()> = Mutex::new(());

/// A name as a room keeps it: no control or direction-changing characters, no
/// run of blanks, and 1 to [`MAX_CHANNEL_NAME_CHARS`] characters.
fn clean_channel_name(raw: &str) -> Result<String, String> {
    let bidi = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    if raw.chars().any(|c| c.is_control() || bidi(c)) {
        return Err("invalid channel name: it holds a control character".to_string());
    }
    let name = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > MAX_CHANNEL_NAME_CHARS {
        return Err(format!(
            "invalid channel name: it must be 1 to {MAX_CHANNEL_NAME_CHARS} characters"
        ));
    }
    Ok(name)
}

/// A room's topic as it is kept: one line, no control or direction-changing
/// characters, at most [`MAX_ROOM_TOPIC_CHARS`] characters; nothing at all is no topic.
fn clean_topic(raw: &str) -> Result<Option<String>, String> {
    let bidi = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    if raw
        .chars()
        .any(|c| (c.is_control() && !c.is_whitespace()) || bidi(c))
    {
        return Err("invalid room topic: it holds a control character".to_string());
    }
    let topic = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if topic.chars().count() > MAX_ROOM_TOPIC_CHARS {
        return Err(format!(
            "invalid room topic: it must be at most {MAX_ROOM_TOPIC_CHARS} characters"
        ));
    }
    Ok((!topic.is_empty()).then_some(topic))
}

/// Enforce the limit on new selections, never truncate a stored roster when
/// saving an unrelated change (a topic or a memory receipt).
fn clean_members(ids: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    ids.into_iter()
        .filter(|id| validate_bot_id(id).is_ok() && seen.insert(id.clone()))
        .collect()
}

fn selected_members(ids: &[String], known: &[String]) -> Result<Vec<String>, String> {
    if ids.len() > MAX_ROOM_MEMBERS {
        return Err(format!(
            "invalid room members: at most {MAX_ROOM_MEMBERS} bots may talk in one room"
        ));
    }
    let mut members = clean_members(ids.to_vec());
    if members.len() != ids.len() {
        return Err("invalid room members: a bot id is malformed or listed twice".to_string());
    }
    members.retain(|id| known.contains(id));
    Ok(members)
}

fn sanitize_channels_meta_file(file: ChannelsMetaFile) -> ChannelsMetaFile {
    let channels = file
        .channels
        .into_iter()
        .filter(|(id, _)| validate_bot_id(id).is_ok())
        .map(|(id, meta)| {
            let display_name = meta
                .display_name
                .and_then(|name| clean_channel_name(&name).ok());
            let registry_members =
                id == MAIN_CHANNEL && meta.registry_members && meta.member_bot_ids.is_empty();
            (
                id,
                ChannelMeta {
                    preferences: meta.preferences,
                    display_name,
                    created_ms: meta.created_ms,
                    registry_members,
                    member_bot_ids: clean_members(meta.member_bot_ids),
                    topic: meta
                        .topic
                        .and_then(|topic| clean_topic(&topic).ok().flatten()),
                    saved_memory_seqs: meta.saved_memory_seqs,
                    forked_from: meta
                        .forked_from
                        .filter(|origin| validate_bot_id(&origin.channel_id).is_ok()),
                },
            )
        })
        .collect();
    let retired_ids = file
        .retired_ids
        .into_iter()
        .filter(|id| id != MAIN_CHANNEL && validate_bot_id(id).is_ok())
        .collect();
    ChannelsMetaFile {
        channels,
        retired_ids,
    }
}

fn load_channels_meta_file_strict(config_root: &Path) -> Result<ChannelsMetaFile, String> {
    let path = channels_meta_path(config_root);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ChannelsMetaFile::default());
        }
        Err(_) => return Err("channels_meta_unreadable".to_string()),
    };
    let file =
        serde_json::from_str::<ChannelsMetaFile>(&raw).map_err(|_| "channels_meta_unreadable")?;
    Ok(sanitize_channels_meta_file(file))
}

/// Strictly loads `channels_meta.json`: returns an empty map only when the file
/// does not exist (`NotFound`), and fails closed with `"channels_meta_unreadable"`
/// when the file exists but cannot be read or parsed.
pub(crate) fn load_channels_meta_strict(
    config_root: &Path,
) -> Result<BTreeMap<String, ChannelMeta>, String> {
    load_channels_meta_file_strict(config_root).map(|file| file.channels)
}

fn save_channels_meta(
    config_root: &Path,
    channels: &BTreeMap<String, ChannelMeta>,
    retired_ids: &BTreeSet<String>,
) -> Result<(), String> {
    ensure_dir(&bots_root(config_root))?;
    let bytes = serde_json::to_vec_pretty(&ChannelsMetaFile {
        channels: channels.clone(),
        retired_ids: retired_ids.clone(),
    })
    .map_err(|err| format!("failed serializing channel names: {err}"))?;
    write_private_file(&channels_meta_path(config_root), &bytes)
}

fn list_channels_locked(
    config_root: &Path,
    meta: &BTreeMap<String, ChannelMeta>,
    retired_ids: &BTreeSet<String>,
) -> Vec<String> {
    let mut extra: BTreeSet<String> = meta.keys().cloned().collect();
    let dir = bots_root(config_root).join(CHANNELS_SUBDIR);
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && validate_bot_id(stem).is_ok()
                && !retired_ids.contains(stem)
            {
                extra.insert(stem.to_string());
            }
        }
    }
    extra.remove(MAIN_CHANNEL);
    let mut extra: Vec<String> = extra.into_iter().collect();
    extra.sort_by_key(|id| meta.get(id).and_then(|kept| kept.created_ms).unwrap_or(0));
    let mut rooms = vec![MAIN_CHANNEL.to_string()];
    rooms.extend(extra);
    rooms
}

/// Lists room ids: `ch-main` first, then each room that has a log or a name,
/// in the order they were made (rooms from before names, which have no time,
/// first, by id).
#[cfg(test)]
pub(crate) fn list_channels(config_root: &Path) -> Vec<String> {
    let _reader = CHANNELS_META_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let file = load_channels_meta_file_strict(config_root).unwrap_or_default();
    list_channels_locked(config_root, &file.channels, &file.retired_ids)
}

pub(crate) fn registry_bot_ids(registry: &BotRegistry) -> Vec<String> {
    registry.bots.iter().map(|bot| bot.id.clone()).collect()
}

/// Every room with the name its person gave it, defaulting `ch-main` to all
/// registered bots when no members were chosen for `ch-main` and
/// at least two bots are registered.
pub(crate) fn list_channel_infos_for_registry(
    config_root: &Path,
    registry: &BotRegistry,
) -> Vec<BotChannelInfo> {
    let ids = registry_bot_ids(registry);
    let _reader = CHANNELS_META_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Ok(mut file) = load_channels_meta_file_strict(config_root) else {
        // A damaged file is not evidence the person invited every bot,
        // but rooms with transcript files on disk still stay visible.
        let empty_meta = BTreeMap::new();
        let empty_retired = BTreeSet::new();
        return list_channels_locked(config_root, &empty_meta, &empty_retired)
            .into_iter()
            .map(|id| BotChannelInfo::of(id, ChannelMeta::default()))
            .collect();
    };
    list_channels_locked(config_root, &file.channels, &file.retired_ids)
        .into_iter()
        .map(|id| {
            let meta = file
                .channels
                .remove(&id)
                .unwrap_or_else(|| ChannelMeta::initial(&id));
            BotChannelInfo::of(id, meta.resolved(&ids))
        })
        .collect()
}

/// Every room with the name its person gave it.
pub(crate) fn list_channel_infos(config_root: &Path) -> Vec<BotChannelInfo> {
    list_channel_infos_for_registry(config_root, &BotRegistry::default())
}

/// The id a new room is kept under, chosen here and never from the name's own
/// characters: `ch-` and the name's ASCII letters and digits when it has any,
/// else a short number made of the name and the moment — numbered further when
/// another room already holds it.
fn new_channel_id(name: &str, now_ms: i64, taken: &BTreeSet<String>) -> String {
    let mut slug = String::new();
    let mut gap = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            if gap && !slug.is_empty() {
                slug.push('-');
            }
            gap = false;
            slug.push(c.to_ascii_lowercase());
        } else {
            gap = true;
        }
    }
    slug.truncate(MAX_ID_SLUG_CHARS);
    let slug = slug.trim_end_matches('-').to_string();
    let base = if slug.is_empty() {
        let mut seed = Vec::with_capacity(name.len() + 8);
        seed.extend_from_slice(name.as_bytes());
        seed.extend_from_slice(&now_ms.to_le_bytes());
        let hash = fnv1a_bytes(&seed);
        format!("ch-{:08x}", hash as u32)
    } else {
        format!("ch-{slug}")
    };
    let mut id = base.clone();
    let mut number = 2;
    while taken.contains(&id) {
        id = format!("{base}-{number}");
        number += 1;
    }
    id
}

/// Atomically creates a new room with name, topic, and members under
/// `CHANNELS_META_LOCK`. Refuses duplicate names/ids without modifying
/// existing rooms, never reuses a retired room id, and fails closed if
/// `channels_meta.json` cannot be read or parsed.
pub(crate) fn create_room(
    config_root: &Path,
    hand: TurnHand,
    raw_name: &str,
    edit: impl Into<RoomEdit>,
    member_bot_ids: &[String],
    known_bot_ids: &[String],
    now_ms: i64,
) -> Result<BotChannelInfo, String> {
    if hand != TurnHand::Person {
        return Err(zerocode_core::bots::BotsError::HumanHandRequired.to_string());
    }
    let name = clean_channel_name(raw_name)?;
    let edit = edit.into();
    let topic = clean_topic(&edit.topic)?;
    let preferences = edit.apply_to(RoomPreferences::default())?;
    let members = selected_members(member_bot_ids, known_bot_ids)?;

    let _writer = CHANNELS_META_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut file = load_channels_meta_file_strict(config_root)?;
    let existing: BTreeSet<String> =
        list_channels_locked(config_root, &file.channels, &file.retired_ids)
            .into_iter()
            .collect();
    if existing.contains(&name) {
        return Err(format!("channel_already_exists:{name}"));
    }
    if let Some((existing_id, _)) = file
        .channels
        .iter()
        .find(|(_, kept)| kept.display_name.as_deref() == Some(name.as_str()))
    {
        return Err(format!("channel_already_exists:{existing_id}"));
    }
    let mut taken = existing;
    taken.extend(file.retired_ids.iter().cloned());
    taken.insert(MAIN_CHANNEL.to_string());
    let id = if validate_bot_id(&name).is_ok() && !taken.contains(&name) {
        name.clone()
    } else {
        new_channel_id(&name, now_ms, &taken)
    };
    let made = ChannelMeta {
        preferences,
        display_name: Some(name),
        created_ms: Some(now_ms),
        registry_members: false,
        member_bot_ids: members,
        topic,
        forked_from: None,
        saved_memory_seqs: BTreeSet::new(),
    };
    file.channels.insert(id.clone(), made.clone());
    save_channels_meta(config_root, &file.channels, &file.retired_ids)?;
    Ok(BotChannelInfo::of(id, made))
}

/// A topic-only change (including promoting a chair) does not rewrite shared
/// memory. Check the version the editor opened under the same lock as the write.
#[derive(Debug, Deserialize)]
pub(crate) struct RoomPreferenceEdit {
    pub(crate) expected: RoomPreferences,
    pub(crate) value: RoomPreferences,
}

pub(crate) struct RoomEdit {
    pub(crate) topic: String,
    pub(crate) preferences: Option<RoomPreferenceEdit>,
}

impl<T: AsRef<str>> From<T> for RoomEdit {
    fn from(topic: T) -> Self {
        Self {
            topic: topic.as_ref().to_owned(),
            preferences: None,
        }
    }
}

pub(crate) const ROOM_PREFERENCES_CHANGED: &str = "room_preferences_changed";

impl RoomEdit {
    fn apply_to(self, current: RoomPreferences) -> Result<RoomPreferences, String> {
        let Some(change) = self.preferences else {
            return Ok(current);
        };
        if change.expected != current {
            return Err(ROOM_PREFERENCES_CHANGED.into());
        }
        change.value.validate()?;
        Ok(change.value)
    }
}

/// The person changes what a room carries: its name when they give one, its
/// topic, and which bots talk in it and in what order (the first is the chair).
/// Only the person's hand does it; the members are each listed once, at most
/// [`MAX_ROOM_MEMBERS`], and one that is not in `known_bot_ids` — a bot deleted
/// since the room was set up — drops out, so a deleted member never keeps the
/// rest from being saved; the room must already exist. Nothing is written
/// unless every part is accepted.
///
/// # Errors
/// [`zerocode_core::bots::BotsError::HumanHandRequired`] for any other hand, or
/// the words of the first part that was refused.
pub(crate) fn update_channel_meta(
    config_root: &Path,
    hand: TurnHand,
    channel_id: &str,
    display_name: Option<&str>,
    edit: impl Into<RoomEdit>,
    member_bot_ids: Option<&[String]>,
    known_bot_ids: &[String],
) -> Result<BotChannelInfo, String> {
    if hand != TurnHand::Person {
        return Err(zerocode_core::bots::BotsError::HumanHandRequired.to_string());
    }
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    let name = display_name.map(clean_channel_name).transpose()?;
    let edit = edit.into();
    let topic = clean_topic(&edit.topic)?;
    let members = member_bot_ids
        .map(|ids| selected_members(ids, known_bot_ids))
        .transpose()?;
    let _writer = CHANNELS_META_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut file = load_channels_meta_file_strict(config_root)?;
    if !list_channels_locked(config_root, &file.channels, &file.retired_ids)
        .iter()
        .any(|id| id == channel_id)
    {
        return Err(format!("channel `{channel_id}` not found"));
    }
    let kept = file
        .channels
        .entry(channel_id.to_string())
        .or_insert_with(|| ChannelMeta::initial(channel_id));
    kept.preferences = edit.apply_to(std::mem::take(&mut kept.preferences))?;
    if name.is_some() {
        kept.display_name = name;
    }
    kept.topic = topic;
    if let Some(members) = members {
        kept.registry_members = false;
        kept.member_bot_ids = members;
    }
    let info = BotChannelInfo::of(channel_id.to_string(), kept.clone().resolved(known_bot_ids));
    save_channels_meta(config_root, &file.channels, &file.retired_ids)?;
    Ok(info)
}

/// Counts exact non-empty lines in `channels/<channel_id>.jsonl` (`0` if absent).
pub(crate) fn count_channel_messages(
    config_root: &Path,
    channel_id: &str,
) -> Result<usize, String> {
    let path = channel_path(config_root, channel_id)?;
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(format!("failed opening {}: {err}", path.display())),
    };
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut count = 0_usize;
    loop {
        buf.clear();
        let read = reader
            .read_until(b'\n', &mut buf)
            .map_err(|err| format!("failed reading {}: {err}", path.display()))?;
        if read == 0 {
            break;
        }
        if buf.iter().any(|b| !b.is_ascii_whitespace()) {
            count = count.saturating_add(1);
        }
    }
    Ok(count)
}

fn channel_rewind_backup_path(config_root: &Path, channel_id: &str) -> Result<PathBuf, String> {
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    Ok(bots_root(config_root)
        .join(CHANNELS_SUBDIR)
        .join(format!("{channel_id}.rewind-backup.jsonl")))
}

fn channel_rewind_backup_meta_path(
    config_root: &Path,
    channel_id: &str,
) -> Result<PathBuf, String> {
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    Ok(bots_root(config_root)
        .join(CHANNELS_SUBDIR)
        .join(format!("{channel_id}.rewind-backup.meta.json")))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct RewindBackupMeta {
    up_to_seq: u64,
    #[serde(default)]
    saved_memory_seqs: BTreeSet<u64>,
}

fn remove_rewind_backup_files(config_root: &Path, channel_id: &str) -> Result<(), String> {
    let backup_path = channel_rewind_backup_path(config_root, channel_id)?;
    remove_file_ignoring_not_found(&backup_path)?;
    let meta_path = channel_rewind_backup_meta_path(config_root, channel_id)?;
    remove_file_ignoring_not_found(&meta_path)?;
    Ok(())
}

fn remove_file_ignoring_not_found(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("failed removing {}: {err}", path.display())),
    }
}

/// Checks whether `source_seq` in `channel_id` has already been saved into bot memory.
pub(crate) fn is_memory_seq_saved(
    config_root: &Path,
    channel_id: &str,
    source_seq: u64,
) -> Result<bool, String> {
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    let _reader = CHANNELS_META_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let file = load_channels_meta_file_strict(config_root)?;
    Ok(file
        .channels
        .get(channel_id)
        .is_some_and(|meta| meta.saved_memory_seqs.contains(&source_seq)))
}

/// Persists `source_seq` in `ChannelMeta.saved_memory_seqs` for `channel_id`.
/// Returns `Ok(false)` when already recorded (idempotent).
pub(crate) fn record_saved_memory_seq(
    config_root: &Path,
    hand: TurnHand,
    channel_id: &str,
    source_seq: u64,
) -> Result<bool, String> {
    if hand != TurnHand::Person {
        return Err(zerocode_core::bots::BotsError::HumanHandRequired.to_string());
    }
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    let _writer = CHANNELS_META_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut file = load_channels_meta_file_strict(config_root)?;
    if !list_channels_locked(config_root, &file.channels, &file.retired_ids)
        .iter()
        .any(|id| id == channel_id)
    {
        return Err("channel_not_found".to_string());
    }
    let entry = file
        .channels
        .entry(channel_id.to_string())
        .or_insert_with(|| ChannelMeta::initial(channel_id));
    if !entry.saved_memory_seqs.insert(source_seq) {
        return Ok(false);
    }
    save_channels_meta(config_root, &file.channels, &file.retired_ids)?;
    Ok(true)
}

fn current_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn unique_fork_channel_id(name: Option<&str>, now_ms: i64, taken: &BTreeSet<String>) -> String {
    if let Some(clean_name) = name {
        return new_channel_id(clean_name, now_ms, taken);
    }
    let base = format!("ch-fork-{now_ms}");
    if validate_bot_id(&base).is_ok() && !taken.contains(&base) {
        return base;
    }
    let mut suffix = 2_u64;
    loop {
        let candidate = format!("ch-fork-{now_ms}-{suffix}");
        if validate_bot_id(&candidate).is_ok() && !taken.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Non-destructively forks `source_channel_id` up to `up_to_seq` into a brand-new room.
/// Leaves the source room's `.jsonl` and metadata completely untouched.
pub(crate) fn fork_channel(
    config_root: &Path,
    hand: TurnHand,
    source_channel_id: &str,
    up_to_seq: u64,
    name: Option<&str>,
    edited_seq: Option<u64>,
    can_proceed: impl FnOnce() -> Result<(), String>,
) -> Result<BotChannelInfo, String> {
    if hand != TurnHand::Person {
        return Err(zerocode_core::bots::BotsError::HumanHandRequired.to_string());
    }
    validate_bot_id(source_channel_id).map_err(|err| err.to_string())?;
    let clean_name = name
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .map(clean_channel_name)
        .transpose()?;

    let _writer = CHANNELS_META_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut file = load_channels_meta_file_strict(config_root)?;
    let existing = list_channels_locked(config_root, &file.channels, &file.retired_ids);
    if !existing.iter().any(|id| id == source_channel_id) {
        return Err("channel_not_found".to_string());
    }
    can_proceed()?;
    let mut source = file
        .channels
        .get(source_channel_id)
        .cloned()
        .unwrap_or_else(|| ChannelMeta::initial(source_channel_id));
    if source.registry_members {
        source = source.resolved(&registry_bot_ids(&load_registry(config_root)?));
    }
    let mut taken: BTreeSet<String> = existing.into_iter().collect();
    taken.extend(file.retired_ids.iter().cloned());
    taken.insert(MAIN_CHANNEL.to_string());

    let now_ms = current_epoch_ms();
    let new_id = unique_fork_channel_id(clean_name.as_deref(), now_ms, &taken);

    let source_path = channel_path(config_root, source_channel_id)?;
    let mut forked_jsonl = String::new();
    let mut attachment_files_to_copy: BTreeSet<String> = BTreeSet::new();
    match fs::read_to_string(&source_path) {
        Ok(raw) => {
            for line in raw.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(mut msg) = serde_json::from_str::<ChannelMessage>(trimmed) else {
                    continue;
                };
                // Keep the edited question's images, but not its superseded text.
                if msg.seq <= up_to_seq || Some(msg.seq) == edited_seq {
                    for att in msg.attachments.iter().flatten() {
                        if let Some(rel) = att.stored_rel_path.as_deref()
                            && crate::bots_attachments::is_relative_normal_path(rel)
                            && !rel.contains('/')
                            && !rel.contains('\\')
                        {
                            attachment_files_to_copy.insert(rel.to_string());
                        }
                    }
                }
                if msg.seq <= up_to_seq {
                    msg.channel_id = new_id.clone();
                    let encoded = serde_json::to_string(&msg)
                        .map_err(|err| format!("serialize forked message: {err}"))?;
                    forked_jsonl.push_str(&encoded);
                    forked_jsonl.push('\n');
                }
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("failed reading {}: {err}", source_path.display())),
    }

    if !attachment_files_to_copy.is_empty() {
        let dst_dir = crate::bots_attachments::channel_attachments_dir(config_root, &new_id)?;
        ensure_dir(&dst_dir)?;
        let copy_result: Result<(), String> = (|| {
            for rel in &attachment_files_to_copy {
                let src_file = match crate::bots_attachments::resolve_channel_attachment_path(
                    config_root,
                    source_channel_id,
                    rel,
                ) {
                    Ok(path) => path,
                    Err(err) if err == "attachment_not_found" && edited_seq.is_none() => continue,
                    Err(err) => return Err(err),
                };
                let dst_file = dst_dir.join(rel);
                if src_file.is_file() {
                    fs::copy(&src_file, &dst_file)
                        .map_err(|err| format!("failed copying forked attachment: {err}"))?;
                }
            }
            Ok(())
        })();
        if let Err(err) = copy_result {
            let _ = fs::remove_dir_all(&dst_dir);
            return Err(err);
        }
    }

    let dest_path = channel_path(config_root, &new_id)?;
    if let Some(parent) = dest_path.parent() {
        ensure_dir(parent)?;
    }
    write_private_file(&dest_path, forked_jsonl.as_bytes())?;

    source.saved_memory_seqs.retain(|seq| *seq <= up_to_seq);
    let made = ChannelMeta {
        // A fork may predate a decision. Copy its mode, never later shared notes.
        preferences: RoomPreferences {
            mode: source.preferences.mode,
            ..RoomPreferences::default()
        },
        display_name: clean_name,
        created_ms: Some(now_ms),
        registry_members: false,
        member_bot_ids: source.member_bot_ids,
        topic: source.topic,
        saved_memory_seqs: source.saved_memory_seqs,
        forked_from: Some(ChannelForkOrigin {
            channel_id: source_channel_id.to_string(),
            seq: up_to_seq,
        }),
    };
    file.channels.insert(new_id.clone(), made.clone());
    save_channels_meta(config_root, &file.channels, &file.retired_ids)?;
    Ok(BotChannelInfo::of(new_id, made))
}

/// Rewinds `channel_id` to `up_to_seq`, writing the prior raw `.jsonl` bytes
/// to `<channel_id>.rewind-backup.jsonl` so `undo_rewind_channel` can restore them.
pub(crate) fn rewind_channel(
    config_root: &Path,
    hand: TurnHand,
    channel_id: &str,
    up_to_seq: u64,
    can_proceed: impl FnOnce() -> Result<(), String>,
) -> Result<RewindChannelOutcome, String> {
    if hand != TurnHand::Person {
        return Err(zerocode_core::bots::BotsError::HumanHandRequired.to_string());
    }
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    let _writer = CHANNELS_META_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    can_proceed()?;
    let mut file = load_channels_meta_file_strict(config_root)?;
    if !list_channels_locked(config_root, &file.channels, &file.retired_ids)
        .iter()
        .any(|id| id == channel_id)
    {
        return Err("channel_not_found".to_string());
    }

    let path = channel_path(config_root, channel_id)?;
    let backup_path = channel_rewind_backup_path(config_root, channel_id)?;
    let backup_meta_path = channel_rewind_backup_meta_path(config_root, channel_id)?;
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }

    let raw_bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return Err(format!("failed reading {}: {err}", path.display())),
    };
    let prev_saved_memory_seqs = file
        .channels
        .get(channel_id)
        .map(|meta| meta.saved_memory_seqs.clone())
        .unwrap_or_default();
    let backup_meta = RewindBackupMeta {
        up_to_seq,
        saved_memory_seqs: prev_saved_memory_seqs,
    };
    let backup_meta_bytes = serde_json::to_vec(&backup_meta)
        .map_err(|err| format!("serialize rewind backup meta: {err}"))?;
    write_private_file(&backup_path, &raw_bytes)?;
    write_private_file(&backup_meta_path, &backup_meta_bytes)?;

    let raw_text = String::from_utf8_lossy(&raw_bytes);
    let mut kept = String::new();
    let mut removed_count = 0_usize;
    for line in raw_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<ChannelMessage>(trimmed) {
            Ok(msg) if msg.seq <= up_to_seq => {
                kept.push_str(trimmed);
                kept.push('\n');
            }
            Ok(_) => {
                removed_count = removed_count.saturating_add(1);
            }
            Err(_) => {
                // Preserve unrecognized lines instead of silently dropping them.
                kept.push_str(trimmed);
                kept.push('\n');
            }
        }
    }
    write_private_file(&path, kept.as_bytes())?;

    if let Some(meta) = file.channels.get_mut(channel_id) {
        let before = meta.saved_memory_seqs.len();
        meta.saved_memory_seqs.retain(|seq| *seq <= up_to_seq);
        if meta.saved_memory_seqs.len() != before {
            save_channels_meta(config_root, &file.channels, &file.retired_ids)?;
        }
    }

    Ok(RewindChannelOutcome {
        channel_id: channel_id.to_string(),
        up_to_seq,
        removed_count,
        has_undo_backup: true,
    })
}

/// Restores `<channel_id>.jsonl` from `<channel_id>.rewind-backup.jsonl` and
/// deletes the consumed backup file, returning the restored message count.
/// Refuses to overwrite messages appended after the rewind (`rewind_superseded`).
pub(crate) fn undo_rewind_channel(
    config_root: &Path,
    hand: TurnHand,
    channel_id: &str,
    can_proceed: impl FnOnce() -> Result<(), String>,
) -> Result<usize, String> {
    if hand != TurnHand::Person {
        return Err(zerocode_core::bots::BotsError::HumanHandRequired.to_string());
    }
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    let _writer = CHANNELS_META_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    can_proceed()?;
    let mut file = load_channels_meta_file_strict(config_root)?;
    if !list_channels_locked(config_root, &file.channels, &file.retired_ids)
        .iter()
        .any(|id| id == channel_id)
    {
        return Err("channel_not_found".to_string());
    }

    let backup_path = channel_rewind_backup_path(config_root, channel_id)?;
    let backup_meta_path = channel_rewind_backup_meta_path(config_root, channel_id)?;
    let backup_bytes = match fs::read(&backup_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err("no_rewind_backup".to_string());
        }
        Err(err) => return Err(format!("failed reading {}: {err}", backup_path.display())),
    };
    let backup_meta = fs::read(&backup_meta_path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<RewindBackupMeta>(&raw).ok());

    let path = channel_path(config_root, channel_id)?;
    if let Some(ref meta) = backup_meta
        && let Ok(current_raw) = fs::read_to_string(&path)
    {
        let has_newer = current_raw.lines().any(|line| {
            serde_json::from_str::<ChannelMessage>(line.trim())
                .is_ok_and(|msg| msg.seq > meta.up_to_seq)
        });
        if has_newer {
            let _ = remove_rewind_backup_files(config_root, channel_id);
            return Err("rewind_superseded".to_string());
        }
    }

    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }
    write_private_file(&path, &backup_bytes)?;
    remove_rewind_backup_files(config_root, channel_id)?;

    if let Some(meta) = backup_meta
        && let Some(entry) = file.channels.get_mut(channel_id)
        && entry.saved_memory_seqs != meta.saved_memory_seqs
    {
        entry.saved_memory_seqs = meta.saved_memory_seqs;
        save_channels_meta(config_root, &file.channels, &file.retired_ids)?;
    }

    let restored_text = String::from_utf8_lossy(&backup_bytes);
    let restored_count = restored_text
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty() && serde_json::from_str::<ChannelMessage>(trimmed).is_ok()
        })
        .count();
    Ok(restored_count)
}

/// Atomically retires and deletes a room under `CHANNELS_META_LOCK`.
/// Refuses non-person hands, `ch-main`, unreadable metadata, missing rooms,
/// and any runtime blocker reported by `can_proceed`.
pub(crate) fn delete_channel(
    config_root: &Path,
    hand: TurnHand,
    channel_id: &str,
    can_proceed: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if hand != TurnHand::Person {
        return Err(zerocode_core::bots::BotsError::HumanHandRequired.to_string());
    }
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    if channel_id == MAIN_CHANNEL {
        return Err("cannot_delete_main_channel".to_string());
    }
    let _writer = CHANNELS_META_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    can_proceed()?;
    let mut file = load_channels_meta_file_strict(config_root)?;
    if !list_channels_locked(config_root, &file.channels, &file.retired_ids)
        .iter()
        .any(|id| id == channel_id)
    {
        return Err("channel_not_found".to_string());
    }
    let path = channel_path(config_root, channel_id)?;
    remove_file_ignoring_not_found(&path)?;
    remove_rewind_backup_files(config_root, channel_id)?;
    file.channels.remove(channel_id);
    file.retired_ids.insert(channel_id.to_string());
    save_channels_meta(config_root, &file.channels, &file.retired_ids)?;
    Ok(())
}

/// Clears a room's message log (`channels/<channel_id>.jsonl`) under
/// `CHANNELS_META_LOCK` while preserving its `channels_meta.json` entry
/// (display name, topic, member list). Works for `ch-main` and custom rooms.
pub(crate) fn clear_channel(
    config_root: &Path,
    hand: TurnHand,
    channel_id: &str,
    can_proceed: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if hand != TurnHand::Person {
        return Err(zerocode_core::bots::BotsError::HumanHandRequired.to_string());
    }
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    let _writer = CHANNELS_META_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    can_proceed()?;
    let mut file = load_channels_meta_file_strict(config_root)?;
    if !list_channels_locked(config_root, &file.channels, &file.retired_ids)
        .iter()
        .any(|id| id == channel_id)
    {
        return Err("channel_not_found".to_string());
    }
    let path = channel_path(config_root, channel_id)?;
    match OpenOptions::new().write(true).truncate(true).open(&path) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("failed clearing {}: {err}", path.display())),
    }
    remove_rewind_backup_files(config_root, channel_id)?;
    if let Some(meta) = file.channels.get_mut(channel_id)
        && !meta.saved_memory_seqs.is_empty()
    {
        meta.saved_memory_seqs.clear();
        save_channels_meta(config_root, &file.channels, &file.retired_ids)?;
    }
    Ok(())
}

pub(crate) fn effective_meta(
    config_root: &Path,
    channel_id: &str,
    registry: &BotRegistry,
) -> ChannelMeta {
    let Ok(mut channels) = load_channels_meta_strict(config_root) else {
        return ChannelMeta::default();
    };
    channels
        .remove(channel_id)
        .unwrap_or_else(|| ChannelMeta::initial(channel_id))
        .resolved(&registry_bot_ids(registry))
}

/// An out-of-room mention can receive the person's message, but not the room's notes.
pub(crate) fn room_memory_for(
    config_root: &Path,
    channel_id: &str,
    bot_id: &str,
    registered: &[BotSpec],
) -> String {
    let Ok(mut rooms) = load_channels_meta_strict(config_root) else {
        return String::new();
    };
    let Some(room) = rooms.remove(channel_id) else {
        return String::new();
    };
    if room.preferences.validate().is_err() || room.preferences.memory.is_empty() {
        return String::new();
    }
    let ids = registered
        .iter()
        .map(|bot| bot.id.clone())
        .collect::<Vec<_>>();
    let room = room.resolved(&ids);
    if room.member_bot_ids.iter().any(|id| id == bot_id) {
        room.preferences.for_member()
    } else {
        String::new()
    }
}

pub(crate) fn main_channel_info(config_root: &Path, registry: &BotRegistry) -> BotChannelInfo {
    BotChannelInfo::of(
        MAIN_CHANNEL.to_string(),
        effective_meta(config_root, MAIN_CHANNEL, registry),
    )
}

/// An explicit choice, including an empty list, takes precedence over the default.
pub(crate) fn effective_channel_members(
    config_root: &Path,
    channel_id: &str,
    registry: &BotRegistry,
) -> (Option<String>, Vec<String>) {
    let meta = effective_meta(config_root, channel_id, registry);
    (meta.topic, meta.member_bot_ids)
}

/// What a room carries beyond its id, as the discussion reads it: its topic and
/// its member bots in order. A room never given either has neither.
pub(crate) fn room_discussion(
    config_root: &Path,
    channel_id: &str,
) -> (Option<String>, Vec<String>) {
    effective_channel_members(config_root, channel_id, &BotRegistry::default())
}

/// The roster the chair of a room splits work by: the soul (`ROLE.md`) and the
/// memory (`MEMORY.md`) of each of `member_ids` that still exists, in the room's
/// order, shortened by [`build_member_roster`]. A bot the room does not list is
/// never read, and nothing of a bot but those two documents and its name goes in.
#[cfg(test)]
pub(crate) fn member_roster(
    config_root: &Path,
    registry: &BotRegistry,
    member_ids: &[String],
) -> String {
    let docs: Vec<(&BotSpec, String, String)> = member_ids
        .iter()
        .filter_map(|id| registry.get(id))
        .map(|bot| {
            let docs = read_bot_docs(config_root, &bot.id).ok();
            let (role, memory) =
                docs.map_or_else(Default::default, |docs| (docs.role_md, docs.memory_md));
            (bot, role, memory)
        })
        .collect();
    let members: Vec<RosterMember<'_>> = docs
        .iter()
        .map(|(bot, role, memory)| RosterMember {
            id: &bot.id,
            name: &bot.name,
            role_md: role,
            memory_md: memory,
        })
        .collect();
    build_member_roster(&members)
}

/// Appends one `ChannelMessage` line to `channels/<channel_id>.jsonl`.
pub(crate) fn append_channel_message(
    config_root: &Path,
    msg: &ChannelMessage,
) -> Result<(), String> {
    let path = channel_path(config_root, &msg.channel_id)?;
    let mut line = serde_json::to_string(msg).map_err(|err| format!("serialize message: {err}"))?;
    line.push('\n');

    let _writer = CHANNELS_META_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A worktree can finish being created after the person has cleared or rewound the room.
    // Only the original, still present decision can receive the result, under the writer lock.
    if msg.kind == zerocode_core::bots::ChannelMessageKind::IdeWork {
        let seq = msg.reply_to_seq.ok_or("handoff_source_missing")?;
        let source = find_channel_message_by_seq(config_root, &msg.channel_id, seq)?
            .ok_or("handoff_source_missing")?;
        if !matches!(
            source.kind,
            zerocode_core::bots::ChannelMessageKind::DiscussionConclusion
                | zerocode_core::bots::ChannelMessageKind::DelegationResult
        ) || source.sender_id != msg.sender_id
            || source.channel_id != msg.channel_id
        {
            return Err("handoff_source_missing".into());
        }
    }
    if msg.channel_id != MAIN_CHANNEL {
        let file = load_channels_meta_file_strict(config_root)?;
        if file.retired_ids.contains(&msg.channel_id)
            || !list_channels_locked(config_root, &file.channels, &file.retired_ids)
                .iter()
                .any(|id| id == &msg.channel_id)
        {
            return Err("channel_not_found".to_string());
        }
    }
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|err| format!("failed opening {}: {err}", path.display()))?;
    file.write_all(line.as_bytes())
        .map_err(|err| format!("failed appending {}: {err}", path.display()))?;
    // A new message after a rewind supersedes any undo snapshot for this room.
    let _ = remove_rewind_backup_files(config_root, &msg.channel_id);
    Ok(())
}

/// Reads up to `limit` messages ending before `before_byte_offset` (or EOF) using 8 KiB
/// reverse byte-chunk scans. Splits strictly on `b'\n'` BEFORE UTF-8 decoding so multibyte
/// characters across chunk boundaries are always decoded whole.
pub(crate) fn read_channel_page(
    config_root: &Path,
    channel_id: &str,
    before_byte_offset: Option<u64>,
    limit: usize,
) -> Result<ChannelPage, String> {
    read_channel_page_with_line_cap(
        config_root,
        channel_id,
        before_byte_offset,
        limit,
        MAX_SINGLE_LINE_BYTES,
    )
}

pub(crate) fn read_channel_page_with_line_cap(
    config_root: &Path,
    channel_id: &str,
    before_byte_offset: Option<u64>,
    limit: usize,
    max_line_bytes: usize,
) -> Result<ChannelPage, String> {
    let path = channel_path(config_root, channel_id)?;
    if !path.exists() || limit == 0 {
        return Ok(ChannelPage {
            messages: Vec::new(),
            next_before_offset: None,
            has_more: false,
        });
    }

    let mut file =
        File::open(&path).map_err(|err| format!("failed opening {}: {err}", path.display()))?;
    let file_len = file
        .metadata()
        .map_err(|err| format!("failed stat {}: {err}", path.display()))?
        .len();
    let end_limit = before_byte_offset.unwrap_or(file_len).min(file_len);
    if end_limit == 0 {
        return Ok(ChannelPage {
            messages: Vec::new(),
            next_before_offset: None,
            has_more: false,
        });
    }

    let mut cursor = end_limit;
    // Partial prefix/suffix line bytes carried from the right side of the previous chunk.
    let mut carry_right: Vec<u8> = Vec::new();
    let mut dropping_oversized_line = false;
    let mut collected_rev: Vec<(u64, ChannelMessage)> = Vec::with_capacity(limit);

    while cursor > 0 && collected_rev.len() < limit {
        let fetch = cursor.min(REVERSE_CHUNK_BYTES);
        let chunk_start = cursor - fetch;
        file.seek(SeekFrom::Start(chunk_start))
            .map_err(|err| format!("seek {}: {err}", path.display()))?;
        let fetch_usize = usize::try_from(fetch).map_err(|_| "chunk overflow".to_string())?;
        let mut chunk = vec![0_u8; fetch_usize];
        file.read_exact(&mut chunk)
            .map_err(|err| format!("read {}: {err}", path.display()))?;
        cursor = chunk_start;

        if dropping_oversized_line {
            if let Some(last_nl) = chunk.iter().rposition(|&b| b == b'\n') {
                dropping_oversized_line = false;
                chunk.truncate(last_nl);
            } else {
                continue;
            }
        } else if !carry_right.is_empty() {
            chunk.extend_from_slice(&carry_right);
            carry_right.clear();
        }

        // Split strictly on ASCII newline bytes before UTF-8 decoding.
        if chunk_start == 0 {
            collect_lines_rev(&chunk, 0, limit, max_line_bytes, &mut collected_rev);
        } else if let Some(nl_idx) = chunk.iter().position(|&b| b == b'\n') {
            if nl_idx > max_line_bytes {
                dropping_oversized_line = true;
            } else {
                carry_right.extend_from_slice(&chunk[..nl_idx]);
            }
            let slice_start = nl_idx + 1;
            collect_lines_rev(
                &chunk[slice_start..],
                chunk_start + u64::try_from(slice_start).unwrap_or(0),
                limit,
                max_line_bytes,
                &mut collected_rev,
            );
        } else if chunk.len() > max_line_bytes {
            dropping_oversized_line = true;
        } else {
            // Single long line spanning across the whole chunk: prepend and keep scanning left.
            carry_right = chunk;
        }
    }

    if !dropping_oversized_line && !carry_right.is_empty() && collected_rev.len() < limit {
        collect_lines_rev(&carry_right, 0, limit, max_line_bytes, &mut collected_rev);
    }

    // Oldest returned message starts at `earliest_offset`.
    let earliest_offset = collected_rev.last().map(|(off, _)| *off).unwrap_or(0);
    let has_more = earliest_offset > 0 && collected_rev.len() == limit;
    collected_rev.reverse();
    let messages = collected_rev.into_iter().map(|(_, msg)| msg).collect();

    Ok(ChannelPage {
        messages,
        next_before_offset: has_more.then_some(earliest_offset),
        has_more,
    })
}

/// How far back a room is read for the last thing said in it. The window's own
/// notes come one or two after a turn, so a page this short passes them.
const LAST_SAID_LOOKBACK: usize = 20;

/// The last thing said in a room, for its row in the window's list: somebody's
/// words, or why a turn did not run. The window's own notes are passed over.
pub(crate) fn last_said(config_root: &Path, channel_id: &str) -> Option<ChannelMessage> {
    use zerocode_core::bots::ChannelMessageKind::{
        DiscussionSkip, IdeWork, RoomResult, SystemHandoff, TurnStopped,
    };
    let page = read_channel_page(config_root, channel_id, None, LAST_SAID_LOOKBACK).ok()?;
    page.messages.into_iter().rev().find(|msg| {
        !msg.text.is_empty()
            && !matches!(
                msg.kind,
                SystemHandoff | TurnStopped | DiscussionSkip | RoomResult | IdeWork
            )
    })
}

fn collect_lines_rev(
    buf: &[u8],
    buf_file_offset: u64,
    limit: usize,
    max_line_bytes: usize,
    out_rev: &mut Vec<(u64, ChannelMessage)>,
) {
    let mut end = buf.len();
    while end > 0 && out_rev.len() < limit {
        let line_slice_start = match buf[..end].iter().rposition(|&b| b == b'\n') {
            Some(idx) => idx + 1,
            None => 0,
        };
        let raw_line = &buf[line_slice_start..end];
        let trimmed = trim_ascii_whitespace(raw_line);
        if !trimmed.is_empty()
            && trimmed.len() <= max_line_bytes
            && let Ok(text) = std::str::from_utf8(trimmed)
            && let Ok(msg) = serde_json::from_str::<ChannelMessage>(text)
        {
            let line_offset =
                buf_file_offset.saturating_add(u64::try_from(line_slice_start).unwrap_or(0));
            out_rev.push((line_offset, msg));
        }
        if line_slice_start == 0 {
            break;
        }
        end = line_slice_start - 1;
    }
}

fn trim_ascii_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some(&first) = bytes.first() {
        if first.is_ascii_whitespace() {
            bytes = &bytes[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = bytes.last() {
        if last.is_ascii_whitespace() {
            bytes = &bytes[..bytes.len() - 1];
        } else {
            break;
        }
    }
    bytes
}

/// Reads up to `limit` newest messages with `seq > after_seq` in chronological order,
/// returning `(messages, omitted_count)` if more than `limit` messages arrived since `after_seq`.
pub(crate) fn read_channel_messages_since_seq(
    config_root: &Path,
    channel_id: &str,
    after_seq: u64,
    limit: usize,
) -> Result<(Vec<ChannelMessage>, usize), String> {
    const PAGE_SIZE: usize = 100;
    let mut cursor: Option<u64> = None;
    let mut pages: Vec<Vec<ChannelMessage>> = Vec::new();
    let mut total_matching = 0_usize;

    loop {
        let page = read_channel_page(config_root, channel_id, cursor, PAGE_SIZE)?;
        if page.messages.is_empty() {
            break;
        }
        let oldest_in_page = page.messages.first().map(|m| m.seq).unwrap_or(0);
        let matching: Vec<ChannelMessage> = page
            .messages
            .into_iter()
            .filter(|m| m.seq > after_seq)
            .collect();
        total_matching = total_matching.saturating_add(matching.len());
        if !matching.is_empty() {
            pages.push(matching);
        }
        if oldest_in_page <= after_seq || !page.has_more {
            break;
        }
        cursor = page.next_before_offset;
        if cursor.is_none() {
            break;
        }
    }

    let mut chronological = Vec::with_capacity(total_matching);
    for page_msgs in pages.into_iter().rev() {
        chronological.extend(page_msgs);
    }
    if limit == 0 {
        return Ok((Vec::new(), chronological.len()));
    }
    if chronological.len() > limit {
        let omitted = chronological.len() - limit;
        chronological.drain(..omitted);
        return Ok((chronological, omitted));
    }
    Ok((chronological, 0))
}

/// Scans channel pages backwards to locate a specific message by `seq`.
pub(crate) fn find_channel_message_by_seq(
    config_root: &Path,
    channel_id: &str,
    target_seq: u64,
) -> Result<Option<ChannelMessage>, String> {
    const PAGE_SIZE: usize = 100;
    let mut cursor: Option<u64> = None;

    loop {
        let page = read_channel_page(config_root, channel_id, cursor, PAGE_SIZE)?;
        if page.messages.is_empty() {
            break;
        }
        if let Some(found) = page
            .messages
            .into_iter()
            .rev()
            .find(|m| m.seq == target_seq)
        {
            return Ok(Some(found));
        }
        if !page.has_more {
            break;
        }
        cursor = page.next_before_offset;
        if cursor.is_none() {
            break;
        }
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerocode_core::bots::{
        BotAppearance, BotMood, BotProvider, BotRuntimeBinding, ChannelMessageKind,
    };

    fn sample_spec(id: &str) -> BotSpec {
        BotSpec {
            id: id.to_string(),
            name: format!("Bot {id}"),
            summary: "Reads docs cleanly.".to_string(),
            appearance: BotAppearance {
                shape: "sprout".to_string(),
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

    #[test]
    fn registry_and_sealed_docs_round_trip_and_reject_traversal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut reg = BotRegistry::default();
        let spec = sample_spec("bot-alpha");
        reg.add_bot(spec.clone()).expect("add bot");
        save_registry(dir.path(), &reg).expect("save registry");
        ensure_bot_docs(dir.path(), &spec, None).expect("ensure docs");

        let loaded = load_registry(dir.path()).expect("load registry");
        assert_eq!(loaded, reg);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(dir.path().join("bots/bots/bot-alpha/ROLE.md"))
                .expect("role meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        assert!(read_bot_docs(dir.path(), "../escape").is_err());
        assert!(channel_path(dir.path(), "../bad").is_err());
    }

    #[test]
    fn a_rooms_last_said_line_passes_over_the_windows_own_notes() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(last_said(dir.path(), "ch-main"), None);
        for (seq, kind, text) in [
            (1, ChannelMessageKind::Human, "언제 내나요"),
            (2, ChannelMessageKind::Bot, "금요일에 냅니다"),
            (3, ChannelMessageKind::DiscussionSkip, ""),
            (4, ChannelMessageKind::RoomResult, "{}"),
            (5, ChannelMessageKind::TurnStopped, ""),
        ] {
            let msg = ChannelMessage {
                seq,
                channel_id: "ch-main".to_string(),
                sender_id: "bot-alpha".to_string(),
                kind,
                text: text.to_string(),
                reply_to_seq: None,
                created_at_ms: 1_700_000_000_000,
                metrics: None,
                attachments: None,
            };
            append_channel_message(dir.path(), &msg).expect("append");
        }
        let said = last_said(dir.path(), "ch-main").expect("a said line");
        assert_eq!((said.seq, said.text.as_str()), (2, "금요일에 냅니다"));
    }

    #[test]
    fn reverse_jsonl_paging_handles_korean_chunks_and_torn_crash_lines() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Write > 40 KiB across > 5 chunks with dense multi-byte Korean text.
        for seq in 0..140_u64 {
            let msg = ChannelMessage {
                seq,
                channel_id: "ch-main".to_string(),
                sender_id: "bot-alpha".to_string(),
                kind: ChannelMessageKind::Bot,
                text: format!("순번 {seq}: {}", "한글텍스트청크경계안전성".repeat(12)),
                reply_to_seq: None,
                created_at_ms: 1_700_000_000_000 + i64::try_from(seq).expect("seq"),
                metrics: None,
                attachments: None,
            };
            append_channel_message(dir.path(), &msg).expect("append");
        }
        // Simulate a partial torn tail write from a mid-write crash.
        let path = channel_path(dir.path(), "ch-main").expect("path");
        let mut f = OpenOptions::new().append(true).open(&path).expect("open");
        f.write_all(b"{\"seq\":999,\"broken\":\n")
            .expect("write torn line");

        let page1 = read_channel_page(dir.path(), "ch-main", None, 40).expect("page1");
        assert_eq!(page1.messages.len(), 40);
        assert_eq!(page1.messages.first().map(|m| m.seq), Some(100));
        assert_eq!(page1.messages.last().map(|m| m.seq), Some(139));
        assert!(page1.has_more);

        let page2 =
            read_channel_page(dir.path(), "ch-main", page1.next_before_offset, 60).expect("page2");
        assert_eq!(page2.messages.len(), 60);
        assert_eq!(page2.messages.first().map(|m| m.seq), Some(40));
        assert_eq!(page2.messages.last().map(|m| m.seq), Some(99));
        assert!(page2.has_more);

        let page3 =
            read_channel_page(dir.path(), "ch-main", page2.next_before_offset, 60).expect("page3");
        assert_eq!(page3.messages.len(), 40);
        assert_eq!(page3.messages.first().map(|m| m.seq), Some(0));
        assert_eq!(page3.messages.last().map(|m| m.seq), Some(39));
        assert!(!page3.has_more);
    }

    #[test]
    fn routines_round_trip_preserves_schedule_on_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut sched = RoutineScheduler::default();
        sched
            .register(
                zerocode_core::bots::RoutineSpec {
                    id: "r-hourly".to_string(),
                    bot_id: "bot-alpha".to_string(),
                    channel_id: "ch-main".to_string(),
                    prompt: "Check CI status".to_string(),
                    interval_ms: 60 * 60 * 1_000,
                    enabled: true,
                },
                5_000,
            )
            .expect("register routine");
        save_routines(dir.path(), &sched).expect("save routines");

        let loaded = load_routines(dir.path()).expect("load routines");
        assert_eq!(loaded, sched);
        assert_eq!(loaded.list()[0].next_run_ms, 5_000 + 3_600_000);
    }

    #[test]
    fn list_channels_always_starts_with_main_and_includes_created_rooms() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(list_channels(dir.path()), vec!["ch-main"]);

        create_room(
            dir.path(),
            TurnHand::Person,
            "alpha-room",
            "",
            &[],
            &[],
            1_000,
        )
        .expect("create alpha");
        create_room(
            dir.path(),
            TurnHand::Person,
            "design-room",
            "",
            &[],
            &[],
            2_000,
        )
        .expect("create design");
        for room in ["design-room", "alpha-room", "ch-main"] {
            let msg = ChannelMessage {
                seq: 1,
                channel_id: room.to_string(),
                sender_id: "person".to_string(),
                kind: ChannelMessageKind::Human,
                text: "hello".to_string(),
                reply_to_seq: None,
                created_at_ms: 1_000,
                metrics: None,
                attachments: None,
            };
            append_channel_message(dir.path(), &msg).expect("append");
        }
        assert_eq!(
            list_channels(dir.path()),
            vec!["ch-main", "alpha-room", "design-room"]
        );
    }

    #[test]
    fn reverse_jsonl_paging_skips_oversized_line_without_unbounded_memory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let valid_before = ChannelMessage {
            seq: 1,
            channel_id: "ch-main".to_string(),
            sender_id: "person".to_string(),
            kind: ChannelMessageKind::Human,
            text: "before".to_string(),
            reply_to_seq: None,
            created_at_ms: 1_000,
            metrics: None,
            attachments: None,
        };
        let oversized = ChannelMessage {
            seq: 2,
            channel_id: "ch-main".to_string(),
            sender_id: "bot-alpha".to_string(),
            kind: ChannelMessageKind::Bot,
            text: "x".repeat(20_000),
            reply_to_seq: Some(1),
            created_at_ms: 2_000,
            metrics: None,
            attachments: None,
        };
        let valid_after = ChannelMessage {
            seq: 3,
            channel_id: "ch-main".to_string(),
            sender_id: "bot-alpha".to_string(),
            kind: ChannelMessageKind::Bot,
            text: "after".to_string(),
            reply_to_seq: Some(1),
            created_at_ms: 3_000,
            metrics: None,
            attachments: None,
        };
        append_channel_message(dir.path(), &valid_before).expect("append 1");
        append_channel_message(dir.path(), &oversized).expect("append 2");
        append_channel_message(dir.path(), &valid_after).expect("append 3");

        let page = read_channel_page_with_line_cap(dir.path(), "ch-main", None, 10, 512)
            .expect("read bounded page");
        let seqs: Vec<u64> = page.messages.iter().map(|m| m.seq).collect();
        assert_eq!(seqs, vec![1, 3]);
    }

    fn names_in(rooms: &[BotChannelInfo]) -> Vec<(&str, Option<&str>)> {
        rooms
            .iter()
            .map(|room| (room.id.as_str(), room.display_name.as_deref()))
            .collect()
    }

    fn say_in(root: &Path, room: &str) {
        let msg = ChannelMessage {
            seq: 1,
            channel_id: room.to_string(),
            sender_id: "person".to_string(),
            kind: ChannelMessageKind::Human,
            text: "hello".to_string(),
            reply_to_seq: None,
            created_at_ms: 1_000,
            metrics: None,
            attachments: None,
        };
        append_channel_message(root, &msg).expect("append");
    }

    fn seed_legacy_channel(root: &Path, room: &str) {
        let path = channel_path(root, room).expect("channel path");
        ensure_dir(path.parent().expect("parent")).expect("dir");
        fs::write(&path, "").expect("seed legacy jsonl");
        say_in(root, room);
    }

    #[test]
    fn a_room_named_in_korean_is_kept_under_an_ascii_id_and_its_name_survives_a_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let made = create_room(
            dir.path(),
            TurnHand::Person,
            "  기획   회의방 ",
            "",
            &[],
            &[],
            5_000,
        )
        .expect("create");
        assert_eq!(
            made.display_name.as_deref(),
            Some("기획 회의방"),
            "blanks are tidied, the words are kept"
        );
        assert!(
            made.id.starts_with("ch-") && made.id.is_ascii() && validate_bot_id(&made.id).is_ok(),
            "{}",
            made.id
        );

        // The room exists before anyone speaks in it, and nothing on disk is
        // named after the words that were typed.
        assert_eq!(
            list_channels(dir.path()),
            ["ch-main".to_string(), made.id.clone()]
        );
        assert_eq!(
            names_in(&list_channel_infos(dir.path())),
            [("ch-main", None), (made.id.as_str(), Some("기획 회의방"))]
        );
        let bots_dir = dir.path().join("bots");
        let on_disk: Vec<String> = fs::read_dir(&bots_dir)
            .expect("bots dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(on_disk.iter().all(|name| name.is_ascii()), "{on_disk:?}");
        assert!(
            !bots_dir.join(CHANNELS_SUBDIR).exists(),
            "naming a room starts no log"
        );

        // The same words are refused as a duplicate; a fresh read still has the name.
        assert_eq!(
            create_room(
                dir.path(),
                TurnHand::Person,
                "기획 회의방",
                "",
                &[],
                &[],
                9_000
            ),
            Err(format!("channel_already_exists:{}", made.id))
        );
        say_in(dir.path(), &made.id);
        assert!(
            bots_dir
                .join(CHANNELS_SUBDIR)
                .join(format!("{}.jsonl", made.id))
                .exists()
        );
        assert_eq!(
            names_in(&list_channel_infos(dir.path()))[1],
            (made.id.as_str(), Some("기획 회의방"))
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(bots_dir.join(CHANNELS_META_FILE))
                .expect("meta file")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "sealed like the queue beside it");
        }
    }

    #[test]
    fn a_name_that_is_a_valid_id_is_the_id_and_other_names_borrow_only_their_ascii() {
        let dir = tempfile::tempdir().expect("tempdir");
        let plain = create_room(
            dir.path(),
            TurnHand::Person,
            "design-room",
            "",
            &[],
            &[],
            1_000,
        )
        .expect("create");
        assert_eq!(
            (plain.id.as_str(), plain.display_name.as_deref()),
            ("design-room", Some("design-room"))
        );
        assert_eq!(
            create_room(
                dir.path(),
                TurnHand::Person,
                "design-room",
                "",
                &[],
                &[],
                2_000,
            ),
            Err("channel_already_exists:design-room".to_string()),
            "a valid id typed twice is refused as duplicate"
        );

        let spaced = create_room(
            dir.path(),
            TurnHand::Person,
            "Design Room 2",
            "",
            &[],
            &[],
            3_000,
        )
        .expect("create");
        assert_eq!(spaced.id, "ch-design-room-2");
        assert_eq!(spaced.display_name.as_deref(), Some("Design Room 2"));

        // Another room already holds that id, with a log and no name: this one is numbered.
        seed_legacy_channel(dir.path(), "ch-sprint");
        let sprint = create_room(dir.path(), TurnHand::Person, "Sprint!", "", &[], &[], 4_000)
            .expect("create");
        assert_eq!(sprint.id, "ch-sprint-2");

        // A long name borrows a bounded slice of its letters, and keeps all its words.
        let long = create_room(
            dir.path(),
            TurnHand::Person,
            "Quarterly Planning Review Q4 Board Sync",
            "",
            &[],
            &[],
            5_000,
        )
        .expect("create");
        assert_eq!(long.id, "ch-quarterly-planning-revie");
        assert_eq!(
            long.display_name.as_deref(),
            Some("Quarterly Planning Review Q4 Board Sync")
        );
        assert!(validate_bot_id(&long.id).is_ok(), "{}", long.id);

        // The room every install has is never remade or renamed.
        assert_eq!(
            create_room(dir.path(), TurnHand::Person, "ch-main", "", &[], &[], 6_000),
            Err("channel_already_exists:ch-main".to_string())
        );
        assert!(
            !load_channels_meta_strict(dir.path())
                .expect("strict meta")
                .contains_key("ch-main")
        );
    }

    #[test]
    fn names_that_are_not_names_are_refused_and_nothing_is_written() {
        let dir = tempfile::tempdir().expect("tempdir");
        let too_long = "가".repeat(MAX_CHANNEL_NAME_CHARS + 1);
        for bad in [
            "",
            "   ",
            "a\nb",
            "a\tb",
            "a\u{7}b",
            "x\u{202e}y",
            too_long.as_str(),
        ] {
            let refused =
                create_room(dir.path(), TurnHand::Person, bad, "", &[], &[], 1_000).expect_err(bad);
            assert!(
                refused.starts_with("invalid channel name"),
                "{bad:?}: {refused}"
            );
        }
        assert!(
            !dir.path().join("bots").exists(),
            "a refused name leaves nothing behind"
        );
        let edge = "가".repeat(MAX_CHANNEL_NAME_CHARS);
        assert!(create_room(dir.path(), TurnHand::Person, &edge, "", &[], &[], 1_000).is_ok());
    }

    #[test]
    fn a_missing_or_damaged_names_file_says_nothing_and_breaks_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            names_in(&list_channel_infos(dir.path())),
            [("ch-main", None)]
        );

        let bots = dir.path().join("bots");
        fs::create_dir_all(&bots).expect("bots dir");
        let meta = bots.join(CHANNELS_META_FILE);
        fs::write(&meta, b"{ not json").expect("write");
        assert_eq!(list_channels(dir.path()), ["ch-main"]);

        // Hand-edited: an id that is no id, a name that is no name, and a good one.
        fs::write(
            &meta,
            r#"{"channels":{"../evil":{"display_name":"x"},"BAD ID":{},"ch-bad":{"display_name":"a\u0007b"},"ch-ok":{"display_name":"좋은 방","created_ms":5}}}"#,
        )
        .expect("write");
        assert_eq!(
            names_in(&list_channel_infos(dir.path())),
            [
                ("ch-main", None),
                ("ch-bad", None),
                ("ch-ok", Some("좋은 방"))
            ]
        );

        // A file from before names, with only ids, reads the same as no file.
        fs::write(&meta, r#"{}"#).expect("write");
        assert_eq!(list_channels(dir.path()), ["ch-main"]);
    }

    #[test]
    fn new_rooms_are_listed_in_the_order_they_were_made() {
        let dir = tempfile::tempdir().expect("tempdir");
        create_room(dir.path(), TurnHand::Person, "second", "", &[], &[], 2_000).expect("create");
        create_room(dir.path(), TurnHand::Person, "first", "", &[], &[], 1_000).expect("create");
        seed_legacy_channel(dir.path(), "zzz-old");
        assert_eq!(
            list_channels(dir.path()),
            ["ch-main", "zzz-old", "first", "second"],
            "rooms from before names come first, then new ones by when they were made"
        );
    }

    #[test]
    fn rooms_made_at_once_all_keep_their_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::thread::scope(|scope| {
            for n in 0..8 {
                let root = dir.path();
                scope.spawn(move || {
                    create_room(
                        root,
                        TurnHand::Person,
                        &format!("방 {n}"),
                        "",
                        &[],
                        &[],
                        1_000 + n,
                    )
                    .expect("create");
                });
            }
        });
        let rooms = list_channel_infos(dir.path());
        assert_eq!(rooms.len(), 9);
        let mut names: Vec<String> = rooms
            .iter()
            .filter_map(|room| room.display_name.clone())
            .collect();
        names.sort();
        assert_eq!(names, (0..8).map(|n| format!("방 {n}")).collect::<Vec<_>>());
        let ids: BTreeSet<&str> = rooms.iter().map(|room| room.id.as_str()).collect();
        assert_eq!(ids.len(), 9, "every room has an id of its own");
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| (*id).to_string()).collect()
    }

    #[test]
    fn room_memory_has_its_own_scope_and_stale_saves_are_atomic() {
        use zerocode_core::bots::RoomMode;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let roster = ["a", "b", "other"].map(sample_spec);
        let known = ids(&["a", "b", "other"]);
        let initial = RoomPreferences {
            mode: RoomMode::Review,
            memory: "Review before release".into(),
        };
        let submit = |expected, value| RoomEdit {
            topic: "Release".into(),
            preferences: Some(RoomPreferenceEdit { expected, value }),
        };
        let room = create_room(
            dir,
            TurnHand::Person,
            "release",
            submit(RoomPreferences::default(), initial.clone()),
            &known[..2],
            &known,
            1,
        )
        .unwrap();
        assert_eq!(room_memory_for(dir, &room.id, "a", &roster), initial.memory);
        assert!(room_memory_for(dir, &room.id, "other", &roster).is_empty());
        assert!(room_memory_for(dir, MAIN_CHANNEL, "a", &roster).is_empty());
        let bytes = fs::read(channels_meta_path(dir)).unwrap();
        let update = |edit| {
            update_channel_meta(
                dir,
                TurnHand::Person,
                &room.id,
                Some("changed"),
                edit,
                None,
                &known,
            )
        };
        assert_eq!(
            update(submit(
                RoomPreferences::default(),
                RoomPreferences::default()
            ))
            .unwrap_err(),
            "room_preferences_changed"
        );
        let oversized = RoomPreferences {
            memory: "x".repeat(MAX_MEMORY_BYTES + 1),
            ..RoomPreferences::default()
        };
        assert_eq!(
            update(submit(initial.clone(), oversized)).unwrap_err(),
            "room_memory_full"
        );
        assert_eq!(fs::read(channels_meta_path(dir)).unwrap(), bytes);
        assert_eq!(
            update(submit(initial, RoomPreferences::default()))
                .unwrap()
                .preferences,
            RoomPreferences::default()
        );
    }

    #[test]
    fn a_late_worktree_result_cannot_revive_a_cleared_room() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let mut msg = ChannelMessage {
            seq: 1,
            channel_id: MAIN_CHANNEL.into(),
            sender_id: "chair".into(),
            kind: ChannelMessageKind::DiscussionConclusion,
            text: "Decision".into(),
            reply_to_seq: None,
            created_at_ms: 1,
            metrics: None,
            attachments: None,
        };
        append_channel_message(dir, &msg).unwrap();
        msg.kind = ChannelMessageKind::IdeWork;
        msg.seq = 2;
        msg.reply_to_seq = Some(1);
        append_channel_message(dir, &msg).unwrap();
        clear_channel(dir, TurnHand::Person, MAIN_CHANNEL, || Ok(())).unwrap();
        assert_eq!(
            append_channel_message(dir, &msg).unwrap_err(),
            "handoff_source_missing"
        );
        assert!(
            read_channel_page(dir, MAIN_CHANNEL, None, 1)
                .unwrap()
                .messages
                .is_empty()
        );
    }

    #[test]
    fn a_room_keeps_its_members_in_order_and_its_topic_and_nothing_else_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let room = create_room(
            dir.path(),
            TurnHand::Person,
            "기획 회의방",
            "",
            &[],
            &[],
            1_000,
        )
        .expect("create");
        let known = ids(&["planner", "critic", "writer"]);
        let members = ids(&["critic", "planner", "writer"]);

        let updated = update_channel_meta(
            dir.path(),
            TurnHand::Person,
            &room.id,
            None,
            "  신제품   출시 순서 ",
            Some(&members),
            &known,
        )
        .expect("update");
        assert_eq!(
            updated.display_name.as_deref(),
            Some("기획 회의방"),
            "no name given keeps it"
        );
        assert_eq!(updated.topic.as_deref(), Some("신제품 출시 순서"));
        assert_eq!(updated.member_bot_ids, members, "the first is the chair");
        assert_eq!(
            room_discussion(dir.path(), &room.id),
            (updated.topic.clone(), members.clone())
        );
        let listed = list_channel_infos(dir.path());
        assert_eq!(listed.iter().find(|r| r.id == room.id), Some(&updated));

        // The file stays sealed to its owner and carries only the two new fields.
        let raw = fs::read_to_string(channels_meta_path(dir.path())).expect("meta file");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("json");
        let entry = &value["channels"][&room.id];
        assert_eq!(entry["topic"], "신제품 출시 순서");
        assert_eq!(
            entry["member_bot_ids"],
            serde_json::json!(["critic", "planner", "writer"])
        );
        assert!(entry.get("rounds").is_none() && entry.get("chair_bot_id").is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(channels_meta_path(dir.path()))
                .expect("meta")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Promoting a member is only a new order, and a rename changes only the name.
        let promoted = ids(&["writer", "critic", "planner"]);
        let again = update_channel_meta(
            dir.path(),
            TurnHand::Person,
            &room.id,
            Some(" 출시   회의 "),
            "신제품 출시 순서",
            Some(&promoted),
            &known,
        )
        .expect("promote");
        assert_eq!(again.member_bot_ids, promoted);
        assert_eq!(again.display_name.as_deref(), Some("출시 회의"));

        // The main room can be given a topic and members without being renamed or remade.
        let main = update_channel_meta(
            dir.path(),
            TurnHand::Person,
            "ch-main",
            None,
            "",
            Some(&ids(&["planner", "critic"])),
            &known,
        )
        .expect("main");
        assert_eq!((main.display_name, main.topic), (None, None));
        assert_eq!(list_channels(dir.path())[0], "ch-main");
    }

    #[test]
    fn a_member_bot_that_was_deleted_drops_out_of_the_room_and_never_blocks_its_settings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let room = create_room(dir.path(), TurnHand::Person, "review", "", &[], &[], 1_000)
            .expect("create");
        let three = ids(&["planner", "critic", "writer"]);
        update_channel_meta(
            dir.path(),
            TurnHand::Person,
            &room.id,
            None,
            "launch order",
            Some(&three),
            &three,
        )
        .expect("a room of three");

        // `critic` is deleted: the room still lists it, and the person's next save carries it back.
        let alive = ids(&["planner", "writer"]);
        let saved = update_channel_meta(
            dir.path(),
            TurnHand::Person,
            &room.id,
            None,
            "launch order, second try",
            Some(&three),
            &alive,
        )
        .expect("a deleted member must not wedge the room's settings");
        assert_eq!(
            saved.member_bot_ids, alive,
            "the deleted bot is dropped, the order kept"
        );
        assert_eq!(saved.topic.as_deref(), Some("launch order, second try"));
        assert_eq!(
            room_discussion(dir.path(), &room.id),
            (saved.topic.clone(), alive.clone()),
            "and it is dropped from what the file keeps"
        );

        // Every member gone leaves a room of no bots, and a bot listed twice is still refused.
        let emptied = update_channel_meta(
            dir.path(),
            TurnHand::Person,
            &room.id,
            None,
            "",
            Some(&three),
            &[],
        )
        .expect("no member left");
        assert!(emptied.member_bot_ids.is_empty());
        assert!(
            update_channel_meta(
                dir.path(),
                TurnHand::Person,
                &room.id,
                None,
                "",
                Some(&ids(&["planner", "planner"])),
                &alive
            )
            .is_err()
        );
    }

    #[test]
    fn a_room_update_from_any_hand_but_the_persons_or_with_a_bad_part_writes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let room = create_room(dir.path(), TurnHand::Person, "review", "", &[], &[], 1_000)
            .expect("create");
        let known = ids(&["planner", "critic"]);
        let good = ids(&["planner", "critic"]);
        for hand in [TurnHand::Bot, TurnHand::Routine] {
            assert_eq!(
                update_channel_meta(
                    dir.path(),
                    hand,
                    &room.id,
                    None,
                    "topic",
                    Some(&good),
                    &known
                ),
                Err(zerocode_core::bots::BotsError::HumanHandRequired.to_string())
            );
        }
        let before = fs::read_to_string(channels_meta_path(dir.path())).expect("meta file");
        let long_topic = "가".repeat(MAX_ROOM_TOPIC_CHARS + 1);
        let too_many: Vec<String> = (0..=MAX_ROOM_MEMBERS).map(|n| format!("bot-{n}")).collect();
        let everyone: Vec<String> = too_many.clone();
        for (what, name, topic, members, known_ids, room_id) in [
            (
                "a bot listed twice",
                None,
                "t",
                ids(&["planner", "planner"]),
                known.clone(),
                room.id.as_str(),
            ),
            (
                "a malformed id",
                None,
                "t",
                ids(&["Planner/../x"]),
                ids(&["Planner/../x"]),
                room.id.as_str(),
            ),
            (
                "too many bots",
                None,
                "t",
                too_many,
                everyone,
                room.id.as_str(),
            ),
            (
                "a control character in the topic",
                None,
                "a\u{0}b",
                good.clone(),
                known.clone(),
                room.id.as_str(),
            ),
            (
                "a topic that is too long",
                None,
                long_topic.as_str(),
                good.clone(),
                known.clone(),
                room.id.as_str(),
            ),
            (
                "an empty name",
                Some("   "),
                "t",
                good.clone(),
                known.clone(),
                room.id.as_str(),
            ),
            (
                "a room that does not exist",
                None,
                "t",
                good.clone(),
                known.clone(),
                "ch-nowhere",
            ),
        ] {
            assert!(
                update_channel_meta(
                    dir.path(),
                    TurnHand::Person,
                    room_id,
                    name,
                    topic,
                    Some(&members),
                    &known_ids
                )
                .is_err(),
                "{what} must be refused"
            );
        }
        assert_eq!(
            fs::read_to_string(channels_meta_path(dir.path())).expect("meta file"),
            before,
            "a refused update leaves the file as it was"
        );

        // A legacy room, and a file written before these fields, read as no topic and no members.
        let legacy = r#"{"channels":{"ch-old":{"display_name":"옛 방","created_ms":5}}}"#;
        fs::write(channels_meta_path(dir.path()), legacy).expect("write legacy");
        assert_eq!(room_discussion(dir.path(), "ch-old"), (None, Vec::new()));
        assert_eq!(room_discussion(dir.path(), "ch-absent"), (None, Vec::new()));
    }

    #[test]
    fn read_channel_messages_since_seq_and_find_by_seq_paginate_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        for seq in 1..=260_u64 {
            let msg = ChannelMessage {
                seq,
                channel_id: "ch-main".to_string(),
                sender_id: if seq % 2 == 1 {
                    "person".to_string()
                } else {
                    "bot-alpha".to_string()
                },
                kind: if seq % 2 == 1 {
                    ChannelMessageKind::Human
                } else {
                    ChannelMessageKind::Bot
                },
                text: format!("message {seq}"),
                reply_to_seq: None,
                created_at_ms: 1_700_000_000_000 + i64::try_from(seq).expect("seq"),
                metrics: None,
                attachments: None,
            };
            append_channel_message(dir.path(), &msg).expect("append");
        }

        let (recent, omitted) =
            read_channel_messages_since_seq(dir.path(), "ch-main", 240, 24).expect("since 240");
        assert_eq!(omitted, 0);
        assert_eq!(recent.len(), 20);
        assert_eq!(recent.first().map(|m| m.seq), Some(241));
        assert_eq!(recent.last().map(|m| m.seq), Some(260));

        let (capped, omitted_capped) =
            read_channel_messages_since_seq(dir.path(), "ch-main", 100, 24).expect("since 100");
        assert_eq!(omitted_capped, 136);
        assert_eq!(capped.len(), 24);
        assert_eq!(capped.first().map(|m| m.seq), Some(237));
        assert_eq!(capped.last().map(|m| m.seq), Some(260));

        let (none_after, omitted_none) =
            read_channel_messages_since_seq(dir.path(), "ch-main", 260, 24).expect("since 260");
        assert_eq!(omitted_none, 0);
        assert!(none_after.is_empty());

        let found = find_channel_message_by_seq(dir.path(), "ch-main", 45)
            .expect("find seq 45")
            .expect("seq 45 present");
        assert_eq!(found.seq, 45);
        assert_eq!(found.text, "message 45");
        assert_eq!(
            find_channel_message_by_seq(dir.path(), "ch-main", 999).expect("missing seq"),
            None
        );
    }

    #[test]
    fn clear_channel_truncates_legacy_jsonl_without_deleting_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let channels_dir = dir.path().join("bots/channels");
        fs::create_dir_all(&channels_dir).expect("mkdir");
        let legacy_path = channels_dir.join("legacy-room.jsonl");
        let initial = ChannelMessage {
            seq: 1,
            channel_id: "legacy-room".to_string(),
            sender_id: "person".to_string(),
            kind: ChannelMessageKind::Human,
            text: "before clear".to_string(),
            reply_to_seq: None,
            created_at_ms: 1_000,
            metrics: None,
            attachments: None,
        };
        let line = format!(
            "{}\n",
            serde_json::to_string(&initial).expect("serialize legacy initial")
        );
        fs::write(&legacy_path, line).expect("write legacy room file");
        assert!(legacy_path.exists());
        assert!(list_channels(dir.path()).contains(&"legacy-room".to_string()));

        clear_channel(dir.path(), TurnHand::Person, "legacy-room", || Ok(())).expect("clear");
        assert!(
            legacy_path.exists(),
            "clear_channel must truncate rather than delete legacy .jsonl"
        );
        assert_eq!(
            fs::metadata(&legacy_path).expect("stat").len(),
            0,
            "cleared channel file must be 0 bytes"
        );
        assert!(
            list_channels(dir.path()).contains(&"legacy-room".to_string()),
            "legacy file-only room must stay in list_channels after clear"
        );

        let after = ChannelMessage {
            seq: 2,
            channel_id: "legacy-room".to_string(),
            sender_id: "person".to_string(),
            kind: ChannelMessageKind::Human,
            text: "after clear".to_string(),
            reply_to_seq: None,
            created_at_ms: 2_000,
            metrics: None,
            attachments: None,
        };
        append_channel_message(dir.path(), &after).expect("append after clear");
        let page = read_channel_page(dir.path(), "legacy-room", None, 10).expect("read page");
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0].text, "after clear");

        // Missing file succeeds without creating a new .jsonl.
        let empty_path = channels_dir.join("ch-main.jsonl");
        assert!(!empty_path.exists());
        clear_channel(dir.path(), TurnHand::Person, "ch-main", || Ok(()))
            .expect("clear missing file");
        assert!(!empty_path.exists());
    }

    #[test]
    fn a_memory_receipt_never_chooses_the_rooms_members() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut registry = BotRegistry::default();
        for id in ["bot-a", "bot-b"] {
            registry.add_bot(sample_spec(id)).unwrap();
        }
        record_saved_memory_seq(root, TurnHand::Person, MAIN_CHANNEL, 1).unwrap();
        registry.add_bot(sample_spec("bot-c")).unwrap();
        let ids = registry_bot_ids(&registry);
        let room = || list_channel_infos_for_registry(root, &registry).remove(0);
        assert_eq!(room().member_bot_ids, ids);
        assert_eq!(room().saved_memory_seqs, [1]);
        save_registry(root, &registry).unwrap();
        let fork = fork_channel(root, TurnHand::Person, MAIN_CHANNEL, 1, None, None, || {
            Ok(())
        })
        .unwrap();
        assert_eq!(
            fork.member_bot_ids, ids,
            "an inherited chair follows the fork"
        );
        clear_channel(root, TurnHand::Person, MAIN_CHANNEL, || Ok(())).unwrap();
        assert!(room().saved_memory_seqs.is_empty());
        assert_eq!(room().member_bot_ids, ids);
        for (seq, chosen) in [(2, vec![ids[1].clone(), ids[0].clone()]), (3, vec![])] {
            update_channel_meta(
                root,
                TurnHand::Person,
                MAIN_CHANNEL,
                None,
                "",
                Some(&chosen),
                &ids,
            )
            .unwrap();
            record_saved_memory_seq(root, TurnHand::Person, MAIN_CHANNEL, seq).unwrap();
            assert_eq!(room().member_bot_ids, chosen);
            assert_eq!(
                effective_channel_members(root, MAIN_CHANNEL, &registry).1,
                chosen
            );
        }
    }

    #[test]
    fn editing_a_topic_preserves_the_default_but_never_bypasses_a_member_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut registry = BotRegistry::default();
        for n in 0..=MAX_ROOM_MEMBERS {
            registry.add_bot(sample_spec(&format!("bot-{n}"))).unwrap();
        }
        let ids = registry_bot_ids(&registry);
        let save = |members| {
            update_channel_meta(
                root,
                TurnHand::Person,
                MAIN_CHANNEL,
                None,
                "review",
                members,
                &ids,
            )
        };
        let saved = save(None).unwrap();
        assert_eq!(saved.member_bot_ids, ids);
        assert!(save(Some(&ids)).is_err());
        assert_eq!(main_channel_info(root, &registry), saved);
        let explicit: Vec<_> = ids.iter().rev().cloned().collect();
        let raw = serde_json::json!({"channels":{"ch-main":{"member_bot_ids": explicit}}});
        fs::write(channels_meta_path(root), raw.to_string()).unwrap();
        assert_eq!(save(None).unwrap().member_bot_ids, explicit);
        record_saved_memory_seq(root, TurnHand::Person, MAIN_CHANNEL, 7).unwrap();
        assert_eq!(
            main_channel_info(root, &registry).member_bot_ids.len(),
            ids.len()
        );
        // The legacy writer omitted an empty member list, even when deliberately cleared.
        fs::write(
            channels_meta_path(root),
            r#"{"channels":{"ch-main":{"saved_memory_seqs":[7]}}}"#,
        )
        .unwrap();
        assert!(save(None).unwrap().member_bot_ids.is_empty());
        assert!(
            effective_channel_members(root, MAIN_CHANNEL, &registry)
                .1
                .is_empty()
        );
        fs::write(channels_meta_path(root), b"unreadable").unwrap();
        assert!(save(None).is_err());
        assert!(main_channel_info(root, &registry).member_bot_ids.is_empty());
        assert!(
            list_channel_infos_for_registry(root, &registry)[0]
                .member_bot_ids
                .is_empty()
        );
    }

    #[test]
    fn a_rejected_memory_edit_keeps_both_original_documents() {
        let dir = tempfile::tempdir().unwrap();
        let save = |role, memory| save_bot_docs(dir.path(), "bot-a", role, Some(memory));
        let original = save("role", "## Active Decisions\n- stay").unwrap();
        for edit in [
            "a line without a heading",
            "## 확인한 사실\n- 보존",
            "do not lose me\n## Active Decisions\n- stay",
            &format!("## Open Threads\n- {}", "x".repeat(MAX_MEMORY_BYTES)),
        ] {
            assert!(save("changed", edit).is_err());
            let kept = read_bot_docs(dir.path(), "bot-a").unwrap();
            assert_eq!(kept.role_md, original.role_md);
            assert_eq!(kept.memory_md, original.memory_md);
        }
    }

    #[test]
    fn saved_memory_seqs_persist_idempotently_and_isolate_by_room() {
        let dir = tempfile::tempdir().expect("tempdir");
        let design = create_room(
            dir.path(),
            TurnHand::Person,
            "Design",
            "",
            &[],
            &[],
            1_700_000_000_000,
        )
        .expect("create design room");

        assert!(
            !is_memory_seq_saved(dir.path(), "ch-main", 5).expect("check initial"),
            "seq 5 should not be saved initially"
        );
        assert!(
            record_saved_memory_seq(dir.path(), TurnHand::Person, "ch-main", 5)
                .expect("record ch-main seq 5")
        );
        assert!(
            !record_saved_memory_seq(dir.path(), TurnHand::Person, "ch-main", 5)
                .expect("idempotent second save")
        );
        assert!(
            !is_memory_seq_saved(dir.path(), &design.id, 5).expect("cross-room isolated"),
            "ch-main seq 5 must not mark design seq 5 as saved"
        );
        assert!(
            record_saved_memory_seq(dir.path(), TurnHand::Person, &design.id, 5)
                .expect("record design seq 5")
        );

        let infos = list_channel_infos(dir.path());
        let main_info = infos.iter().find(|c| c.id == "ch-main").expect("ch-main");
        let design_info = infos.iter().find(|c| c.id == design.id).expect("design");
        assert_eq!(main_info.saved_memory_seqs, vec![5]);
        assert_eq!(design_info.saved_memory_seqs, vec![5]);
    }

    #[test]
    fn fork_rewind_and_undo_rewind_channel_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = create_room(
            dir.path(),
            TurnHand::Person,
            "Release Room",
            "Ship v3 cleanly",
            &["bot-a".to_string()],
            &["bot-a".to_string()],
            1_700_000_000_000,
        )
        .expect("create source room");
        for seq in 1_u64..=6 {
            append_channel_message(
                dir.path(),
                &ChannelMessage {
                    seq,
                    channel_id: source.id.clone(),
                    sender_id: if seq % 2 == 1 { "person" } else { "bot-a" }.to_string(),
                    kind: if seq % 2 == 1 {
                        ChannelMessageKind::Human
                    } else {
                        ChannelMessageKind::Bot
                    },
                    text: format!("msg {seq}"),
                    reply_to_seq: None,
                    created_at_ms: 1_000 + seq as i64,
                    metrics: None,
                    attachments: None,
                },
            )
            .expect("append msg");
        }
        record_saved_memory_seq(dir.path(), TurnHand::Person, &source.id, 2).expect("seq 2");
        record_saved_memory_seq(dir.path(), TurnHand::Person, &source.id, 6).expect("seq 6");

        // Fork up to seq 4: copies 1..=4 with rewritten channel_id, filters saved_memory_seqs, leaves source intact.
        let forked = fork_channel(
            dir.path(),
            TurnHand::Person,
            &source.id,
            4,
            Some("Forked Room"),
            None,
            || Ok(()),
        )
        .expect("fork");
        assert_eq!(forked.topic.as_deref(), Some("Ship v3 cleanly"));
        assert_eq!(forked.member_bot_ids, vec!["bot-a".to_string()]);
        assert_eq!(forked.saved_memory_seqs, vec![2]);
        assert_eq!(
            forked.forked_from,
            Some(ChannelForkOrigin {
                channel_id: source.id.clone(),
                seq: 4
            })
        );
        let forked_msgs = read_channel_page(dir.path(), &forked.id, None, 20)
            .expect("read forked")
            .messages;
        assert_eq!(forked_msgs.len(), 4);
        assert!(forked_msgs.iter().all(|m| m.channel_id == forked.id));
        let source_msgs_before = read_channel_page(dir.path(), &source.id, None, 20)
            .expect("source intact")
            .messages;
        assert_eq!(source_msgs_before.len(), 6);

        // Rewind refuses when room is busy.
        let busy_err = rewind_channel(dir.path(), TurnHand::Person, &source.id, 3, || {
            Err("channel_busy".to_string())
        })
        .expect_err("busy must fail");
        assert_eq!(busy_err, "channel_busy");

        // Rewind to seq 3: writes .rewind-backup.jsonl, keeps 1..=3, prunes saved_memory_seqs > 3.
        let outcome =
            rewind_channel(dir.path(), TurnHand::Person, &source.id, 3, || Ok(())).expect("rewind");
        assert_eq!(outcome.removed_count, 3);
        assert!(outcome.has_undo_backup);
        assert!(
            channel_rewind_backup_path(dir.path(), &source.id)
                .unwrap()
                .exists()
        );
        let after_rewind = read_channel_page(dir.path(), &source.id, None, 20)
            .expect("read rewound")
            .messages;
        assert_eq!(
            after_rewind.iter().map(|m| m.seq).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        let infos = list_channel_infos(dir.path());
        let src_info = infos.iter().find(|c| c.id == source.id).expect("src info");
        assert_eq!(src_info.saved_memory_seqs, vec![2]);

        // Undo rewind restores all 6 messages AND saved_memory_seqs, and consumes backup.
        let restored = undo_rewind_channel(dir.path(), TurnHand::Person, &source.id, || Ok(()))
            .expect("undo rewind");
        assert_eq!(restored, 6);
        assert!(
            !channel_rewind_backup_path(dir.path(), &source.id)
                .unwrap()
                .exists()
        );
        let after_undo = read_channel_page(dir.path(), &source.id, None, 20)
            .expect("read restored")
            .messages;
        assert_eq!(after_undo.len(), 6);
        let restored_info = list_channel_infos(dir.path())
            .into_iter()
            .find(|c| c.id == source.id)
            .expect("restored info");
        assert_eq!(restored_info.saved_memory_seqs, vec![2, 6]);

        // Second undo without backup fails with no_rewind_backup.
        let missing = undo_rewind_channel(dir.path(), TurnHand::Person, &source.id, || Ok(()))
            .expect_err("no backup");
        assert_eq!(missing, "no_rewind_backup");

        // M-2: rewinding then sending a new message invalidates undo so new messages are never lost.
        rewind_channel(dir.path(), TurnHand::Person, &source.id, 3, || Ok(()))
            .expect("second rewind");
        append_channel_message(
            dir.path(),
            &ChannelMessage {
                seq: 7,
                channel_id: source.id.clone(),
                sender_id: "person".to_string(),
                kind: ChannelMessageKind::Human,
                text: "new message after rewind".to_string(),
                reply_to_seq: None,
                created_at_ms: 2_000,
                metrics: None,
                attachments: None,
            },
        )
        .expect("append after rewind");
        assert!(
            undo_rewind_channel(dir.path(), TurnHand::Person, &source.id, || Ok(())).is_err(),
            "undo must refuse after a new message is appended"
        );
        let preserved = read_channel_page(dir.path(), &source.id, None, 20)
            .expect("read preserved")
            .messages;
        assert_eq!(
            preserved.iter().map(|m| m.seq).collect::<Vec<_>>(),
            vec![1, 2, 3, 7]
        );
    }

    #[test]
    fn fork_channel_copies_referenced_attachments_independently_of_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = create_room(
            dir.path(),
            TurnHand::Person,
            "Img Room",
            "",
            &["bot-a".to_string()],
            &["bot-a".to_string()],
            1_700_000_000_000,
        )
        .expect("create room");
        let src_attach_dir =
            crate::bots_attachments::channel_attachments_dir(dir.path(), &source.id)
                .expect("src attach dir");
        fs::create_dir_all(&src_attach_dir).expect("mkdir attach");
        fs::write(src_attach_dir.join("shot-1.png"), b"png-bytes").expect("write attach");
        append_channel_message(
            dir.path(),
            &ChannelMessage {
                seq: 1,
                channel_id: source.id.clone(),
                sender_id: "person".to_string(),
                kind: ChannelMessageKind::Human,
                text: "see image".to_string(),
                reply_to_seq: None,
                created_at_ms: 1_001,
                metrics: None,
                attachments: Some(vec![zerocode_core::bots::BotMessageAttachmentMeta {
                    display_path: "shot-1.png".to_string(),
                    line_start: None,
                    line_end: None,
                    byte_len: 9,
                    truncated: false,
                    stored_rel_path: Some("shot-1.png".to_string()),
                    mime_type: Some("image/png".to_string()),
                    is_image: true,
                    width: Some(10),
                    height: Some(10),
                    retry_fingerprint: None,
                }]),
            },
        )
        .expect("append image msg");

        let forked = fork_channel(
            dir.path(),
            TurnHand::Person,
            &source.id,
            1,
            Some("Img Fork"),
            None,
            || Ok(()),
        )
        .expect("fork");
        let dst_file = crate::bots_attachments::channel_attachments_dir(dir.path(), &forked.id)
            .expect("dst attach dir")
            .join("shot-1.png");
        assert!(
            dst_file.is_file(),
            "forked room must keep its own copy of attachments"
        );
        assert_eq!(fs::read(&dst_file).unwrap(), b"png-bytes");
        let edited = fork_channel(
            dir.path(),
            TurnHand::Person,
            &source.id,
            0,
            None,
            Some(1),
            || Ok(()),
        )
        .unwrap();
        assert!(
            read_channel_page(dir.path(), &edited.id, None, 1)
                .unwrap()
                .messages
                .is_empty()
        );
        let copied = crate::bots_attachments::resolve_channel_attachment_path(
            dir.path(),
            &edited.id,
            "shot-1.png",
        )
        .unwrap();
        assert_eq!(fs::read(copied).unwrap(), b"png-bytes");
        let busy = fork_channel(
            dir.path(),
            TurnHand::Person,
            &source.id,
            0,
            None,
            None,
            || Err("channel_busy".into()),
        );
        assert_eq!(busy.unwrap_err(), "channel_busy");
    }

    #[test]
    fn corrupt_channels_meta_keeps_all_rooms_with_transcripts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let mut registry = BotRegistry::default();
        for id in ["bot-a", "bot-b"] {
            registry.add_bot(sample_spec(id)).unwrap();
        }
        let alpha = create_room(
            root,
            TurnHand::Person,
            "Alpha",
            "",
            &[],
            &[],
            1_700_000_000_000,
        )
        .unwrap();
        append_channel_message(
            root,
            &ChannelMessage {
                seq: 1,
                channel_id: alpha.id.clone(),
                sender_id: "person".into(),
                kind: ChannelMessageKind::Human,
                text: "hello alpha".into(),
                reply_to_seq: None,
                created_at_ms: 1_700_000_000_000,
                metrics: None,
                attachments: None,
            },
        )
        .unwrap();
        fs::write(channels_meta_path(root), b"{not valid json").unwrap();

        let infos = list_channel_infos_for_registry(root, &registry);
        let ids: Vec<&str> = infos.iter().map(|info| info.id.as_str()).collect();
        assert_eq!(ids, vec![MAIN_CHANNEL, alpha.id.as_str()]);
        assert!(infos[0].member_bot_ids.is_empty());
        assert!(infos[1].member_bot_ids.is_empty());
    }

    #[test]
    fn fork_channel_cleans_up_attachment_dir_when_copy_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = create_room(
            dir.path(),
            TurnHand::Person,
            "Source Fail",
            "",
            &[],
            &[],
            1_700_000_000_000,
        )
        .expect("create source room");
        let src_attach =
            crate::bots_attachments::channel_attachments_dir(dir.path(), &source.id).unwrap();
        fs::create_dir_all(&src_attach).unwrap();
        fs::write(src_attach.join("present.png"), b"png-bytes").unwrap();
        append_channel_message(
            dir.path(),
            &ChannelMessage {
                seq: 1,
                channel_id: source.id.clone(),
                sender_id: "person".into(),
                kind: ChannelMessageKind::Human,
                text: "two images".into(),
                reply_to_seq: None,
                created_at_ms: 1_700_000_000_100,
                metrics: None,
                attachments: Some(vec![
                    zerocode_core::bots::BotMessageAttachmentMeta {
                        display_path: "present.png".into(),
                        line_start: None,
                        line_end: None,
                        byte_len: 9,
                        truncated: false,
                        stored_rel_path: Some("present.png".into()),
                        mime_type: Some("image/png".into()),
                        is_image: true,
                        width: Some(10),
                        height: Some(10),
                        retry_fingerprint: None,
                    },
                    zerocode_core::bots::BotMessageAttachmentMeta {
                        display_path: "missing.png".into(),
                        line_start: None,
                        line_end: None,
                        byte_len: 9,
                        truncated: false,
                        stored_rel_path: Some("missing.png".into()),
                        mime_type: Some("image/png".into()),
                        is_image: true,
                        width: Some(10),
                        height: Some(10),
                        retry_fingerprint: None,
                    },
                ]),
            },
        )
        .unwrap();

        let err = fork_channel(
            dir.path(),
            TurnHand::Person,
            &source.id,
            0,
            Some("Half Fork"),
            Some(1),
            || Ok(()),
        )
        .unwrap_err();
        assert_eq!(err, "attachment_not_found");

        let attachments_root = bots_root(dir.path()).join("attachments");
        let leaked_dirs: Vec<_> = fs::read_dir(&attachments_root)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() && path != &src_attach)
            .collect();
        assert!(
            leaked_dirs.is_empty(),
            "failed fork left partial attachment dir(s): {leaked_dirs:?}"
        );
    }

    #[test]
    fn find_channel_message_by_seq_finds_messages_older_than_500() {
        let dir = tempfile::tempdir().expect("tempdir");
        for seq in 1..=550_u64 {
            append_channel_message(
                dir.path(),
                &ChannelMessage {
                    seq,
                    channel_id: MAIN_CHANNEL.into(),
                    sender_id: "person".into(),
                    kind: ChannelMessageKind::Human,
                    text: format!("msg {seq}"),
                    reply_to_seq: None,
                    created_at_ms: 1_700_000_000_000 + seq as i64,
                    metrics: None,
                    attachments: None,
                },
            )
            .unwrap();
        }

        let oldest = find_channel_message_by_seq(dir.path(), MAIN_CHANNEL, 1)
            .expect("scan channel")
            .expect("seq 1 must be found past 500 messages");
        assert_eq!(oldest.seq, 1);
        assert_eq!(oldest.text, "msg 1");
    }
}
