//! Crash-safe on-disk persistence for ZeroCode Bots:
//! - `<config_root>/bots/registry.json` via `atomic_file::write_atomically`
//! - `<config_root>/bots/bots/<bot_id>/ROLE.md` sealed `0600` (`write_atomically_sealed`)
//! - `<config_root>/bots/bots/<bot_id>/MEMORY.md` & `cursor.json`
//! - `<config_root>/bots/pending_queue.json` sealed `0600`
//! - `<config_root>/bots/channels/<channel_id>.jsonl` append-only log with 8 KiB
//!   byte-boundary reverse chunk pagination (no `.idx` sidecar required)

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use zerocode_core::atomic_file::{write_atomically, write_atomically_sealed};
use zerocode_core::bots::model::validate_bot_id;
use zerocode_core::bots::{
    BotRegistry, BotSpec, ChannelMessage, MAX_MEMORY_BYTES, MemoryDocument, QueuedHumanMessage,
    QueuedMessageStatus, RoleDocument, RoutineScheduler, TurnContextCursor,
};

const BOTS_DIR: &str = "bots";
const REGISTRY_FILE: &str = "registry.json";
const ROUTINES_FILE: &str = "routines.json";
const PENDING_QUEUE_FILE: &str = "pending_queue.json";
const BOTS_SUBDIR: &str = "bots";
const CHANNELS_SUBDIR: &str = "channels";
const ROLE_FILE: &str = "ROLE.md";
const MEMORY_FILE: &str = "MEMORY.md";
const CURSOR_FILE: &str = "cursor.json";
const WORKSPACE_SUBDIR: &str = "workspace";
const REVERSE_CHUNK_BYTES: u64 = 8_192;
pub(crate) const MAX_SINGLE_LINE_BYTES: usize = 16 * 1024 * 1024;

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

fn bots_root(config_root: &Path) -> PathBuf {
    config_root.join(BOTS_DIR)
}

fn registry_path(config_root: &Path) -> PathBuf {
    bots_root(config_root).join(REGISTRY_FILE)
}

fn routines_path(config_root: &Path) -> PathBuf {
    bots_root(config_root).join(ROUTINES_FILE)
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

fn channel_path(config_root: &Path, channel_id: &str) -> Result<PathBuf, String> {
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    Ok(bots_root(config_root)
        .join(CHANNELS_SUBDIR)
        .join(format!("{channel_id}.jsonl")))
}

fn ensure_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|err| format!("failed creating {}: {err}", dir.display()))
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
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
    let path = routines_path(config_root);
    if !path.exists() {
        return Ok(RoutineScheduler::default());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|err| format!("failed reading {}: {err}", path.display()))?;
    serde_json::from_str(&raw).map_err(|err| format!("invalid routines JSON: {err}"))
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

/// Reads `ROLE.md`, `MEMORY.md`, and `cursor.json` for `bot_id`.
pub(crate) fn read_bot_docs(config_root: &Path, bot_id: &str) -> Result<BotDocsPayload, String> {
    let dir = bot_dir(config_root, bot_id)?;
    let role_path = dir.join(ROLE_FILE);
    let mem_path = dir.join(MEMORY_FILE);
    let cursor_path = dir.join(CURSOR_FILE);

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
    let cursor = if cursor_path.exists() {
        let raw = fs::read_to_string(&cursor_path)
            .map_err(|err| format!("failed reading {}: {err}", cursor_path.display()))?;
        serde_json::from_str(&raw).unwrap_or_default()
    } else {
        TurnContextCursor::default()
    };

    Ok(BotDocsPayload {
        bot_id: bot_id.to_string(),
        role_bytes: role_md.len(),
        memory_bytes: memory_md.len(),
        role_md,
        memory_md,
        cursor,
    })
}

/// Validates and atomically writes `ROLE.md` (0600) and bounded `MEMORY.md`.
pub(crate) fn save_bot_docs(
    config_root: &Path,
    bot_id: &str,
    role_md: &str,
    memory_md: &str,
) -> Result<BotDocsPayload, String> {
    let dir = bot_dir(config_root, bot_id)?;
    ensure_dir(&dir)?;

    let validated_role = RoleDocument::parse(role_md).map_err(|err| err.to_string())?;
    let mut mem_doc = MemoryDocument::parse(memory_md);
    mem_doc.compact_to_budget(MAX_MEMORY_BYTES);
    let rendered_mem = mem_doc.render();

    write_private_file(&dir.join(ROLE_FILE), validated_role.as_str().as_bytes())?;
    write_atomically(&dir.join(MEMORY_FILE), rendered_mem.as_bytes())
        .map_err(|err| format!("failed writing MEMORY.md: {err}"))?;

    let cursor_path = dir.join(CURSOR_FILE);
    let cursor = if cursor_path.exists() {
        fs::read_to_string(&cursor_path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    } else {
        TurnContextCursor::default()
    };

    Ok(BotDocsPayload {
        bot_id: bot_id.to_string(),
        role_bytes: validated_role.as_str().len(),
        memory_bytes: rendered_mem.len(),
        role_md: validated_role.as_str().to_string(),
        memory_md: rendered_mem,
        cursor,
    })
}

/// Saves updated `TurnContextCursor` for prompt-cache hit tracking and re-anchoring.
pub(crate) fn save_cursor(
    config_root: &Path,
    bot_id: &str,
    cursor: &TurnContextCursor,
) -> Result<(), String> {
    let dir = bot_dir(config_root, bot_id)?;
    ensure_dir(&dir)?;
    let bytes = serde_json::to_vec(cursor).map_err(|err| format!("cursor encode: {err}"))?;
    write_atomically(&dir.join(CURSOR_FILE), &bytes)
        .map_err(|err| format!("failed writing cursor: {err}"))
}

/// Lists persisted shared channel room IDs, always starting with `"ch-main"`.
pub(crate) fn list_channels(config_root: &Path) -> Vec<String> {
    let mut rooms = vec!["ch-main".to_string()];
    let dir = bots_root(config_root).join(CHANNELS_SUBDIR);
    if let Ok(entries) = fs::read_dir(&dir) {
        let mut extra = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && stem != "ch-main"
                && validate_bot_id(stem).is_ok()
            {
                extra.push(stem.to_string());
            }
        }
        extra.sort();
        extra.dedup();
        rooms.extend(extra);
    }
    rooms
}

/// Appends one `ChannelMessage` line to `channels/<channel_id>.jsonl`.
pub(crate) fn append_channel_message(
    config_root: &Path,
    msg: &ChannelMessage,
) -> Result<(), String> {
    let path = channel_path(config_root, &msg.channel_id)?;
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }
    let mut line = serde_json::to_string(msg).map_err(|err| format!("serialize message: {err}"))?;
    line.push('\n');

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|err| format!("failed opening {}: {err}", path.display()))?;
    file.write_all(line.as_bytes())
        .map_err(|err| format!("failed appending {}: {err}", path.display()))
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

        for room in ["design-room", "alpha-room", "ch-main"] {
            let msg = ChannelMessage {
                seq: 1,
                channel_id: room.to_string(),
                sender_id: "person".to_string(),
                kind: ChannelMessageKind::Human,
                text: "hello".to_string(),
                reply_to_seq: None,
                created_at_ms: 1_000,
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
        };
        let oversized = ChannelMessage {
            seq: 2,
            channel_id: "ch-main".to_string(),
            sender_id: "bot-alpha".to_string(),
            kind: ChannelMessageKind::Bot,
            text: "x".repeat(20_000),
            reply_to_seq: Some(1),
            created_at_ms: 2_000,
        };
        let valid_after = ChannelMessage {
            seq: 3,
            channel_id: "ch-main".to_string(),
            sender_id: "bot-alpha".to_string(),
            kind: ChannelMessageKind::Bot,
            text: "after".to_string(),
            reply_to_seq: Some(1),
            created_at_ms: 3_000,
        };
        append_channel_message(dir.path(), &valid_before).expect("append 1");
        append_channel_message(dir.path(), &oversized).expect("append 2");
        append_channel_message(dir.path(), &valid_after).expect("append 3");

        let page = read_channel_page_with_line_cap(dir.path(), "ch-main", None, 10, 512)
            .expect("read bounded page");
        let seqs: Vec<u64> = page.messages.iter().map(|m| m.seq).collect();
        assert_eq!(seqs, vec![1, 3]);
    }
}
