//! Terminal commands.

use crate::computer_use::self_surface::Hand;
use crate::*;
use zerocode_core::agent::{Injected, prompt_injection};
use zerocode_core::capabilities::SpawnRoad;
use zerocode_core::live_hook_turns::LiveTurnBuffer;
use zerocode_core::secret_prompt::{SecretKind, SecretPrompt};

/// Open the floating panel's shell, if it is not already running.
///
/// A PLAIN shell, whatever the new-terminal command says. Orca's floating
/// workspace never auto-starts an agent — the panel opens onto an empty state
/// (`isEmptyFloatingWorkspacePanelVisible`,
/// remote-runtime-pty-recovery-state-DSp6CaQ4.js) and only an explicit ⌘T
/// inside it creates a tab. The one terminal this panel auto-opens is the
/// quick shell beside the work, and was asked for in exactly those words:
/// "claude 실행이 아니고 터미널이 실행되게 해야함". No agent recording
/// either — a shell born plain was not born an agent; one STARTED in it by
/// hand is recorded by its own hook, the road every hand-started agent takes.
/// The answer is the seat's header label ([`floating_seat_label`]): where the
/// shell REALLY sits. It seats at the floating-workspace preference — Orca's
/// contract, where the panel is a global surface whose directory the settings
/// page owns (default `~`), not a view of the active worktree — and the
/// already-running branch answers the seat remembered at spawn, because the
/// preference may have moved since and a header that follows the setting
/// around while the shell stays put is the small lie that costs an hour.
#[tauri::command(async)]
pub(crate) fn open_terminal(
    state: State<'_, AppState>,
    rows: u16,
    cols: u16,
) -> Result<String, String> {
    if state.terminals().contains_key(&FLOAT_TERM) {
        return Ok(state.float_seat().clone().unwrap_or_default());
    }
    let prefs = load_settings_for_boot(state.settings())
        .document
        .floating_workspace;
    let seat = resolved_floating_workspace_seat(&prefs)?;
    let label = floating_seat_label(&seat);
    let (pty, _program) = spawn_shell(
        &state,
        FLOAT_TERM,
        rows,
        cols,
        ShellStartup::Plain,
        state.active_root(),
        Some(seat),
    )?;
    state.hold_terminal(FLOAT_TERM, pty);
    *state.float_seat() = Some(label.clone());
    // Same reason as a terminal tab: the shell prints its prompt the moment it
    // starts, and nobody typed to earn a wake. Left out, the first thing this
    // panel ever shows waits out a whole idle nap.
    state.cadence().wake();
    Ok(label)
}

/// How long a pane's notice may be: a few sentences, never a page.
const NOTICE_CHARS: usize = 1_024;

/// A pane's notice as the bytes its screen is fed (t-12063): the words the
/// webview sent, each line on its own row, after the restored screen and
/// before the shell's prompt. Control characters go — this is text to read,
/// and a sequence riding in it would set modes on a terminal the shell is
/// about to own — and so does anything past [`NOTICE_CHARS`].
pub(crate) fn notice_bytes(words: &str) -> Vec<u8> {
    let kept: String = words
        .chars()
        .filter(|one| *one == '\n' || !one.is_control())
        .take(NOTICE_CHARS)
        .collect();
    let lines: Vec<&str> = kept
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return Vec::new();
    }
    format!("\r\n{}\r\n", lines.join("\r\n")).into_bytes()
}

/// Open a shell of its own for a new terminal tab, and say which it is.
///
/// Orca's centre opens terminals as tabs and each one is a separate process
/// (docs/reverse/orca-ui-inventory.md 1-e). The id comes back because the view
/// has to address frames and keystrokes to this shell and no other — several
/// are alive at once, which is the whole point.
///
/// The window's door: a terminal the person opens belongs to the checkout in
/// front ([`open_term_tab_in`]).
#[tauri::command(async)]
pub(crate) fn open_term_tab(
    state: State<'_, AppState>,
    rows: u16,
    cols: u16,
    plain: Option<bool>,
    cwd: Option<String>,
    // A restored leaf's closed-window screen, put back before the shell's
    // first byte is parsed (`replay_stored_screen`).
    restore: Option<super::settings::StoredScreen>,
    // Words the pane says before its shell's first byte (t-12063): what the
    // shell stands in for — a conversation that could not come back, or one
    // already open in another pane — in the person's language, from the
    // webview. Drawn on the pane's screen, never typed at the shell.
    notice: Option<String>,
) -> Result<TermId, String> {
    let root = state.active_root();
    open_term_tab_in(state, root, rows, cols, plain, cwd, restore, notice)
}

/// A terminal tab's shell, belonging to `root`: the checkout its hook
/// coordinates and history name, where it starts, and what `cwd` is fenced to
/// ([`fenced_seat`]). The person's door passes the checkout in front; an
/// agent's `zerocode-ssh open --local` passes the one [`agent_shell_root`]
/// reads off the pane that asked.
#[allow(clippy::too_many_arguments)] // The tab's words, and the checkout it belongs to.
pub(crate) fn open_term_tab_in(
    state: State<'_, AppState>,
    root: PathBuf,
    rows: u16,
    cols: u16,
    plain: Option<bool>,
    cwd: Option<String>,
    restore: Option<super::settings::StoredScreen>,
    notice: Option<String>,
) -> Result<TermId, String> {
    // 트리의 "Open in Terminal"(Orca :204-212)이 앉힐 자리 — 담장 안의
    // 디렉터리만. 인자가 없으면 그 체크아웃의 루트에 앉는다.
    let seat = fenced_seat(&root, cwd)?;
    // The id is taken BEFORE the spawn: the shell's own environment has to
    // carry the pane key it will report under, and a key minted after the child
    // exists is a key the child never saw.
    let id = state.take_term_id();
    let startup = if plain.unwrap_or(false) {
        ShellStartup::Plain
    } else {
        ShellStartup::Configured
    };
    let (mut pty, program) = spawn_shell(&state, id, rows, cols, startup, root, Some(seat))?;
    if let Some(screen) = &restore {
        super::settings::replay_stored_screen(state.config_root(), screen, pty.terminal_mut());
    }
    if let Some(words) = notice.as_deref() {
        pty.terminal_mut().feed(&notice_bytes(words));
    }
    state.hold_terminal(id, pty);
    // A terminal whose configured command IS an agent was an agent session
    // from its first frame — the send menu should know without waiting for
    // anything to be typed.
    if let Some(agent) = agent_for_program(&program) {
        state.agent_terms().insert(id, agent);
    }
    // A shell prints its prompt the moment it starts, and that first frame is
    // the one a person is waiting on.
    state.cadence().wake();
    Ok(id)
}

/// The window's word on where it seated a terminal an agent opened
/// (t-66346): the checkout and the stage group, for the open's answer
/// (`seatedIn`). Kept only for a pane an open is waiting on, and said by the
/// main window alone.
#[tauri::command]
pub(crate) fn ssh_agent_seated(
    webview: tauri::Webview,
    term: TermId,
    worktree: Option<String>,
    group: Option<u32>,
) -> Result<bool, String> {
    let _crumb = crate::crumbs::Command::enter("ssh_agent_seated");
    from_the_main_webview(&webview)?;
    Ok(agent_term_seats().note(term, AgentTermSeat { worktree, group }))
}

/// A helper's conversation, from `after` onward.
///
/// The page a person opens on a helper row. Orca has no such page — its
/// helpers are rows and nothing else, because a helper has no pty of its own
/// and its output IS its parent's. That is true here too, and this is the
/// other half of the truth: the VENDOR keeps the helper's own transcript on
/// disk, so the conversation exists even though no terminal ever showed it.
///
/// Complete lines only, and never more than [`SUBAGENT_LOG_CHUNK`] at once
/// from a cursor: the file is being appended to while it is read, and half a
/// line is not yet a fact. `before` reads back from a place instead — the
/// page's 「이전 기록 더 보기」 ([`LogRead`]).
#[tauri::command(async)]
pub(crate) fn subagent_log(
    state: State<'_, AppState>,
    term: TermId,
    id: String,
    after: Option<u64>,
    before: Option<u64>,
    whole: Option<bool>,
) -> Result<SubagentLog, String> {
    if !is_subagent_id(&id) {
        return Err("helper id가 아닙니다".to_string());
    }
    let read = LogRead::asked(after, before)?;
    let Some(path) = helper_transcript_path(&state, term, &id) else {
        return Ok(SubagentLog::not_found(after.unwrap_or_default()));
    };
    let mut log = transcript_log_detail(&path, read, whole.unwrap_or(false))?;
    // What the vendor wrote beside the file about what this helper is: the
    // window keeps it from whichever ask first brings it.
    log.about = helper_about(&path);
    Ok(log)
}

/// Where a pane's helper keeps its conversation. The vendor may have said so
/// itself — zo names each running helper's session file in its `subagents`
/// frame and the row remembers it — and failing that, Claude Code's helpers
/// live under the pane's own transcript, the file the one rule names for the
/// pane. The window names a pane and an id, never a path.
fn helper_transcript_path(state: &AppState, term: TermId, id: &str) -> Option<PathBuf> {
    let named = state
        .subagents()
        .get(&term)
        .and_then(|rows| rows.iter().find(|row| row.id == id))
        .and_then(|row| row.transcript.clone());
    if named.is_some() {
        return named;
    }
    let transcript = crate::pane_transcript::pane_transcript(state, term).ok()?;
    find_subagent_transcript(
        &subagent_transcript_root(&transcript.to_string_lossy()),
        id,
        3,
    )
}

/// One image of a pane's conversation, or of its helper's, by the place its
/// reader set the payload aside at (`"<offset>:<len>"`,
/// `zerocode_core::transcript::elide_payloads`): its base64, for the page to
/// draw when the image comes into view (t-6323 A8). The window names a pane
/// and a helper id, never a path, as `pane_log` and `subagent_log` do; the
/// place must lie inside the file and hold base64 alone, so nothing else the
/// file holds can come back through it.
#[tauri::command(async)]
pub(crate) fn pane_image(
    state: State<'_, AppState>,
    term: TermId,
    helper: Option<String>,
    at: String,
) -> Result<String, String> {
    let path = match helper {
        Some(id) => {
            if !is_subagent_id(&id) {
                return Err("helper id가 아닙니다".to_string());
            }
            helper_transcript_path(&state, term, &id)
        }
        None => crate::pane_transcript::pane_transcript(&state, term).ok(),
    }
    .ok_or_else(|| "이 판의 전사를 찾지 못했습니다".to_string())?;
    payload_at(&path, &at)
}

/// The largest payload one image may be fetched as: well past a Retina
/// screenshot's base64, short of a file read whole by mistake.
const IMAGE_PAYLOAD_CAP: usize = 32 * 1024 * 1024;

/// The base64 at `at` (`"<offset>:<len>"`) in `path`, or why not.
pub(crate) fn payload_at(path: &Path, at: &str) -> Result<String, String> {
    use std::io::{Read, Seek};
    let (offset, len) = at
        .split_once(':')
        .and_then(|(offset, len)| Some((offset.parse::<u64>().ok()?, len.parse::<usize>().ok()?)))
        .filter(|(_, len)| *len > 0 && *len <= IMAGE_PAYLOAD_CAP)
        .ok_or_else(|| format!("이미지 자리가 아닙니다: {at}"))?;
    let mut file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    file.seek(std::io::SeekFrom::Start(offset))
        .map_err(|error| error.to_string())?;
    let mut payload = vec![0u8; len];
    file.read_exact(&mut payload)
        .map_err(|error| error.to_string())?;
    if !zerocode_core::transcript::is_payload(&payload) {
        return Err(format!("이미지 자리가 아닙니다: {at}"));
    }
    String::from_utf8(payload).map_err(|error| error.to_string())
}

/// Read either the retained conversation or only its compacted archive.
pub(crate) fn transcript_log_source(
    path: &std::path::Path,
    read: LogRead,
    whole: bool,
    archive: bool,
) -> Result<SubagentLog, String> {
    let mut floor = None;
    let source = if archive {
        let source = path.with_extension("vault.jsonl");
        if !source.is_file() {
            return Ok(SubagentLog::not_found(0));
        }
        use std::io::{BufRead as _, Read as _};
        let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
        let reader = std::io::BufReader::new(file);
        let head = reader
            .take(SUBAGENT_LOG_CHUNK)
            .lines()
            .next()
            .transpose()
            .map_err(|error| error.to_string())?
            .unwrap_or_default();
        let meta: serde_json::Value =
            serde_json::from_str(&head).map_err(|error| error.to_string())?;
        floor = Some(
            meta.pointer("/compaction/first_kept_message_index")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        );
        source
    } else {
        path.to_path_buf()
    };
    let mut log = transcript_log_detail(&source, read, whole)?;
    if let Some(floor) = floor {
        log.turns.retain(|turn| {
            turn.message_index
                .is_some_and(|index| u64::from(index) < floor)
        });
    }
    Ok(log)
}

/// Cursor offset separating Tier 3 PTY block sequence numbers from Tier 1/2
/// file byte offsets and document step counts (stays well under JS
/// `Number.MAX_SAFE_INTEGER`). When a Tier 1/2 transcript later binds, any
/// `after >= TIER3_CURSOR_BASE` is treated as a fresh `Tail` read whose smaller
/// `next` triggers UI replacement cleanly without skipping bytes or steps.
pub(crate) const TIER3_CURSOR_BASE: u64 = 1u64 << 48;

const PTY_BLOCK_PAGE_LIMIT: usize = 40;

/// A pane's own conversation, out of the transcript the one rule names for
/// it (`pane_transcript`), with universal Tier 3 PTY block / screen fallback
/// when no transcript file exists or yields turns yet.
#[tauri::command(async)]
pub(crate) fn pane_log(
    state: State<'_, AppState>,
    term: TermId,
    after: Option<u64>,
    before: Option<u64>,
    whole: Option<bool>,
    archive: Option<bool>,
) -> Result<SubagentLog, String> {
    let read = LogRead::asked(after, before)?;
    let session_id = state
        .pane_sessions()
        .get(&term)
        .map(|session| session.id.clone());
    let Ok(path) = crate::pane_transcript::pane_transcript(&state, term) else {
        let mut log = SubagentLog::not_found(after.unwrap_or_default());
        // A CLI that writes its session once a turn has ended has no file
        // through its first turn: what its hooks told of that turn is the
        // conversation until then (t-125261) — of the pane's own conversation,
        // never of one a CLI the pane ran before told.
        if matches!(read, LogRead::Tail | LogRead::After(_)) {
            log.live_turns = live_rows(&state.pane_live_turns(), term, session_id.as_deref());
            log.found = !log.live_turns.is_empty();
        }
        if !log.found {
            return Ok(pty_blocks_log_for_state(
                &state,
                term,
                read,
                session_id.as_deref(),
            ));
        }
        return Ok(log);
    };
    let archive = archive.unwrap_or(false);
    if archive && state.agent_terms().get(&term).copied() != Some("zo") {
        return Ok(SubagentLog::not_found(0));
    }
    if matches!(read, LogRead::Before(v) if v >= TIER3_CURSOR_BASE) {
        return Ok(pty_blocks_log_for_state(
            &state,
            term,
            read,
            session_id.as_deref(),
        ));
    }
    let from_tier3 = matches!(read, LogRead::After(v) if v >= TIER3_CURSOR_BASE);
    let effective_read = if from_tier3 { LogRead::Tail } else { read };
    // A store that writes its session as one document is read whole, by
    // step — asked of the store row that keeps the file, never of the
    // agent's name (t-124593).
    let whole_doc = crate::pane_transcript::written_whole(&state, term, &path);
    let mut log = if whole_doc {
        whole_document_log(
            || state.pane_live_turns(),
            term,
            session_id.as_deref(),
            &path,
            effective_read,
            whole.unwrap_or(false),
        )?
    } else {
        transcript_log_source(&path, effective_read, whole.unwrap_or(false), archive)?
    };
    if state.pane_sessions().get(&term).map(|session| &session.id) != session_id.as_ref() {
        return Err("conversation-session-changed".into());
    }
    // If a newly created transcript file yields 0 turns while the terminal
    // already has output, keep serving Tier 3 PTY blocks until real turns land.
    let initial_or_zero_read =
        matches!(read, LogRead::Tail) || matches!(read, LogRead::After(v) if v == 0 || from_tier3);
    if !archive
        && initial_or_zero_read
        && log.turns.is_empty()
        && log.live_turns.is_empty()
        && !log.skipped
        && !log.more
        && !log.folded
    {
        let fallback = pty_blocks_log_for_state(&state, term, read, session_id.as_deref());
        if fallback.found {
            return Ok(fallback);
        }
    }
    for turn in &mut log.turns {
        turn.session_id.clone_from(&session_id);
    }
    restart_nudge_runtime::mark_window_notes(log.turns.iter_mut().map(|one| &mut one.turn));
    // A context its transcript counts but does not size is sized by the
    // pane's model in its own CLI's list (Devin's `max_context_tokens`, the
    // number its own screen draws); zo's catalog sizes no other CLI's window
    // — its numbers are zo's own caps (t-125261).
    let agent = state.agent_terms().get(&term).copied();
    if let Some(usage) = log.usage.as_mut().filter(|usage| usage.window == 0)
        && let (Some(agent), Some(model)) = (agent, log.model.as_deref())
        && let Some(window) = crate::summon_lineup::own_listed_window(agent, model)
    {
        usage.window = window;
    }
    Ok(log)
}

fn pty_blocks_log_for_state(
    state: &AppState,
    term: TermId,
    read: LogRead,
    session_id: Option<&str>,
) -> SubagentLog {
    let after_or_default = match read {
        LogRead::After(v) | LogRead::Before(v) => v,
        LogRead::Tail => 0,
    };
    let Some(held) = state.terminals().handle(term) else {
        return SubagentLog::not_found(after_or_default);
    };
    let Some(mut pty) =
        crate::terminal_registry::lock_pty_within(&held, std::time::Duration::from_millis(25))
    else {
        return SubagentLog::not_found(after_or_default);
    };
    pty_blocks_log(pty.terminal_mut().grid_mut(), read, session_id)
}

/// Synthesize a [`SubagentLog`] from a terminal grid's OSC 133 blocks or
/// bounded heuristic screen/scrollback snapshot (Tier 3 PTY fallback).
pub(crate) fn pty_blocks_log(
    grid: &mut zerocode_pty::TerminalGrid,
    read: LogRead,
    session_id: Option<&str>,
) -> SubagentLog {
    let fallback_cursor = match read {
        LogRead::After(v) | LogRead::Before(v) => v,
        LogRead::Tail => 0,
    };
    if grid.has_osc133_blocks() {
        let completed = grid.completed_blocks().clone();
        let active = grid.active_block();
        return match read {
            LogRead::Tail => {
                let total = completed.len();
                let skip = total.saturating_sub(PTY_BLOCK_PAGE_LIMIT);
                let slice: Vec<&zerocode_pty::TerminalBlock> =
                    completed.iter().skip(skip).collect();
                let start = if skip > 0 {
                    slice
                        .first()
                        .map_or(0, |block| TIER3_CURSOR_BASE + block.seq)
                } else {
                    0
                };
                let next_seq = slice.last().map_or(0, |block| block.seq);
                let turns = blocks_to_line_turns(&slice, session_id);
                let live_turns = active.as_ref().map_or_else(Vec::new, block_to_turns);
                let found = !turns.is_empty() || !live_turns.is_empty();
                SubagentLog {
                    skipped: false,
                    turns,
                    model: None,
                    next: if found {
                        TIER3_CURSOR_BASE + next_seq
                    } else {
                        0
                    },
                    found,
                    more: false,
                    folded: start > 0,
                    start,
                    usage: None,
                    about: None,
                    live_turns,
                }
            }
            LogRead::After(after) => {
                let after_seq = after.saturating_sub(TIER3_CURSOR_BASE);
                let slice: Vec<&zerocode_pty::TerminalBlock> = completed
                    .iter()
                    .filter(|block| block.seq > after_seq)
                    .collect();
                let max_seq = slice.last().map_or(after_seq, |block| block.seq);
                let turns = blocks_to_line_turns(&slice, session_id);
                let live_turns = active.as_ref().map_or_else(Vec::new, block_to_turns);
                let found = !completed.is_empty() || !live_turns.is_empty();
                SubagentLog {
                    skipped: false,
                    turns,
                    model: None,
                    next: if found {
                        TIER3_CURSOR_BASE + max_seq
                    } else {
                        after
                    },
                    found,
                    more: false,
                    folded: false,
                    start: 0,
                    usage: None,
                    about: None,
                    live_turns,
                }
            }
            LogRead::Before(before) => {
                if before < TIER3_CURSOR_BASE {
                    return SubagentLog::not_found(before);
                }
                let before_seq = before - TIER3_CURSOR_BASE;
                let older: Vec<&zerocode_pty::TerminalBlock> = completed
                    .iter()
                    .filter(|block| block.seq < before_seq)
                    .collect();
                let skip = older.len().saturating_sub(PTY_BLOCK_PAGE_LIMIT);
                let slice: Vec<&zerocode_pty::TerminalBlock> =
                    older.into_iter().skip(skip).collect();
                let start = if skip > 0 {
                    slice
                        .first()
                        .map_or(0, |block| TIER3_CURSOR_BASE + block.seq)
                } else {
                    0
                };
                let more = completed
                    .back()
                    .is_some_and(|block| block.seq >= before_seq);
                let turns = blocks_to_line_turns(&slice, session_id);
                SubagentLog {
                    skipped: false,
                    turns,
                    model: None,
                    next: before,
                    found: true,
                    more,
                    folded: start > 0,
                    start,
                    usage: None,
                    about: None,
                    live_turns: Vec::new(),
                }
            }
        };
    }

    if matches!(read, LogRead::Before(_)) {
        return SubagentLog {
            skipped: false,
            turns: Vec::new(),
            model: None,
            next: fallback_cursor,
            found: true,
            more: false,
            folded: false,
            start: 0,
            usage: None,
            about: None,
            live_turns: Vec::new(),
        };
    }

    let Some(snapshot) = grid.heuristic_snapshot() else {
        return SubagentLog::not_found(fallback_cursor);
    };
    let seq = snapshot.seq;
    let live_turns = block_to_turns(snapshot);
    let found = !live_turns.is_empty();
    SubagentLog {
        skipped: false,
        turns: Vec::new(),
        model: None,
        next: if found {
            TIER3_CURSOR_BASE + seq
        } else {
            fallback_cursor
        },
        found,
        more: false,
        folded: false,
        start: 0,
        usage: None,
        about: None,
        live_turns,
    }
}

fn blocks_to_line_turns(
    blocks: &[&zerocode_pty::TerminalBlock],
    session_id: Option<&str>,
) -> Vec<LineTurn> {
    let mut out = Vec::new();
    for block in blocks {
        for turn in block_to_turns(block) {
            out.push(LineTurn {
                line: TIER3_CURSOR_BASE + block.seq,
                message_index: None,
                session_id: session_id.map(str::to_string),
                turn,
            });
        }
    }
    out
}

fn block_to_turns(
    block: &zerocode_pty::TerminalBlock,
) -> Vec<zerocode_core::transcript::TranscriptTurn> {
    use zerocode_core::transcript::{TranscriptTool, TranscriptTurn};
    let command = block.command.trim();
    let output = block.output.trim();
    if command.is_empty() && output.is_empty() && block.exit_code.is_none_or(|c| c == 0) {
        return Vec::new();
    }
    if command.is_empty() {
        let text = if output.is_empty() {
            block
                .exit_code
                .map_or_else(String::new, |code| format!("exit code {code}"))
        } else if let Some(code) = block.exit_code.filter(|code| *code != 0) {
            format!("{output}\n\nexit code {code}")
        } else {
            output.to_string()
        };
        return vec![TranscriptTurn {
            role: "assistant".to_string(),
            text,
            at_ms: Some(block.started_at_ms),
            tool: None,
            images: Vec::new(),
        }];
    }
    let call_id = format!("pty-{}", block.seq);
    let is_error = block.exit_code.is_some_and(|code| code != 0);
    let mut turns = vec![TranscriptTurn {
        role: "tool".to_string(),
        text: format!("Bash · {command}"),
        at_ms: Some(block.started_at_ms),
        tool: Some(TranscriptTool {
            call_id: call_id.clone(),
            name: "Bash".to_string(),
            kind: "bash".to_string(),
            input: command.to_string(),
            is_error: false,
            edits: Vec::new(),
            file: None,
            facts: None,
        }),
        images: Vec::new(),
    }];
    if !output.is_empty() || block.exit_code.is_some() {
        let result_text = if output.is_empty() {
            block
                .exit_code
                .map_or_else(String::new, |code| format!("exit code {code}"))
        } else if let Some(code) = block.exit_code.filter(|code| *code != 0) {
            format!("{output}\n\nexit code {code}")
        } else {
            output.to_string()
        };
        turns.push(TranscriptTurn {
            role: "tool_result".to_string(),
            text: result_text,
            at_ms: block.finished_at_ms.or(Some(block.started_at_ms)),
            tool: Some(TranscriptTool {
                call_id,
                name: "Bash".to_string(),
                kind: "bash".to_string(),
                input: String::new(),
                is_error,
                edits: Vec::new(),
                file: None,
                facts: None,
            }),
            images: Vec::new(),
        });
    }
    turns
}

/// The turns a pane's hooks told and its session document does not hold yet,
/// of `session_id`'s conversation only (t-125261): a pane whose CLI changed
/// shows no row the CLI before it told.
pub(crate) fn live_rows(
    held: &HashMap<TermId, LiveTurnBuffer>,
    term: TermId,
    session_id: Option<&str>,
) -> Vec<zerocode_core::transcript::TranscriptTurn> {
    held.get(&term)
        .map(|live| live.rows_of(session_id))
        .unwrap_or_default()
}

/// A pane's conversation out of a session document its CLI writes whole,
/// beside the turns its hooks told (t-125261). A read on from where the last
/// one ended, of the file unchanged — its size and time — finds nothing new
/// and is answered without reading the file again: a document is read and
/// parsed whole, and the hooks of a running turn ask the page to read at
/// every call while the CLI writes nothing. A read that parsed the document
/// tells the hooks' turns which of them it holds now
/// ([`LiveTurnBuffer::reconcile`]); what still stands of them rides the answer
/// as `live_turns`. `held` is taken for a moment at a time, never across the
/// read.
pub(crate) fn whole_document_log<'a>(
    held: impl Fn() -> MutexGuard<'a, HashMap<TermId, LiveTurnBuffer>>,
    term: TermId,
    session_id: Option<&str>,
    path: &Path,
    read: LogRead,
    whole: bool,
) -> Result<SubagentLog, String> {
    let (LogRead::Tail | LogRead::After(_)) = read else {
        return document_log(path, read, whole);
    };
    let stamp = crate::pane_runtime::file_stamp(path);
    if let (LogRead::After(after), Some(stamp)) = (read, stamp) {
        let live = held();
        if usize::try_from(after).is_ok_and(|after| {
            live.get(&term)
                .is_some_and(|buffer| buffer.read_unchanged(session_id, stamp, after))
        }) {
            let mut log = document_nothing_new(after, false);
            log.live_turns = live_rows(&live, term, session_id);
            return Ok(log);
        }
    }
    let mut live_turns = None;
    let mut log = document_read_within(path, read, whole, LONG_LINE_CAP, |document| {
        let Some(stamp) = stamp else {
            return Some(document.settled);
        };
        // Match against complete questions and their outcomes, including
        // rows before the cursor and the last step the parser held back.
        let rows: Vec<_> = document
            .steps
            .iter()
            .enumerate()
            .flat_map(|(place, step)| step.iter().map(move |row| (place, row)))
            .collect();
        let mut live = held();
        // A competing read may have seen a later rewrite before this parse
        // finished. Leave its cursor and proof alone and wait for a new read.
        if crate::pane_runtime::file_stamp(path) != Some(stamp) {
            return None;
        }
        let visible = live.entry(term).or_default().reconcile(
            session_id,
            zerocode_core::live_hook_turns::DocRead {
                stamp,
                settled: document.settled,
            },
            &rows,
        );
        live_turns = Some(live_rows(&live, term, session_id));
        Some(visible)
    })?;
    log.live_turns = live_turns.unwrap_or_else(|| live_rows(&held(), term, session_id));
    Ok(log)
}

/// The tail of a pane's own transcript, as lines joined for the readers
/// that scan a chunk (`zerocode_core::transcript::effort_in`), or `None`
/// where no file can be named or read.
///
/// A tail that names no effort is led by the newest Codex `turn_context`
/// further back, when one stands: Codex writes the effort once, as a turn
/// opens, and a long turn's output pushes it past the tail — the chip said
/// 「기본」 for a pane running at xhigh, and its rungs stood unpressable as
/// unknown (2026-11-08). Put first, the older line is the newest effort the
/// chunk holds, and the record the press is told apart by stays that turn's.
fn pane_tail(state: &AppState, term: TermId) -> Option<String> {
    use zerocode_core::transcript;
    let path = crate::pane_transcript::pane_transcript(state, term).ok()?;
    let tail = transcript::tail_lines(&path)?.join("\n");
    if transcript::effort_in(&tail).is_some() {
        return Some(tail);
    }
    match transcript::newest_line_holding(&path, "\"turn_context\"", transcript::LOOK_BACK_BYTES) {
        Some(opening) if !tail.contains(&opening) => Some(format!("{opening}\n{tail}")),
        _ => Some(tail),
    }
}

/// The composer's effort chip for a pane (t-81532): the effort the session's
/// own record says it ran its last turn at — the summons' word before any
/// turn, nothing for the CLI's default — the rungs a press can pick, and why
/// a press cannot move it now when it cannot.
#[tauri::command(async)]
pub(crate) fn pane_effort(app: AppHandle, term: TermId) -> zerocode_core::effort_chip::EffortChip {
    let tail = pane_tail(&app.state::<AppState>(), term);
    let host = crate::agent_tools_runtime::TeamWindow { app };
    crate::orchestration::step_effort::pane_effort(&host, term, tail.as_deref())
}

/// A press on the composer's effort chip (t-81532): move the pane's effort
/// to `to` for this session only, on the road the step-effort seat drives
/// (Claude Code's `/effort` picker, an arrow a rung and `s`), between turns
/// only. The main window only, after the renderer's own confirm of what the
/// move costs. Refused by a code the chip says in the person's language.
#[tauri::command]
pub(crate) async fn pane_effort_press(
    app: AppHandle,
    webview: tauri::Webview,
    term: TermId,
    to: String,
) -> Result<zerocode_core::effort_chip::EffortChip, String> {
    let _crumb = crate::crumbs::Command::enter("pane_effort_press");
    crate::only_the_main_webview(&webview, "노력은 메인 창의 입력칸에서만 바꿉니다")?;
    tauri::async_runtime::spawn_blocking(move || {
        let tail = pane_tail(&app.state::<AppState>(), term);
        let host = crate::agent_tools_runtime::TeamWindow { app };
        crate::orchestration::step_effort::press(&host, term, tail.as_deref(), &to)
            .map_err(crate::orchestration::step_effort::PressRefused::code)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The longest line a transcript read takes whole: past a message with a
/// handful of screenshots in it, short of reading a runaway file into memory.
/// A longer one is skipped, as every long line was before.
const LONG_LINE_CAP: u64 = 32 * 1024 * 1024;

/// Which stretch of a transcript a page asks for (t-82901).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogRead {
    /// From this byte on: a page following its file as it grows.
    After(u64),
    /// The newest turns, read back from the file's end: a page opening on a
    /// conversation.
    Tail,
    /// The turns whose lines end at this byte, read back from it: a page
    /// reaching above the first turn it holds (「이전 기록 더 보기」).
    Before(u64),
}

impl LogRead {
    /// What a page's ask names: a cursor to read on from, a place to read
    /// back from, or neither — never both.
    pub(crate) fn asked(after: Option<u64>, before: Option<u64>) -> Result<Self, String> {
        match (after, before) {
            (Some(_), Some(_)) => {
                Err("a read goes on from a cursor or back from a place, not both".to_string())
            }
            (Some(after), None) => Ok(Self::After(after)),
            (None, Some(before)) => Ok(Self::Before(before)),
            (None, None) => Ok(Self::Tail),
        }
    }
}

/// How far one read back reaches, and what it gathers before it stops
/// ([`transcript_log_back`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct BackReach {
    /// The bytes one step back reads.
    pub(crate) step: u64,
    /// It stops once this many turns a person reads are gathered.
    pub(crate) said: usize,
    /// It stops once this many turns of any kind are gathered.
    pub(crate) rows: usize,
    /// It takes no further step once this many bytes are read — but a line it
    /// stands inside with no line taken yet is read whole, up to `long_line`,
    /// so every read makes its way up.
    pub(crate) budget: u64,
    /// The longest line it takes whole: a read that meets a longer one stops
    /// inside it and says so (`skipped`), and the next read passes over the
    /// rest.
    pub(crate) long_line: u64,
}

/// The page's reach: a step of [`SUBAGENT_LOG_CHUNK`], as the read from a
/// cursor takes, until [`TRANSCRIPT_SAID_TURNS`] said turns or
/// [`TRANSCRIPT_BACK_ROWS`] turns of any kind are gathered or
/// [`TRANSCRIPT_BACK_BUDGET`] is read.
pub(crate) const PAGE_REACH: BackReach = BackReach {
    step: SUBAGENT_LOG_CHUNK,
    said: TRANSCRIPT_SAID_TURNS,
    rows: TRANSCRIPT_BACK_ROWS,
    budget: TRANSCRIPT_BACK_BUDGET,
    long_line: LONG_LINE_CAP,
};

/// A page's first read, from the file's end: the page's reach held to one
/// step — the newest [`SUBAGENT_LOG_CHUNK`]'s whole lines, what the first
/// read cost before t-82901 — so a conversation stands on its newest turns
/// as soon as it did then. The page reads up from where they begin with
/// [`PAGE_REACH`] once they are drawn: a first read by turns took up to
/// [`TRANSCRIPT_BACK_BUDGET`] and the page stood empty while it was read
/// (the person, 10-29 17:2x: 「열면 바로 그려지지 않음」). The budget holds for
/// whole lines: a last line still being written, or one longer than a step,
/// is read to its start first — up to the long-line cap, as the read before
/// t-82901 read it (`long_line_log`).
pub(crate) const FIRST_REACH: BackReach = BackReach {
    budget: SUBAGENT_LOG_CHUNK,
    ..PAGE_REACH
};

/// One window of a transcript as the one reader read it: the page's answer,
/// and the stretch of the file it came out of. What the reading cost is
/// counted where every read passes, not added up here — see [`Metered`].
struct WindowRead {
    log: SubagentLog,
    /// The whole lines the read decoded, as a stretch of the file.
    lines: std::ops::Range<u64>,
    /// Whether the window held a line end at all — with no whole line in
    /// it, the difference between a line still being written and one too
    /// long for the window.
    ended: bool,
}

/// Where each whole line in `bytes` stands — every one ending at its line
/// end; what follows the last line end is not a line yet.
fn line_spans(bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
    let mut spans = Vec::new();
    let mut begins = 0;
    for (at, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            spans.push(begins..at + 1);
            begins = at + 1;
        }
    }
    spans
}

/// One whole line of a transcript, which begins at `at` in its file, as the
/// words core's reader reads: its payloads set aside, each leaving its place
/// in the file (t-6323 A8).
fn line_text(line: &[u8], at: u64) -> String {
    let bytes = zerocode_core::transcript::elide_payloads(line, at);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The turns one line's words say, each with the place its line begins at
/// (t-82901). What a line MEANS is core's: one owner for the shape of a
/// transcript.
fn line_turns(text: &str, at: u64, detail: zerocode_core::transcript::Detail) -> Vec<LineTurn> {
    #[derive(serde::Deserialize)]
    struct MessageIndex {
        #[serde(rename = "type")]
        kind: String,
        turn_index: Option<u32>,
        vault_seq: Option<u32>,
    }
    let message_index = serde_json::from_str::<MessageIndex>(text)
        .ok()
        .and_then(|record| match record.kind.as_str() {
            "message" => record.turn_index,
            "vault" => record.vault_seq,
            _ => None,
        });
    zerocode_core::transcript::turns_in_with(text, detail)
        .into_iter()
        .map(|turn| LineTurn {
            line: at,
            message_index,
            session_id: None,
            turn,
        })
        .collect()
}

/// Whether a person reads `turn` as something said — by the person or by
/// the agent — rather than a thought, a call or what a call brought back.
fn said_turn(turn: &zerocode_core::transcript::TranscriptTurn) -> bool {
    turn.role == "user" || turn.role == "assistant"
}

/// The whole lines in `bytes`, which begin at `base` in the file, as turns —
/// and the model and the context the newest of them name.
fn lines_log(
    bytes: &[u8],
    base: u64,
    detail: zerocode_core::transcript::Detail,
) -> (
    Vec<LineTurn>,
    Option<String>,
    Option<zerocode_core::transcript::TranscriptUsage>,
) {
    let mut turns = Vec::new();
    let mut texts = Vec::new();
    for span in line_spans(bytes) {
        let at = base + span.start as u64;
        let text = line_text(&bytes[span], at);
        turns.extend(line_turns(&text, at, detail));
        texts.push(text);
    }
    let model = texts
        .iter()
        .rev()
        .find_map(|text| zerocode_core::transcript::model_in(text));
    let usage = texts
        .iter()
        .rev()
        .find_map(|text| zerocode_core::transcript::usage_in(text));
    (turns, model, usage)
}

/// The one line a read found no end inside, read whole with its payloads set
/// aside. It begins at `from`, or — for a read that opened inside it — after
/// the line end before `from`. `None` when it runs past
/// `cap` (the caller skips it); an answer with nothing new, and
/// the cursor left at the line's start, when it has no end yet — it is still
/// being written. The conversation view's road only: `worker-transcript`
/// reads within a budget of its own and never takes it (t-6742).
fn long_line_log<F: std::io::Read + std::io::Seek>(
    file: &mut F,
    from: u64,
    starts_mid_line: bool,
    size: u64,
    folded: bool,
    cap: u64,
    detail: zerocode_core::transcript::Detail,
) -> std::io::Result<Option<WindowRead>> {
    let block = usize::try_from(SUBAGENT_LOG_CHUNK).unwrap_or(1 << 18);
    let mut start = from;
    if starts_mid_line {
        // Back to the line end before `from`, a block at a time.
        let floor = from.saturating_sub(cap);
        let mut cursor = from;
        start = floor;
        while cursor > floor {
            let step = (cursor - floor).min(SUBAGENT_LOG_CHUNK);
            let mut back = vec![0u8; usize::try_from(step).unwrap_or_default()];
            file.seek(std::io::SeekFrom::Start(cursor - step))?;
            file.read_exact(&mut back)?;
            if let Some(at) = back.iter().rposition(|byte| *byte == b'\n') {
                start = cursor - step + at as u64 + 1;
                break;
            }
            cursor -= step;
        }
        if start == floor && floor > 0 {
            return Ok(None);
        }
    }
    file.seek(std::io::SeekFrom::Start(start))?;
    let mut line = Vec::new();
    let mut piece = vec![0u8; block];
    loop {
        let got = file.read(&mut piece)?;
        if got == 0 {
            // No end yet: the line is still being written.
            return Ok(Some(WindowRead {
                log: SubagentLog {
                    turns: Vec::new(),
                    model: None,
                    next: start,
                    found: true,
                    skipped: false,
                    more: false,
                    folded: folded || start > 0,
                    start,
                    usage: None,
                    about: None,
                    live_turns: Vec::new(),
                },
                lines: start..start,
                ended: false,
            }));
        }
        if let Some(at) = piece[..got].iter().position(|byte| *byte == b'\n') {
            line.extend_from_slice(&piece[..=at]);
            break;
        }
        line.extend_from_slice(&piece[..got]);
        if line.len() as u64 > cap {
            return Ok(None);
        }
    }
    let (turns, model, usage) = lines_log(&line, start, detail);
    let next = start + line.len() as u64;
    Ok(Some(WindowRead {
        log: SubagentLog {
            turns,
            model,
            next,
            found: true,
            skipped: false,
            more: next < size,
            folded: folded || start > 0,
            start,
            usage,
            about: None,
            live_turns: Vec::new(),
        },
        lines: start..next,
        ended: true,
    }))
}

/// One transcript's turns, as the page asks for them ([`LogRead`]) — complete
/// lines only, decoded by core's reader, each turn with where its line begins.
/// The one road both doors take (a helper's file, a pane's own), so the two
/// pages cannot learn to read the same file differently. From a cursor, never
/// more than [`SUBAGENT_LOG_CHUNK`] at once; with none, back by turns within
/// the last chunk ([`FIRST_REACH`]), and from a place, back by turns
/// ([`transcript_log_back`], [`PAGE_REACH`]): a page opens on the newest
/// turns, `folded` says whether anything stood above them, and `start` is
/// where a read of what stood above ends.
pub(crate) fn transcript_log_at(
    path: impl AsRef<std::path::Path>,
    read: LogRead,
) -> Result<SubagentLog, String> {
    transcript_log_detail(path, read, false)
}

/// The explicit search reader keeps complete tool text; ordinary painting
/// keeps its clipped bodies. Both use the same bounded file pages.
pub(crate) fn transcript_log_detail(
    path: impl AsRef<std::path::Path>,
    read: LogRead,
    whole: bool,
) -> Result<SubagentLog, String> {
    let mut file = std::fs::File::open(path.as_ref()).map_err(|error| error.to_string())?;
    let size = file.metadata().map_err(|error| error.to_string())?.len();
    let detail = if whole {
        zerocode_core::transcript::Detail::Whole
    } else {
        zerocode_core::transcript::Detail::Clipped
    };
    match read {
        LogRead::After(after) => transcript_log_window(
            &mut file,
            size,
            Some(after),
            SUBAGENT_LOG_CHUNK,
            Some(LONG_LINE_CAP),
            detail,
        )
        .map(|window| window.log),
        LogRead::Tail => transcript_log_back(&mut file, size, size, FIRST_REACH, detail),
        // Shorter than the place the page holds from: the file was replaced
        // under it, and what stands above that place now is another
        // conversation's. The page's next read on from its cursor says so.
        LogRead::Before(before) if before > size => {
            return Err(format!(
                "the transcript is {size} bytes, shorter than the place {before} the page \
                 reads back from — it was replaced"
            ));
        }
        LogRead::Before(before) => transcript_log_back(&mut file, size, before, PAGE_REACH, detail),
    }
    .map_err(|error| error.to_string())
}

/// A pane's conversation out of a session document its CLI writes whole
/// ([`zerocode_core::vault::Format::written_whole`]; Devin's ATIF file,
/// t-124593), read whole every time — a document has no end to read on
/// from — with its place kept by step where the line reader keeps a byte:
/// a turn's `line` is its step's place in the document, `next` the settled
/// steps read, `start` the first step the answer holds. The three asks and
/// the reaches are the line reader's, counted in turns rather than bytes
/// ([`FIRST_REACH`] from the end, [`PAGE_REACH`] back from a place), and a
/// document shorter than the place a page holds is a replaced one, as a
/// shorter file is.
///
/// A document that does not parse — read while its CLI was writing it — is
/// answered as a line still being written is: nothing new, the cursor where
/// it was. One past [`LONG_LINE_CAP`] is said (`skipped`), never read, as a
/// line past it is. A last step whose call has no result yet is held back
/// ([`zerocode_core::transcript::DocumentRead::settled`]).
pub(crate) fn document_log(
    path: impl AsRef<std::path::Path>,
    read: LogRead,
    whole: bool,
) -> Result<SubagentLog, String> {
    document_log_within(path.as_ref(), read, whole, LONG_LINE_CAP)
}

/// [`document_log`] with the cap handed in, for the test of a document past it.
pub(crate) fn document_log_within(
    path: &std::path::Path,
    read: LogRead,
    whole: bool,
    cap: u64,
) -> Result<SubagentLog, String> {
    document_read_within(path, read, whole, cap, |document| Some(document.settled))
}

/// What a read of a session document answers when it brings nothing new: the
/// cursor where it was, and `skipped` when the document is past the cap.
fn document_nothing_new(held: u64, skipped: bool) -> SubagentLog {
    SubagentLog {
        skipped,
        turns: Vec::new(),
        model: None,
        next: held,
        found: true,
        more: false,
        folded: false,
        start: held,
        usage: None,
        about: None,
        live_turns: Vec::new(),
    }
}

/// Read the document once. `visible_end` withholds a partial turn until
/// its outcome can replace the provisional rows.
fn document_read_within(
    path: &std::path::Path,
    read: LogRead,
    whole: bool,
    cap: u64,
    visible_end: impl FnOnce(&zerocode_core::transcript::DocumentRead) -> Option<usize>,
) -> Result<SubagentLog, String> {
    let held = match read {
        LogRead::After(at) | LogRead::Before(at) => at,
        LogRead::Tail => 0,
    };
    let size = std::fs::metadata(path)
        .map_err(|error| error.to_string())?
        .len();
    if size > cap {
        return Ok(document_nothing_new(held, true));
    }
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let detail = if whole {
        zerocode_core::transcript::Detail::Whole
    } else {
        zerocode_core::transcript::Detail::Clipped
    };
    let Some(document) =
        zerocode_core::transcript::document_read(&String::from_utf8_lossy(&bytes), detail)
    else {
        return Ok(document_nothing_new(held, false));
    };
    let Some(settled) = visible_end(&document) else {
        return Ok(document_nothing_new(held, false));
    };
    let steps: Vec<Vec<LineTurn>> = document
        .steps
        .into_iter()
        .take(settled)
        .enumerate()
        .map(|(place, turns)| {
            turns
                .into_iter()
                .map(|turn| LineTurn {
                    line: place as u64,
                    message_index: None,
                    session_id: None,
                    turn,
                })
                .collect()
        })
        .collect();
    let (from, to) = match read {
        // A document with fewer settled steps than the cursor was replaced:
        // read from its first step, as a file that shrank is read from its
        // first byte.
        LogRead::After(after) => {
            let after = usize::try_from(after).unwrap_or(usize::MAX);
            (if after > settled { 0 } else { after }, settled)
        }
        LogRead::Tail => (steps_back(&steps, settled, &FIRST_REACH), settled),
        LogRead::Before(before) if before > settled as u64 => {
            return Err(format!(
                "the transcript holds {settled} steps, fewer than the place {before} the page \
                 reads back from — it was replaced"
            ));
        }
        LogRead::Before(before) => {
            let before = usize::try_from(before).unwrap_or(settled);
            (steps_back(&steps, before, &PAGE_REACH), before)
        }
    };
    let log = SubagentLog {
        skipped: false,
        turns: steps.into_iter().take(to).skip(from).flatten().collect(),
        model: document.model,
        next: if matches!(read, LogRead::Before(_)) {
            to as u64
        } else {
            settled as u64
        },
        found: true,
        more: matches!(read, LogRead::Before(_)) && to < settled,
        folded: !matches!(read, LogRead::After(_)) && from > 0,
        start: from as u64,
        usage: document.usage,
        about: None,
        live_turns: Vec::new(),
    };
    Ok(log)
}

/// Where a read back from step `before` begins: as far up as the newest
/// `reach.said` said turns or `reach.rows` turns of any kind go — and the
/// document's first step when nothing a person reads stands above that, so
/// a short session's system steps fold nothing away.
fn steps_back(steps: &[Vec<LineTurn>], before: usize, reach: &BackReach) -> usize {
    let (mut said, mut rows, mut start) = (0, 0, before);
    while start > 0 && said < reach.said && rows < reach.rows {
        start -= 1;
        rows += steps[start].len();
        said += steps[start]
            .iter()
            .filter(|one| said_turn(&one.turn))
            .count();
    }
    if steps[..start].iter().all(Vec::is_empty) {
        0
    } else {
        start
    }
}

/// The `step` bytes below `cursor` — fewer at the file's start — and the
/// cursor moved down past them.
fn read_below<F: std::io::Read + std::io::Seek>(
    file: &mut F,
    cursor: &mut u64,
    step: u64,
) -> std::io::Result<Vec<u8>> {
    let take = step.min(*cursor);
    *cursor -= take;
    file.seek(std::io::SeekFrom::Start(*cursor))?;
    let mut bytes = vec![0u8; usize::try_from(take).unwrap_or_default()];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// The turns whose lines end at or before `end`, read back from it a step at
/// a time until `reach` is met (t-82901): newest line first, a line whole or
/// not at all, so the answer begins where a line does (`start`) and a read of
/// what stands above it ends there — nothing twice, nothing between. Before
/// it, a page's first read was its last [`SUBAGENT_LOG_CHUNK`] and nothing
/// more: two or three turns of a long session, and no way up.
///
/// What follows the last line end at or before `end` is not a turn yet: at
/// the file's end, a line still being written — `next` waits at its start, as
/// a read on from a cursor does — and read back from inside a line longer
/// than the long-line cap, the part of it the last read left. A read that
/// meets such a line stops inside it and says so (`skipped`), that place its
/// `start`; the next read goes on from there to the line's start and above
/// it, so every read makes its way up and no read takes more than its budget
/// or the cap and a step. `file` is read here and never opened, and `size` is
/// what its opener measured: every byte this reads lies below `end`, which
/// lies within it. Only a read from the file's end names a model and a
/// context — older lines say nothing of the conversation now.
pub(crate) fn transcript_log_back<F: std::io::Read + std::io::Seek>(
    file: &mut F,
    size: u64,
    end: u64,
    reach: BackReach,
    detail: zerocode_core::transcript::Detail,
) -> std::io::Result<SubagentLog> {
    let newest = end == size;
    let mut cursor = end;
    let mut spent = 0;
    // The bytes read below where the whole lines end, from `cursor` on.
    let mut below = Vec::new();
    let mut stop = None;
    while cursor > 0 && end - cursor < reach.long_line {
        let mut bytes = read_below(file, &mut cursor, reach.step)?;
        spent += bytes.len() as u64;
        if let Some(at) = bytes.iter().rposition(|byte| *byte == b'\n') {
            stop = Some(cursor + at as u64 + 1);
            bytes.truncate(at + 1);
            below = bytes;
            break;
        }
    }
    let (stop, mut skipped) = match stop {
        Some(stop) => (stop, false),
        // The file's first line, still being written: nothing whole yet.
        None if cursor == 0 => (0, false),
        // No line end within the long-line cap: one line too long to take.
        // The next read looks on from where this one stopped.
        None => (cursor, true),
    };
    let mut start = stop;
    // Each line's turns, newest line first.
    let mut lines: Vec<Vec<LineTurn>> = Vec::new();
    let (mut said, mut rows) = (0, 0);
    let (mut model, mut usage) = (None, None);
    // Nothing whole below `end`: nothing to take.
    if stop > 0 {
        'back: loop {
            // `below` is the stretch from `cursor` to `start`: whole lines, after
            // a piece of one that began above `cursor` — unless it began at the
            // file's first byte.
            let first = if cursor == 0 {
                0
            } else {
                below
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .map_or(below.len(), |at| at + 1)
            };
            for span in line_spans(&below[first..]).into_iter().rev() {
                let at = cursor + (first + span.start) as u64;
                let text = line_text(&below[first + span.start..first + span.end], at);
                if newest {
                    model = model.or_else(|| zerocode_core::transcript::model_in(&text));
                    usage = usage.or_else(|| zerocode_core::transcript::usage_in(&text));
                }
                let turns = line_turns(&text, at, detail);
                said += turns.iter().filter(|one| said_turn(&one.turn)).count();
                rows += turns.len();
                lines.push(turns);
                start = at;
                if said >= reach.said || rows >= reach.rows {
                    break 'back;
                }
            }
            below.truncate(first);
            if cursor == 0 {
                break;
            }
            // The steps above, gathered until one holds a line end — where the
            // piece in `below` begins — or the file's first byte, and joined
            // once: a line read a step at a time is not copied again at every
            // step (t-84136; a 32 MiB line was 2 GiB of copying).
            let mut above: Vec<Vec<u8>> = Vec::new();
            let mut piece = below.len() as u64;
            loop {
                if piece > reach.long_line {
                    // Longer than the cap: passed over, and said. The read
                    // stops inside it, and the next goes on from here.
                    skipped = true;
                    start = cursor;
                    break 'back;
                }
                // A line this read stands inside, none taken yet, is read whole.
                // (None when the first look found no line end within the cap:
                // that read is spent and stops, saying so — t-85293.)
                let inside = start == stop && !below.is_empty();
                if spent >= reach.budget && !inside {
                    break 'back;
                }
                let bytes = read_below(file, &mut cursor, reach.step)?;
                spent += bytes.len() as u64;
                let ends = bytes.contains(&b'\n');
                if !ends {
                    piece += bytes.len() as u64;
                }
                above.push(bytes);
                if ends || cursor == 0 {
                    break;
                }
            }
            let mut stretch =
                Vec::with_capacity(above.iter().map(Vec::len).sum::<usize>() + below.len());
            for bytes in above.iter().rev() {
                stretch.extend_from_slice(bytes);
            }
            stretch.extend_from_slice(&below);
            below = stretch;
        }
    }
    Ok(SubagentLog {
        skipped,
        turns: lines.into_iter().rev().flatten().collect(),
        model,
        next: stop,
        found: true,
        more: stop < size,
        folded: start > 0,
        start,
        usage,
        about: None,
        live_turns: Vec::new(),
    })
}

/// The read from a cursor with the window, the long-line road and the
/// detail a caller names: at most `window` bytes from `after`, or the last
/// `window` bytes before `size`; complete lines only, decoded by core's
/// reader.
///
/// `file` is read here and never opened, and `size` is what its opener
/// measured when it opened it: every byte this reads lies below `size`, so
/// a file appended to while it is read is read as it stood. The one
/// exception is `long_lines` — the page's road for a window with no line end
/// inside it, which reads that one line whole up to the cap it names; a
/// caller that names none reads nothing past its window (t-6742: a read
/// with a budget spends it here or nowhere). A caller reading twice reads
/// one file to one end both times — renamed away, rotated or replaced under
/// it, the file it opened is still the one it asked about.
fn transcript_log_window<F: std::io::Read + std::io::Seek>(
    file: &mut F,
    size: u64,
    after: Option<u64>,
    window: u64,
    long_lines: Option<u64>,
    detail: zerocode_core::transcript::Detail,
) -> std::io::Result<WindowRead> {
    let (from, folded) = match after {
        // A file that SHRANK was replaced under us; reading on from a stale
        // offset would splice two conversations together.
        Some(after) => (if after > size { 0 } else { after }, false),
        None => (size.saturating_sub(window), size > window),
    };
    let read = (size - from).min(window);
    let mut buffer = vec![0u8; usize::try_from(read).unwrap_or_default()];
    let starts_mid_line = if from > 0 {
        file.seek(std::io::SeekFrom::Start(from - 1))?;
        let mut preceding = [0u8; 1];
        file.read_exact(&mut preceding)?;
        preceding[0] != b'\n'
    } else {
        false
    };
    file.seek(std::io::SeekFrom::Start(from))?;
    file.read_exact(&mut buffer)?;
    let chunk = zerocode_core::transcript::complete_transcript_chunk(
        &buffer,
        starts_mid_line,
        read == window,
    );
    // A read with no line end inside it stands inside one long line — nearly
    // always one carrying an image: 135 of the 146 image lines in this
    // machine's last 40 transcripts were past the read, and skipping them
    // dropped the words on them too (t-6323 A8). That line is read whole,
    // once, its payloads set aside — on the page's road.
    if chunk.bytes.is_empty()
        && read == window
        && let Some(cap) = long_lines
        && let Some(long) = long_line_log(file, from, starts_mid_line, size, folded, cap, detail)?
    {
        return Ok(long);
    }
    // The payloads step aside, leaving where they stand in the file, a line
    // at a time — each turn keeps where its line begins (t-82901).
    let base = from + u64::try_from(chunk.start).unwrap_or_default();
    let (turns, model, usage) = lines_log(chunk.bytes, base, detail);
    let next = from + u64::try_from(chunk.consumed).unwrap_or_default();
    let whole = u64::try_from(chunk.bytes.len()).unwrap_or_default();
    Ok(WindowRead {
        log: SubagentLog {
            turns,
            model,
            next,
            found: true,
            skipped: chunk.skipped,
            more: next < size,
            folded,
            start: base,
            usage,
            about: None,
            live_turns: Vec::new(),
        },
        lines: base..base + whole,
        ended: chunk.start + chunk.bytes.len() > 0,
    })
}

/// How many times `worker-transcript` opens a transcript that came up
/// shorter than the size it had when it was opened: once, and once more
/// from a fresh open — a file cut in place under one read is read again as
/// it now stands, and one cut under both is said, never half answered.
const TRANSCRIPT_OPENS: usize = 2;

/// How far back `worker-transcript`'s wider read reaches: the last
/// [`zerocode_core::worker_transcript::SCAN_CHUNKS`] chunks.
const TRANSCRIPT_WIDEST: u64 =
    zerocode_core::worker_transcript::SCAN_CHUNKS.saturating_mul(SUBAGENT_LOG_CHUNK);

/// Everything one `worker-transcript` call may read, over every open it
/// makes: its two reads, a chunk and then the wider one, each with the byte
/// before it (t-6742 R2). A retry after a cut reads on what is left of it.
const TRANSCRIPT_READ_BUDGET: u64 =
    tail_read_cost(SUBAGENT_LOG_CHUNK, u64::MAX) + tail_read_cost(TRANSCRIPT_WIDEST, u64::MAX);

/// What reading the last `window` bytes of a `size`-byte file takes from it
/// ([`transcript_log_window`] with no cursor): the window, and — when the
/// window opens inside the file — the one byte before it that says whether
/// it opens mid-line.
const fn tail_read_cost(window: u64, size: u64) -> u64 {
    if size > window { window + 1 } else { size }
}

/// The widest window, up to `wanted`, whose tail read of a `size`-byte file
/// costs no more than `left`: `wanted` itself when it fits, else the one
/// that, with the byte before it, takes `left` exactly.
fn tail_window_within(wanted: u64, size: u64, left: u64) -> u64 {
    if tail_read_cost(wanted, size) <= left {
        wanted
    } else {
        left.saturating_sub(1)
    }
}

/// One `worker-transcript` call's file, metered (t-6742 R2). Every open of
/// the call reads through one of these, and they all count into the call's
/// one `spent`: a byte a read took is spent whichever open took it, and
/// whether or not the read it was part of came up short at a cut. None is
/// read past `budget` — a read that would is refused, not shortened into a
/// short read a caller would take for a cut.
struct Metered<'call, F> {
    file: F,
    spent: &'call mut u64,
    budget: u64,
}

impl<F> Metered<'_, F> {
    /// What the call may still read.
    fn left(&self) -> u64 {
        self.budget.saturating_sub(*self.spent)
    }
}

impl<F: std::io::Read> std::io::Read for Metered<'_, F> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let left = usize::try_from(self.left()).unwrap_or(usize::MAX);
        if left == 0 && !buffer.is_empty() {
            return Err(std::io::Error::other(
                "a read past the call's read budget was refused",
            ));
        }
        let taking = buffer.len().min(left);
        let got = self.file.read(&mut buffer[..taking])?;
        *self.spent += got as u64;
        Ok(got)
    }
}

impl<F: std::io::Seek> std::io::Seek for Metered<'_, F> {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.file.seek(to)
    }
}

/// A worker's conversation for `worker-transcript` (t-6742), read the way
/// the conversation view reads a pane's own ([`transcript_log_window`], the
/// reader behind [`transcript_log_at`]): the file opened ONCE, its size
/// taken from that open file, and every read of the call made on it and
/// stopped at that size — a file appended to meanwhile is answered as it
/// stood, and one renamed, rotated or replaced under the call is still the
/// one it opened. The last chunk first; when the window asked for is not
/// inside it (`TranscriptAsk::satisfied_by`), one read of the last
/// [`zerocode_core::worker_transcript::SCAN_CHUNKS`] chunks.
///
/// Those two reads are the budget ([`TRANSCRIPT_READ_BUDGET`]), whatever
/// the lines hold: the page's long line road is not taken, so a line longer
/// than the wider read is said (`Scan::skipped`), never read whole. It is
/// the CALL's budget, not an open's: a file cut in place under a read is
/// opened again and read on what the first open left of it, never a budget
/// of its own. The answer's scan says what the reads did — the bytes they
/// took over every open, and the lines they covered.
///
/// Read-only, and nothing is remembered: the file is opened for reading and
/// no cursor is kept.
pub(crate) fn transcript_turns_back(
    path: &Path,
    ask: &zerocode_core::worker_transcript::TranscriptAsk,
) -> Result<
    (
        Vec<zerocode_core::transcript::TranscriptTurn>,
        zerocode_core::worker_transcript::Scan,
    ),
    String,
> {
    transcript_turns_through(
        || {
            let file = std::fs::File::open(path)?;
            let size = file.metadata()?.len();
            Ok((file, size))
        },
        ask,
    )
}

/// [`transcript_turns_back`] with the opening handed in: `open` gives the
/// open file and the size it had when it was opened. Its tests reach the
/// reads through here, with a file that counts what is read from it and
/// one that is appended to, replaced or cut in place between the reads.
pub(crate) fn transcript_turns_through<F: std::io::Read + std::io::Seek>(
    mut open: impl FnMut() -> std::io::Result<(F, u64)>,
    ask: &zerocode_core::worker_transcript::TranscriptAsk,
) -> Result<
    (
        Vec<zerocode_core::transcript::TranscriptTurn>,
        zerocode_core::worker_transcript::Scan,
    ),
    String,
> {
    let mut spent = 0;
    for _ in 0..TRANSCRIPT_OPENS {
        let (file, size) = open().map_err(|error| error.to_string())?;
        let mut file = Metered {
            file,
            spent: &mut spent,
            budget: TRANSCRIPT_READ_BUDGET,
        };
        match transcript_turns_in(&mut file, size, ask) {
            // Shorter than it was when it was opened: cut in place under the
            // read. Read again as it now stands, from a fresh open.
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {}
            read => return read.map_err(|error| error.to_string()),
        }
    }
    Err(format!(
        "it came up shorter than its size {TRANSCRIPT_OPENS} times while it was read — it is \
         being cut in place, not appended to"
    ))
}

/// The call's reads on one open file of `size` bytes — see
/// [`transcript_turns_back`]. The first read is the chunk, whole: the least
/// an answer is read out of, so an open whose call can no longer afford it
/// says so. The wider read reaches as far back as the call has left, up to
/// [`TRANSCRIPT_WIDEST`] — all of it on a first open.
fn transcript_turns_in<F: std::io::Read + std::io::Seek>(
    file: &mut Metered<'_, F>,
    size: u64,
    ask: &zerocode_core::worker_transcript::TranscriptAsk,
) -> std::io::Result<(
    Vec<zerocode_core::transcript::TranscriptTurn>,
    zerocode_core::worker_transcript::Scan,
)> {
    let first = SUBAGENT_LOG_CHUNK.min(TRANSCRIPT_WIDEST);
    if tail_window_within(first, size, file.left()) < first {
        return Err(std::io::Error::other(
            "it was cut in place under the read, and what is left of the call's read budget \
             cannot read it again",
        ));
    }
    let mut window = first;
    loop {
        let got = transcript_log_window(
            file,
            size,
            None,
            window,
            None,
            zerocode_core::transcript::Detail::Whole,
        )?;
        let scan = zerocode_core::worker_transcript::Scan {
            file_bytes: size,
            read_bytes: *file.spent,
            covered_from: got.lines.start,
            covered_to: got.lines.end,
            cut_above: got.lines.start > 0,
            // No whole line, and yet a line end: the newest line ends inside
            // the read and began above it — longer than the read, not taken.
            // A read with no line end at all stands inside a line still being
            // written, which is not yet a fact to skip.
            skipped: got.lines.is_empty() && got.ended,
        };
        let wider = tail_window_within(TRANSCRIPT_WIDEST, size, file.left());
        // The verb answers turns; where their lines begin is the page's.
        let turns: Vec<_> = got.log.turns.into_iter().map(|one| one.turn).collect();
        if size <= window || wider <= window || ask.satisfied_by(&turns) {
            return Ok((turns, scan));
        }
        window = wider;
    }
}

/// A pane that READS a nested run's mirror as a terminal.
///
/// Whether a nested run can be mirrored at all — see [`hooks::mirror_ready`].
///
/// The window asks once and keeps the answer: a page that has nothing to show
/// while a run is going has to say WHICH silence it is, and the shim's
/// fall-through is silent by design.
#[tauri::command]
pub(crate) fn mirror_ready() -> bool {
    let _crumb = crate::crumbs::Command::enter("mirror_ready");
    hooks::mirror_ready()
}

/// The program is `tail -c +0 -F` over a file the mirror shim is appending —
/// ANSI intact, so the grid draws colour and cursor movement natively, and
/// `-F` keeps reading across the moments the file is still being born. No
/// shell underneath and nothing typed at anything: the pane IS the command,
/// which is what keeps the hidden-Enter rule untouched. The path check is the
/// same stance as `history_hash`: this channel is the webview's, and only
/// files the mirror directory owns may be read through it.
#[tauri::command(async)]
pub(crate) fn open_mirror_term(
    state: State<'_, AppState>,
    path: String,
    rows: u16,
    cols: u16,
) -> Result<TermId, String> {
    let Some((_, mirrors)) = hooks::mirror_shims() else {
        return Err("미러가 준비되지 않았습니다".to_string());
    };
    let held = std::path::PathBuf::from(&path);
    if !held.starts_with(&mirrors) || !held.is_file() {
        return Err("미러 파일이 아닙니다".to_string());
    }
    let id = state.take_term_id();
    let env = hooks::pty_env(&hooks::pane_key_of(id), None, &state.active_root(), None);
    let pty = PtyLane::spawn(
        "tail",
        &["-c".to_string(), "+0".to_string(), "-F".to_string(), path],
        Some(&state.active_root()),
        &env,
        rows,
        cols,
    )
    .map_err(|error| error.to_string())?;
    note_window_event(
        state.local_data_root(),
        &format!("term {id} spawned tail (mirror)"),
    );
    // A mirror before it is a terminal: the exit watch may see it end the
    // moment it is held (R8).
    note_mirror_term(id);
    state.hold_terminal(id, pty);
    state.cadence().wake();
    Ok(id)
}

/// The terms [`open_mirror_term`] started: a `tail -F` over a run's mirror
/// file, nothing typed into them and nothing lost when one closes. The window
/// replaces a run's mirror and takes down one whose parent left on no
/// person's hand — a backend notice, a timer — so they close through
/// [`close_mirror_term`], which ends these and nothing else; `close_term`
/// stays the person's (t-75153, R7b).
static MIRROR_TERMS: std::sync::Mutex<std::collections::BTreeSet<TermId>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

fn mirror_terms() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<TermId>> {
    MIRROR_TERMS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn note_mirror_term(term: TermId) {
    mirror_terms().insert(term);
}

pub(crate) fn forget_mirror_term(term: TermId) {
    mirror_terms().remove(&term);
}

/// Whether `term` is a mirror pane [`close_mirror_term`] may end.
pub(crate) fn mirror_close_allowed(term: TermId) -> Result<(), TerminalCloseError> {
    if mirror_terms().contains(&term) {
        Ok(())
    } else {
        Err(TerminalCloseError::NotMirror)
    }
}

/// Close one mirror pane the window opened — the same retirement as
/// [`close_term`], refused for any other term.
#[tauri::command(async)]
pub(crate) fn close_mirror_term(
    state: State<'_, AppState>,
    term: TermId,
) -> Result<(), TerminalCloseError> {
    mirror_close_allowed(term)?;
    let retired = retire_terminal(&state, term);
    if retired.is_ok() {
        forget_mirror_term(term);
    }
    retired.map(|_| ())
}

#[tauri::command(async)]
pub(crate) fn term_has_running_process(state: State<'_, AppState>, term: TermId) -> Option<bool> {
    running_process_from_foreground(
        state
            .terminals()
            .handle(term)
            .and_then(|pty| lock_pty(&pty).foreground_is_child()),
    )
}

/// Every plain terminal currently owned by this application process.
///
/// Orca calls this surface Manage Sessions. ZeroCode has no shared PTY daemon,
/// so the process-owned terminal pool is the exact management authority.
#[tauri::command]
pub(crate) async fn terminal_sessions(
    state: State<'_, AppState>,
) -> Result<Vec<ManagedTerminalSession>, String> {
    // Match the established lock order in `agent_terms`: agent facts first,
    // then the terminal pool. No process inspection runs while both are held.
    let agents = state.agent_terms().clone();
    let entries = state.terminals().entries();
    let mut sessions = entries
        .iter()
        .map(|(term, held)| {
            let pty = lock_pty(held);
            managed_terminal_session(
                *term,
                agents.get(term).copied(),
                pty.foreground_is_child(),
                pty.foreground_programs(),
            )
        })
        .collect::<Vec<_>>();
    sessions.sort_unstable_by_key(|session| session.term);
    Ok(sessions)
}

#[tauri::command(async)]
pub(crate) fn end_terminal_session(
    app: AppHandle,
    state: State<'_, AppState>,
    term: TermId,
) -> bool {
    let retired = retire_terminal(&state, term).unwrap_or(false);
    if retired {
        announce_retired_terminal(&app, term);
    }
    retired
}

#[tauri::command(async)]
pub(crate) fn end_all_terminal_sessions(app: AppHandle, state: State<'_, AppState>) -> usize {
    let terms = state.terminals().terms();
    let mut retired = 0;
    for term in terms {
        if retire_terminal(&state, term).unwrap_or(false) {
            announce_retired_terminal(&app, term);
            retired += 1;
        }
    }
    retired
}

/// Close one shell. Closing the tab is what ends the process.
#[tauri::command(async)]
pub(crate) fn close_term(
    state: State<'_, AppState>,
    term: TermId,
) -> Result<(), TerminalCloseError> {
    retire_terminal(&state, term).map(|_| ())
}

/// Hand a prompt to whatever is running in this shell, once it is listening.
///
/// This is the door an automation drives an agent through, and the reason it
/// waits rather than writing immediately: an agent TUI that has not drawn its
/// input line yet will drop what arrives, or worse, take it as an answer to
/// whatever it *is* showing. The wait, the envelope and the Enter all live in
/// [`zerocode_pty::PromptDelivery`]; this only registers one and lets the pump
/// turn it (docs/reverse/orca-ui-inventory.md 1-ae).
///
/// A prompt sent while another is on the line WAITS ITS TURN. Two envelopes
/// interleaved in one pty read as a single corrupt paste, and refusing the
/// second — what this door did before — turned every double-send in an
/// automation into an error somebody retried by hand (P0-10). Orca
/// serialises per pty for the same reason (native-chat-pty-send-queue.ts:
/// "Each sequence owns the line until its Enter fires").
///
/// Answers as soon as the prompt is accepted, not when it lands — each
/// landing arrives as its own `term:prompt` event, because waiting here would
/// hold a command open for up to eight seconds a turn.
///
/// # Errors
///
/// When no such shell exists.
#[tauri::command]
pub(crate) fn send_prompt(
    state: State<'_, AppState>,
    term: TermId,
    text: String,
    submit: bool,
    agent: Option<String>,
) -> Result<(), String> {
    let _crumb = crate::crumbs::Command::enter("send_prompt");
    // A RUNNING terminal takes a paste, whatever the registry says about
    // native draft doors. `--prefill` is claude's DRAFT flag — a launch-time
    // door — and for a while its existence refused every later send too, so
    // picking the open claude in the send menu answered a refusal (live
    // report 2026-08-14). The launch road owns the command line; a fresh
    // instruction to a running agent is exactly what pasting is for.
    //
    type_prompt_at_term(
        &state,
        term,
        text,
        submit,
        agent.as_deref(),
        PromptReadiness::Resting,
    )
    .map(|_| ())
}

/// Whether this prompt is waiting for a process to mount its first composer
/// or talking to a composer that already owns the terminal — and, when it is
/// the latter, whether this caller is allowed to empty the line first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptReadiness {
    Mounting,
    Resting,
    /// At rest, and whatever is already on the line stays there.
    ///
    /// The clear keys `Resting` may send are how a running composer is emptied
    /// before a new instruction, and for a caller that knows the line is its
    /// own that is right. A door that types at a pane on somebody else's
    /// behalf does not know that: the words in front of a Codex composer may
    /// be half a thought a person is still writing, and clear keys take them
    /// with no undo. So this variant never sends them.
    RestingBesideADraft,
    /// A program the window started moments ago, and whatever is already on
    /// the line stays there (t-18353): a restored worker's continuation. The
    /// glyph and the cursor a program just started draws are its first
    /// frame, before its start-up has handed over, and words placed there
    /// are lost or left unsent with every Enter after them ignored — so
    /// where the program's row says it has such a hand-over
    /// (`start_settle_ms`), this waits until the program has been up that
    /// long, and then for its rest; where it does not, this is
    /// [`Self::RestingBesideADraft`] exactly.
    MountingBesideADraft,
    /// At rest, for the Enter alone (t-17037): words a delivery left on the
    /// line with their Enter never taken are sent by one Enter at the
    /// composer's next ready — never typed again. Everything
    /// [`Self::RestingBesideADraft`] refuses, this refuses too, and it also
    /// yields to any hand that reached the line since the carried hand
    /// count, read before those words were placed.
    ///
    /// It waits for rest and not for a start-up's settle (t-18353), whatever
    /// the program: the words it presses Enter for were placed behind the
    /// settle their own door asked, some ten seconds before, so the program
    /// is past its hand-over and the Enter is due as soon as its composer
    /// rests.
    EnterAgain(Option<u64>),
}

impl PromptReadiness {
    /// What this delivery waits to see before it writes anything.
    fn signal(self, agent: Option<&str>) -> ReadySignal {
        match self {
            Self::Mounting => ready_signal_for(agent),
            // Rest keeps the same glyph as a mounting wait and adds the two
            // signs a running composer actually gives: a cursor shown again,
            // or the stream settling into silence.
            Self::Resting | Self::RestingBesideADraft | Self::EnterAgain(_) => Self::rest(agent),
            // A program just started is given its start-up to hand over
            // first, where its row says it has one (t-18353).
            Self::MountingBesideADraft => {
                start_settle_for(agent).map_or_else(|| Self::rest(agent), ReadySignal::Settled)
            }
        }
    }

    /// What a composer already running says when it is at rest — the row's
    /// own glyph, or a cursor shown again, or silence. Named once so the
    /// doors that wait for rest cannot come to disagree about it.
    fn rest(agent: Option<&str>) -> ReadySignal {
        ReadySignal::Rest(ready_signal_for(agent).marker())
    }

    /// The most this readiness waits for its door to open: the shared
    /// deadline plus the settle a program just started is given (t-18353).
    /// A caller that blocks on the delivery's answer budgets this, and the
    /// receipt after it, and no less — or it gives up on a delivery that is
    /// still waiting for its program to hand over.
    pub(crate) fn door_deadline(self, agent: Option<&str>) -> std::time::Duration {
        zerocode_pty::ready::TIMEOUT.saturating_add(self.signal(agent).settle())
    }

    /// The Enter alone this readiness asks for, if it does.
    const fn enter_again(self) -> Option<zerocode_pty::EnterAgain> {
        match self {
            Self::EnterAgain(hand) => Some(zerocode_pty::EnterAgain { hand }),
            Self::Mounting
            | Self::Resting
            | Self::RestingBesideADraft
            | Self::MountingBesideADraft => None,
        }
    }

    /// Whether this delivery waits out its pane's turn (t-47952) — see
    /// [`zerocode_pty::PromptDelivery::parking`].
    ///
    /// The person's own send, and an automation's to a running agent, which
    /// is that same send: nobody blocks on its answer, and a working agent
    /// cost it its words — the zo resumed after the 1.1.58 restart was still
    /// in its turn, the send's eight seconds ran out against the spinner and
    /// the words went to the clipboard. Every other door keeps its clock: the
    /// mail pointer types only once its pass has read the turn as over and
    /// reads the receipt on its next beat; a launch briefing answers its
    /// worker start; the ssh door, a dispatch preamble and an explain request
    /// block on the answer; and a restart's words have their own watch.
    pub(crate) const fn parks(self) -> bool {
        matches!(self, Self::Resting)
    }

    /// Whether the words are the person's own, to go back to them when the
    /// pane never takes them (t-52566) — see
    /// [`zerocode_pty::PromptDelivery::handing_back`].
    ///
    /// The person's own send, and an automation's to a running agent, which
    /// is that same send. Every other door types the window's own words —
    /// the mail pointer's advice, a restart's continuation and its Enter
    /// alone, a dispatch preamble, an ssh send, an explain request — and the
    /// road that sent them answers for them: none is the person's to paste.
    pub(crate) const fn hands_back(self) -> bool {
        matches!(self, Self::Resting)
    }

    /// Whether composer edit keys ride ahead of the paste.
    fn clearing(self, agent: Option<&str>) -> bool {
        match self {
            Self::Mounting | Self::Resting => composer_clear_for(agent),
            Self::RestingBesideADraft => false,
            Self::MountingBesideADraft => false,
            Self::EnterAgain(_) => false,
        }
    }

    /// What this delivery refuses to write over, decided at the write.
    ///
    /// The same readiness that refuses clear keys is the one that yields to
    /// everything else a person owns on the line: their draft, the question
    /// parked on the pane, and the hand that arrives while a paste settles.
    /// A delivery that owns its line — a launch briefing, a person's own send
    /// — yields only to a relaunch, which makes the words somebody else's.
    fn guard(self, launch: Option<u64>) -> zerocode_pty::ready::Guard {
        match self {
            Self::Mounting | Self::Resting => zerocode_pty::ready::Guard::for_its_own_line(launch),
            Self::RestingBesideADraft => {
                zerocode_pty::ready::Guard::for_somebody_elses_line(launch)
            }
            // The same line, seen while its program is still starting
            // (t-18353): the words are somebody else's there too.
            Self::MountingBesideADraft => {
                zerocode_pty::ready::Guard::for_somebody_elses_line(launch)
            }
            // Everything the draft-preserving readiness yields to, the Enter
            // alone yields to as well (t-17037).
            Self::EnterAgain(_) => zerocode_pty::ready::Guard::for_somebody_elses_line(launch),
        }
    }
}

/// The launch a pane holds, as a number the delivery can carry.
///
/// A launch token is a string the window mints per spawn; the delivery's line
/// facts are `Copy` and read every pump round, so the token travels as a
/// fingerprint. `None` for a pane the window recorded no launch for — a shell
/// somebody typed an agent into — which refuses nobody.
pub(crate) fn launch_fingerprint(token: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    token.hash(&mut hasher);
    hasher.finish()
}

/// The launch fingerprint of the pane at `term`, from the window's record.
pub(crate) fn launch_of(state: &AppState, term: TermId) -> Option<u64> {
    state
        .launch_tokens()
        .get(&term)
        .map(|token| launch_fingerprint(token))
}

pub(crate) fn prompt_delivery_for(
    text: String,
    submit: bool,
    agent: Option<&str>,
    readiness: PromptReadiness,
    launch: Option<u64>,
    started: Instant,
) -> PromptDelivery {
    let signal = readiness.signal(agent);
    let clearing = readiness.clearing(agent);
    let guard = readiness.guard(launch);
    let words = composer_words_for(agent);
    match readiness {
        PromptReadiness::Mounting => PromptDelivery::with_deadlines(
            text,
            submit,
            signal,
            started,
            ready_quiet_for(agent),
            ready_timeout_for(agent),
        )
        .clearing(clearing)
        .guarded(guard)
        .words(words)
        .handing_back(readiness.hands_back()),
        PromptReadiness::Resting
        | PromptReadiness::RestingBesideADraft
        | PromptReadiness::MountingBesideADraft
        | PromptReadiness::EnterAgain(_) => PromptDelivery::new(text, submit, signal, started)
            .clearing(clearing)
            .guarded(guard)
            .pressing(readiness.enter_again())
            .words(words)
            .parking(readiness.parks())
            .handing_back(readiness.hands_back()),
    }
}

/// The sole typed-prompt door for an existing PTY.
///
/// Live sends, orchestration dispatches, and restart continuations all enter
/// here. The caller only chooses whether the composer is mounting or already
/// at rest; readiness, clear keys, bracketed paste, and Enter remain one
/// [`PromptDelivery`] state machine turned by the pump.
pub(crate) fn type_prompt_at_term(
    state: &AppState,
    term: TermId,
    text: String,
    submit: bool,
    agent: Option<&str>,
    readiness: PromptReadiness,
) -> Result<std::sync::mpsc::Receiver<DeliveryOutcome>, String> {
    /* The signal is chosen NOW, not at activation: it names the agent this
     * prompt was addressed to. The launch road waits for the agent's FIRST
     * announcement, and `ready_signal_for` says what that is; a TUI at rest
     * never announces itself again — waiting on codex's `›` spent the whole
     * eight-second budget and delivered nothing (live report 2026-08-14:
     * "코덱스한테는 아무것도 안 감").
     *
     * Both answers come off [`PromptReadiness`] rather than being spelled
     * out here and again in `prompt_delivery_for`. They were, and two copies
     * of one decision is one queued prompt away from disagreeing with the
     * delivery it turns into. */
    let signal = readiness.signal(agent);
    let clearing = readiness.clearing(agent);
    // The launch these words are addressed to, read NOW: the delivery may
    // wait out a readiness window and a queue before it writes, and a pane
    // relaunched in that time holds a program these words were not for.
    let launch = launch_of(state, term);
    let guard = readiness.guard(launch);
    // Liveness is decided under the `deliveries` guard so it cannot race the
    // pump's exit cleanup: the pump removes a dead shell's pool entry while
    // still holding `deliveries`, so a prompt that gets this guard after a
    // death always sees the terminal already gone — a check before the guard
    // could pass and then park a delivery addressed to nobody.
    let mut deliveries = state.deliveries();
    if !state.terminals().contains_key(&term) {
        return Err(format!("터미널 {term}이(가) 없습니다"));
    }
    let (notify, waiting) = std::sync::mpsc::sync_channel(1);
    // A pane whose account move is being written queues its prompts too
    // (t-74974): the move marks it under this same lock.
    if crate::prompt_transaction::line_is_taken(
        &deliveries,
        &state.shell_runtime().moving_terms,
        term,
    ) {
        state
            .prompt_queue()
            .entry(term)
            .or_default()
            .push_back(QueuedPrompt {
                text,
                submit,
                signal,
                clearing,
                guard,
                enter_again: readiness.enter_again(),
                words: composer_words_for(agent),
                parks: readiness.parks(),
                hands_back: readiness.hands_back(),
                completion: notify,
            });
        return Ok(waiting);
    }
    state.delivery_waiters().insert(term, notify);
    deliveries.insert(
        term,
        prompt_delivery_for(text, submit, agent, readiness, launch, Instant::now()),
    );
    drop(deliveries);
    // The wait is measured in output, so the pump has to be running at display
    // rate to see it — an idle nap would spend most of the readiness window.
    state.cadence().wake();
    Ok(waiting)
}

/// Press Enter alone at `term` once its composer next says it is ready
/// (t-17037) — the one fallback for words that reached the line and whose
/// Enter the pane did not take. Nothing is typed. It goes through the one
/// typed-prompt door and its queue, so it waits behind any other delivery on
/// the pane; `hand` is the line's hand count from before those words were
/// placed.
///
/// # Errors
///
/// When no such shell exists.
pub(crate) fn press_enter_at_term(
    state: &AppState,
    term: TermId,
    agent: Option<&str>,
    hand: Option<u64>,
) -> Result<std::sync::mpsc::Receiver<DeliveryOutcome>, String> {
    type_prompt_at_term(
        state,
        term,
        String::new(),
        true,
        agent,
        PromptReadiness::EnterAgain(hand),
    )
}

/// Which terminals hold an agent, for the send menu to offer.
///
/// A READ of the one map, not a second census. The launch records and the
/// hook self-reports write it, and so does `sweep_arrived_agents` — Orca's
/// road (1-g7), the program actually HOLDING each pty, asked of the kernel
/// and matched against the registry's expected processes, which is how a
/// `claude` somebody typed into a plain shell still gets offered (live report
/// 2026-08-14: "열려있는 agent 중에 고를 수 있어야 함").
///
/// This function used to walk the kernel road itself, and that second asker
/// is precisely how the answers came apart: the send menu saw a hand-started
/// agent and the sidebar and board — which read `pane_agents`, the same map
/// without the walk — did not ("zo는 아예 감지도 못함"). One owner writes,
/// every surface reads.
#[tauri::command]
pub(crate) fn agent_terms(state: State<'_, AppState>) -> Vec<(TermId, &'static str)> {
    let _crumb = crate::crumbs::Command::enter("agent_terms");
    let living: HashSet<TermId> = state.terminals().terms().into_iter().collect();
    let mut listed: Vec<(TermId, &'static str)> = state
        .agent_terms()
        .iter()
        .filter(|(term, _)| living.contains(term))
        .map(|(term, agent)| (*term, *agent))
        .collect();
    listed.sort_unstable();
    listed
}

/// Start an agent in a fresh terminal, carrying a prompt.
///
/// Orca's `launchAgentInNewTab` reached from the notes menu: the same launch
/// an automation performs, minus the schedule. The two prompt roads are the
/// registry's fact, not this function's choice — an agent that takes its
/// prompt on the command line gets it there bare and runs it
/// (`buildAgentStartupPlan`); every other agent gets a delivery that waits
/// for its ready signal, exactly as a scheduled prompt would.
///
/// Nine wire arguments, and they stay nine: a `#[tauri::command]`'s payload
/// parameters ARE its wire shape, so folding them into a struct would rename
/// every field the window sends — a payload change to quiet a lint about a
/// payload. `AppHandle` is injected by Tauri and is not a tenth wire field.
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub(crate) fn launch_agent_tab(
    app: AppHandle,
    state: State<'_, AppState>,
    agent: String,
    prompt: String,
    rows: u16,
    cols: u16,
    // `"submit-after-ready"` overrides the injection table and hands the
    // prompt over the way a source-control launch action does. Absent means
    // the table decides, which is right for a prompt somebody typed.
    delivery: Option<String>,
    // A recipe's extra CLI arguments, already split by `launch_plan` — the
    // one door that validated them. Appended after the launch plan's own
    // flags, so a recipe can override a default but not lose it.
    extra_args: Option<Vec<String>>,
    // Which pane asked for this one. Present when the launch came from a
    // pane's own surface — a quick command run from a terminal's menu — and
    // absent when a person opened an agent from a door that belongs to no
    // pane. This is the board's subagent tree at its source; see
    // `AppState::pane_parents`.
    parent: Option<TermId>,
    // A conversation handed over to a new process (measured:
    // ai-vault-resume-command builds `claude --resume <id>`). Its callers —
    // the account handoff, the wire tab's 「화면」 — start the replacement
    // before the pane it replaces closes, so this road is deliberately not
    // judged by `conversation_wake`; a door that RE-ENTERS a conversation
    // takes `resume_session`. Claude-only for now: its session store is the
    // one whose id shape this window knows (`list_claude_sessions`).
    resume: Option<String>,
    // A restored leaf's closed-window screen, put back before the agent's
    // first byte is parsed (`replay_stored_screen`).
    restore: Option<super::settings::StoredScreen>,
    // A leaf of a window's restore that names no conversation, whether or not
    // it has a screen to put back: it takes no conversation by a saved selector
    // (t-68069, `conversation_wake::unnamed_launch_args`).
    restored_leaf: Option<bool>,
    // The model and the effort a person picked on the 「새 대화」 start screen
    // (2026-11-08, the T3 Code chat view, stage 3), spelled the measured
    // launch table's way (`tuning_words`). Absent, the CLI's defaults stand.
    model: Option<String>,
    effort: Option<String>,
) -> Result<TermId, String> {
    let spec =
        agent_spec(&agent).ok_or_else(|| format!("{agent}은(는) 이 창이 모르는 에이전트입니다"))?;
    // Everything below that used to be decided by the agent's name is the
    // row's answer now: the resume selectors and store, the trust menu, the
    // spawn road. A door that asks has no name to get wrong.
    let caps = spec.capabilities();
    let root = state.active_root();
    // Every catalog agent launched with work receives the same provider-neutral
    // delegation law. Empty interactive launches stay empty; providers with a
    // measured context hook also receive it on session start, which covers a
    // person who opens an empty tab and asks it to orchestrate later.
    let prompt = zerocode_core::delegation::with_agent_selection_contract(&prompt).into_owned();
    let mut argv: Vec<String> = spec.launch_argv().map(str::to_string).collect();
    // What lets the agent actually WORK, before anything about the prompt.
    //
    // A coding agent started from a terminal stops to ask before it edits or
    // runs anything, which is right at a prompt and useless in a pane nobody
    // is watching — the question sits behind another tab and the work never
    // happens. Every agent has its own spelling for "I have already decided",
    // and `zerocode-core::launch` is the table plus the one judgement about
    // what a launch adds up to. Orca hands these by default too
    // (`DEFAULT_TUI_AGENT_ARGS = YOLO_TUI_AGENT_ARGS`), and the window says so
    // on the agent's row rather than leaving it in a table nobody reads.
    let launch_override = stored_launch_override(state.settings(), spec.id)?;
    let plan = zerocode_core::launch_plan(spec.id, launch_override.as_ref());
    // Taken before the spawn for the same reason as the pane key below, and
    // before the args: this pane is written down with the judgment of them.
    let term = state.take_term_id();
    let scrubbed = caps.resume.launch_args_without_selectors(&plan.args);
    // What a saved selector did on this launch (t-68069), and the book's line
    // of this pane from before its process exists.
    let (saved_selector, opening) = if resume.is_some() {
        // One authoritative selector (#12982): a `--continue` or stale
        // `--resume` saved into the launch args must not compete with the
        // session this door was asked to reopen. The selectors are the
        // agent's own row; an agent with none gets its args back untouched.
        argv.extend(scrubbed);
        (
            None,
            crate::conversation_wake::PANE_LAUNCHES.opening(term, Some(spec.id), &root),
        )
    } else {
        // A launch naming no conversation may still carry a saved selector,
        // and with it the agent takes its folder's newest conversation: beside
        // a live neighbour that may be the neighbour's, so a new one starts and
        // the pane says why. Alone in the folder it is the person's setting,
        // and the pane's head says what it took. A restored leaf takes none.
        let (neighbour, opening) = crate::conversation_wake::neighbour_in_folder(
            &crate::conversation_wake::PANE_LAUNCHES,
            state.inner(),
            term,
            spec.id,
            &root,
        );
        let unnamed = crate::conversation_wake::unnamed_launch_args(
            scrubbed,
            &plan.args,
            restored_leaf.unwrap_or(false),
            neighbour,
        );
        argv.extend(unnamed.args);
        (unnamed.stood_aside.then_some(unnamed.beside), opening)
    };
    if let Some(session) = resume.as_deref() {
        // The store-resume road is the row's: only an agent whose session
        // store this window scans has one, and the id has to wear that
        // store's shape before it may reach argv — a crafted "id" can never
        // smuggle an extra argument shape into the launch.
        let Some(store) = caps.resume.store else {
            return Err(format!(
                "{}은(는) 아직 지난 세션 이어가기를 지원하지 않습니다",
                spec.name
            ));
        };
        if !store.id.accepts(session) {
            return Err("이어갈 세션의 이름이 올바르지 않습니다".to_string());
        }
        argv.push(store.flag.to_string());
        argv.push(session.to_string());
    }
    argv.extend(extra_args.unwrap_or_default());
    argv.extend(zerocode_core::orchestration::tuning_words(
        spec.id,
        model.as_deref().filter(|id| !id.is_empty()),
        effort.as_deref().filter(|level| !level.is_empty()),
    )?);
    // And WHICH ACCOUNT it runs as. Appended after the plan's own env so an
    // agent-level override cannot silently point the CLI at another login —
    // the account is the more specific answer to the same question.
    let mut env = plan.env.clone();
    env.extend(account_env_for(state.config_root(), spec.id)?);
    // And where its own home is, when this agent needs telling. Codex on the
    // mirror lane reads its hook from a home this window made; without this the
    // hook is written where nothing looks for it.
    let (agent_env, _auth_launch_lock) =
        hooks::agent_launch_env_with_lock(state.config_root(), state.local_data_root(), spec.id);
    env.extend(agent_env);
    // And how it REPORTS BACK. The pane key names which tab an event belongs
    // to; the launch token says which occupant of that tab sent it, so a
    // straggler from the agent that was here before a relaunch cannot repaint
    // the one that is here now. Taken before the spawn for the same reason the
    // terminal id is: a child cannot be handed a key minted after it exists.
    let launch_token = new_launch_token(term);
    env.extend(hooks::pty_env(
        &hooks::pane_key_of(term),
        Some(&launch_token),
        &root,
        pty_path_in(&env),
    ));
    hooks::mark_selection_seeded(&mut env, &prompt);
    // How the prompt rides along is the injection mode's fact, read off the
    // resolver Orca launches with (`buildAgentStartupPlan`,
    // tui-agent-startup.ts:100-113): argv mode puts it on the command line
    // BARE — behind a separator when the agent wants one (`grok -- …`),
    // positional otherwise (`claude "…"`), and the agent runs it at once.
    // Never behind the draft flag: `--prefill` seeds claude's composer
    // WITHOUT submitting (tui-agent-config.ts:59-60, `draftPromptFlag`), and
    // carrying the launch prompt on it left claude sitting with the
    // instruction unsent — the map's P0-1. The three flag modes spell fixed
    // flags (`--prompt`, `--prompt-interactive`, `-i`); everyone else is
    // typed at after their ready signal, exactly as a scheduled prompt is.
    // Hermes deliberately takes that typed road too: Orca plans a bespoke
    // query invocation for it, and a paste an agent reads is better than a
    // subcommand this window would be guessing at.
    let mut typed_after_start: Option<String> = None;
    // A LAUNCH action overrides the injection table and takes the typed road.
    //
    // Measured: every source-control launch action starts its agent with an
    // EMPTY prompt and has the text pasted and submitted after the ready
    // signal (`promptDelivery: "submit-after-ready"` —
    // fix-checks-agent-launch-DGiOvpEA.js:653, SourceControl-e46DLHZz.js:5827,
    // ChecksPanel-CF1trgAI.js:5410; the dialog says so in its own words at
    // SourceControlAgentActionDialog-Dvhq-Oe8.js:1152). The injection table is
    // right for a prompt somebody typed into the launcher; it is wrong for
    // these, and for a reason that is not only fidelity: a fix-checks prompt
    // carries CI log tails, and a few kilobytes of somebody's build output on
    // a command line is an argv-length limit waiting to be hit and a copy of
    // their logs in every `ps` on the machine.
    let forced = delivery.as_deref() == Some("submit-after-ready");
    if forced && !prompt.trim().is_empty() {
        typed_after_start = Some(prompt.clone());
    } else {
        // The row's road, spelled once in core: `prompt_injection` puts the
        // words on the agent's submit road and answers nothing for an empty
        // prompt — an agent started to be worked with by hand. This door
        // used to keep its own copy of that table, which is how a second
        // launch site and this one could come to disagree.
        match prompt_injection(spec, &prompt) {
            Some(Injected::Argv(words)) => argv.extend(words),
            Some(Injected::AfterStart(text)) => typed_after_start = Some(text),
            None => {}
        }
    }
    // And whether this one may start OTHERS.
    //
    // The teammate flag goes on the command line and the team's coordinates go
    // in the environment, in that order and only for an agent that has such a
    // flag. Last of the three env contributors on purpose: `PATH` here is the
    // one the shim must be found on, and a contributor after it could put a
    // real `tmux` back in front. Off by default — Orca ships it off too
    // (`claudeAgentTeamsMode: "off"`), because a coordinator that starts four
    // more processes is not a thing to turn on behind somebody's back.
    let teams_mode = load_settings_for_boot(state.settings())
        .document
        .agent_teams_mode;
    let mode_args = zerocode_core::agent_teams::teammate_mode_args(&argv, teams_mode);
    if !mode_args.is_empty() {
        // After the program, before everything else — where a flag is read.
        argv.splice(1..1, mode_args);
    }
    // Asked of the PROGRAM, not of the flag we may have just added: somebody
    // who typed `--teammate-mode auto` into the args field themselves wants a
    // team too, and `teammate_mode_args` answers empty for them precisely
    // because they already said it.
    let team_env = agent_teams::open_team(
        state.local_data_root(),
        term,
        teams_mode,
        &pty_path_of(&env),
        argv.first().map(String::as_str).unwrap_or_default(),
    );
    env.extend(team_env.iter().cloned());
    // And whether a phone can reach it: a pane a person opens starts with
    // Claude Code's Remote Control unless they turned that off. A
    // conversation this door re-enters reconnects the remote session it
    // recorded, so a resume gets nothing, and `launch_words` leaves alone a
    // line that already chose. Read from memory, never the settings lock.
    if resume.is_none() {
        let remote_control = remembered_settings(state.settings())
            .document
            .claude_remote_control;
        let words = zerocode_core::remote_control::launch_words(
            remote_control,
            spec.id,
            argv.get(1..).unwrap_or_default(),
            &root,
        );
        argv.splice(1..1, words);
    }
    // The workspace was opened here on purpose; repeat that answer in the
    // agent's own trust file BEFORE the spawn, or its first-run "trust this
    // folder?" menu reads the pasted prompt as its keystrokes (P0-8). Orca
    // pre-marks in launch prep the same way, and best-effort the same way —
    // a person can still answer the menu by hand.
    if let Some(preset) = caps.trust_menu()
        && let Err(error) = agent_trust_presets::mark_workspace_trusted(preset, &root, &env)
    {
        eprintln!(
            "zerocode-shell: the {} trust preset was not written: {error}",
            spec.id
        );
    }
    let (program, args) = argv
        .split_first()
        .map(|(program, args)| (program.clone(), args.to_vec()))
        .ok_or("실행할 명령이 없습니다")?;
    // Zo's ordinary terminal launch is also its cold-restore fallback: an old
    // pane-layout record remembers only `running: zo`, so this is the door it
    // calls after a restart. A bare `PtyLane::spawn` recreates the old command
    // line but not the address file, --events-bind readiness fence, channel
    // registry or subscriber. The row says which agent has such a pane; every
    // other agent stays on the unchanged generic PTY road.
    //
    // A named conversation is this pane's from before its process exists, as a
    // wake's claim is (t-68069): its first report is then no surprise
    // (`conversation_wake::word_on_report`), and a door asking meanwhile finds
    // it held. Only Claude's store reaches here, and its key is the session id.
    if let Some(session_id) = resume.as_deref() {
        state.pane_sessions().insert(
            term,
            zerocode_core::ProviderSession {
                key: zerocode_core::SessionKey::SessionId,
                id: session_id.to_string(),
                transcript_path: None,
            },
        );
    }
    let spawned = if caps.spawn == SpawnRoad::SocketPane {
        let addr_file = std::env::temp_dir().join(format!(
            "zerocode-events-term-{term}-{}.addr",
            LaneId::random()
        ));
        state
            .supervisor()
            .ok_or_else(|| "`zo`가 PATH에 없습니다".to_string())
            .and_then(|supervisor| {
                crate::cmd::project::open_zo_pane_process(
                    supervisor, &root, None, &addr_file, &env, &args, rows, cols,
                )
            })
            .map(|opened| {
                let crate::cmd::project::OpenedZoPane {
                    pty,
                    addr,
                    session_id,
                    token,
                    observation,
                } = opened;
                (pty, Some((addr, token, session_id, observation)))
            })
    } else {
        PtyLane::spawn(&program, &args, Some(&root), &env, rows, cols)
            .map(|pty| (pty.into(), None))
            .map_err(|error| error.to_string())
    };
    let (mut pty, zo_channel) = spawned.map_err(|error| {
        agent_teams::forget_term(term);
        state.pane_sessions().remove(&term);
        note_window_event(
            state.local_data_root(),
            &format!("term {term} refused {program}: {error}"),
        );
        error
    })?;
    opening.opened();
    if let Some(screen) = &restore {
        super::settings::replay_stored_screen(state.config_root(), screen, pty.terminal_mut());
    }
    // The husk forensics read a pane's life off two lines, and this road wrote
    // NEITHER. It is the road the launcher takes — the ordinary way an agent
    // pane is born — so a blank pane opened from the launcher could not be
    // told apart from a pane whose shell was never started at all: the rule at
    // the reaper ("whichever of these lines is missing") had no line to miss
    // here. 2026-08-19: terms 4 and 6 stood empty with no spawn and no death
    // in the record, and the record could not say which.
    note_window_event(
        state.local_data_root(),
        &format!("term {term} spawned {program}"),
    );
    // The one process of this pane a way out may end (t-76504).
    crate::pane_leftovers::launched(term, zerocode_lane::PtyTransport::pid(&pty), spec.id);
    state.hold_terminal(term, pty);
    // The leader's own team environment, so a teammate it opens can be handed
    // the same coordinates. Held only for a launch that really opened a team.
    if !team_env.is_empty() {
        state.team_envs().insert(term, env.clone());
    }
    state.agent_terms().insert(term, spec.id);
    note_pane_account(&state, term, &env);
    state.launch_tokens().insert(term, launch_token);
    if let Some(beside) = saved_selector {
        let why = beside.map_or_else(
            || "a restored leaf names no conversation".to_string(),
            |holder| format!("beside term {holder}"),
        );
        note_window_event(
            state.local_data_root(),
            &format!(
                "term {term} started {} fresh: a saved selector stood aside, {why}",
                spec.id
            ),
        );
        if beside.is_some() {
            crate::pane_runtime::say_pane_conversation(&app, term, "fresh", None, beside);
        }
    }
    if let Some((addr, token, session_id, observation)) = zo_channel {
        // `session.info` is the durable identity the old bare launch never
        // learned. Record it before subscribing: the first history frame may
        // arrive immediately, and the pane-layout save path can now carry this
        // exact id into its next restart.
        {
            // One guard: reading the held session and writing the new one
            // through two calls would lock the same mutex twice.
            let mut held = state.pane_sessions();
            // A launch knows the id and not yet the file. A pane being
            // relaunched into may already have reported one; keep it rather
            // than blanking the conversation view.
            let carried = zerocode_core::ProviderSession {
                key: zerocode_core::SessionKey::SessionId,
                id: session_id.clone(),
                transcript_path: None,
            }
            .carrying_forward(held.get(&term));
            held.insert(term, carried);
        }
        crate::cmd::project::attach_zo_pane_channel(
            &app,
            state.inner(),
            ZoChannelOwner::Term(term),
            addr,
            token,
            session_id,
            Some(observation),
        );
    }
    // Who asked for it, written at the one moment the fact exists. A pane
    // naming itself is refused rather than stored: an id already taken from
    // `take_term_id` cannot be this launch's own, so a self-parent could only
    // arrive from a webview that made one up — and a row that is its own
    // parent is a knot the tree rules would then have to untie every paint.
    if let Some(above) = parent.filter(|above| *above != term) {
        state.pane_parents().insert(term, above);
    }
    if let Some(text) = typed_after_start {
        let launch = launch_of(&state, term);
        state.deliveries().insert(
            term,
            PromptDelivery::with_deadlines(
                text,
                true,
                ready_signal_for(Some(spec.id)),
                Instant::now(),
                ready_quiet_for(Some(spec.id)),
                ready_timeout_for(Some(spec.id)),
            )
            .clearing(false)
            .guarded(zerocode_pty::ready::Guard::for_its_own_line(launch))
            .words(composer_words_for(Some(spec.id)))
            // The person's own launch — words they typed into the launcher,
            // or the action they chose put there — goes back to them like
            // their own send when the agent never takes it (t-52566).
            .handing_back(true),
        );
    }
    state.cadence().wake();
    Ok(term)
}

/// Programmatic text — quick commands, setup/default tabs, login helpers.
/// These roads must not make a worker look person-owned.
#[tauri::command(async)]
pub(crate) fn term_text(
    app: AppHandle,
    state: State<'_, AppState>,
    hand: Hand<'_>,
    term: TermId,
    text: String,
    human: Option<bool>,
) -> Result<(), String> {
    if human == Some(true) {
        let theirs = with_terminal(&state, term, |pty| {
            pty.terminal_mut().grid_mut().view_to_bottom();
            crate::prompt_transaction::human_write(term, text.as_bytes(), || {
                pty.write_input(text.as_bytes())
            })
        })?;
        // Committed text the person's hand made renews what a room may wake
        // this pane for; an agent's press does not (review t-105562, 2).
        crate::prompt_transaction::renew_the_room(hand, term, text.as_bytes());
        if theirs {
            let seat = orchestration::pane_taken_over(term, "ime", now_epoch_ms());
            tell_window_taken(&app, term, seat.as_deref());
            note_takeover(state.local_data_root(), term, seat, "ime");
        }
    } else {
        write_terminal_text(&state, term, &text)?;
    }
    Ok(())
}

#[tauri::command(async)]
pub(crate) fn term_key(
    app: AppHandle,
    state: State<'_, AppState>,
    hand: Hand<'_>,
    term: TermId,
    press: KeyPress,
    road: Option<ChipRoad>,
) -> Result<(), String> {
    let Some(bytes) = encode_key(&press) else {
        return Ok(());
    };
    let theirs = with_terminal(&state, term, |pty| {
        // A keystroke is aimed at the program, and the program is at the
        // bottom — reading history ends the moment typing starts.
        pty.terminal_mut().grid_mut().view_to_bottom();
        let write = || pty.write_input(&bytes);
        match road {
            Some(_) => crate::prompt_transaction::chip_write(term, write),
            None => crate::prompt_transaction::human_write(term, &bytes, write),
        }
    })?;
    // The person's own words or Enter renew what a room may wake this pane
    // for; an agent's press and a chip's key do not (review t-105562, 2).
    if road.is_none() {
        crate::prompt_transaction::renew_the_room(hand, term, &bytes);
    }
    // A DELIVERED key from this road is a person's hand — paste delivery and
    // every programmatic write take other roads — and a hand that puts the
    // person's own words in a worker's pane takes the pane over. After the
    // write and only on success, for the same reason as the wait below: a
    // key this window failed to deliver took nothing over. A lone Enter on a
    // line holding none of their words only sent what the window placed
    // there, and takes nothing (t-17644); nor does a key that adds no words,
    // or a composer chip's own key (t-57712).
    if theirs {
        let hand = key_kind(&press);
        let seat = orchestration::pane_taken_over(term, &hand, now_epoch_ms());
        tell_window_taken(&app, term, seat.as_deref());
        note_takeover(state.local_data_root(), term, seat, &hand);
    }
    if let Some(road) = road {
        note_chip(state.local_data_root(), term, road);
    }
    // The same hand is the notify seat's label (t-6043): a key into a pane
    // that rang inside the last minute says the ring was worth it, and any
    // key says the person is at the window — which is also when the rings
    // the seat held are told, once.
    notify_call::note_hand(&app, term);
    // A person may have just answered a blocked question, which sends no hook
    // at all. Asked AFTER the write and only when it SUCCEEDED: a key this
    // window failed to deliver answered nothing, and clearing a wait on it
    // would paint a ready pane over an agent still blocked.
    //
    // The ENCODED bytes are the subject, not `press.key` — Orca watches what
    // xterm actually sent (`observeSentTerminalInput`), and Enter arrives in
    // five spellings depending on which keyboard protocol is in force. The
    // cheap membership test stands here rather than inside the door because
    // ordinary typing is the hot path and every other key must cost one
    // comparison, not a lock (Orca says the same, one layer out).
    if let Ok(data) = std::str::from_utf8(&bytes)
        && zerocode_core::ask::is_potential_submit_input(data)
    {
        clear_answered_wait(&app, term, &AnswerRoad::Keystroke(data));
    }
    // And the other gesture a person makes at a blocked pane: a stop. Same
    // place and the same warrant — a key this window failed to deliver
    // interrupted nothing. The two are siblings rather than one door because
    // an answer is decided here and a stop may have to SETTLE first.
    observe_stop_gesture(&app, term, &bytes);
    Ok(())
}

/// Which composer chip wrote to a pane, when one did (t-57712): its command
/// is the person's click, not their words.
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ChipRoad {
    Model,
    Permission,
    /// The CLI's own way back to an earlier message, opened from the
    /// person's words in the conversation (draft C10, t-82196).
    Rewind,
}

/// The person's own sentence for a takeover (t-69526): their words went into
/// a worker's pane, said once by the window's toast where they are looking —
/// the run's letter is the ledger's, and nobody else would tell them. Nothing
/// when this report marked no seat.
fn tell_window_taken(app: &AppHandle, term: TermId, seat: Option<&str>) {
    if seat.is_none() {
        return;
    }
    if let Some(worker) = orchestration::worker_at_term(term) {
        let _ = app.emit(
            orchestration::TAKEN_OVER_EVENT,
            serde_json::json!({ "term": term, "worker": worker }),
        );
    }
}

/// One window-log line per takeover (t-57712): the terminal, the seat the
/// ledger marked and the kind of hand — `key <Name>`, `words`, `paste`,
/// `ime` — never what it typed. Nothing when this report marked no seat: the
/// pane was already the person's, or no worker sits there.
fn note_takeover(local_data_root: &Path, term: TermId, seat: Option<String>, kind: &str) {
    if let Some(seat) = seat {
        note_window_event(
            local_data_root,
            &format!("term {term} taken over at seat {seat} by {kind}"),
        );
    }
}

/// A composer chip's fact in the window log (t-57712), which takes no pane
/// over.
fn note_chip(local_data_root: &Path, term: TermId, road: ChipRoad) {
    let fact = match road {
        ChipRoad::Model => "the person changed the model",
        ChipRoad::Permission => "the person changed the permission mode",
        ChipRoad::Rewind => "the person opened the way back to an earlier message",
    };
    note_window_event(
        local_data_root,
        &format!("term {term}: {fact} (composer chip, not a takeover)"),
    );
}

/// A key's kind for the window log: `words` for a printable key — a single
/// character, as `encode_key` reads it — and `key <Name>` for a named one,
/// never the character itself (t-57712).
fn key_kind(press: &KeyPress) -> String {
    if press.key.chars().count() == 1 {
        "words".to_owned()
    } else {
        format!("key {}", press.key)
    }
}

/// Move a terminal's view through its own history — positive lines go back
/// toward older output, negative toward live.
///
/// The decisions live here and in the grid, never in the window. On the
/// primary screen `scroll_view` rules: clamped to what the scrollback holds,
/// anchored to content while the program keeps printing. On the ALTERNATE
/// screen there is no history — the program owns its whole surface — so the
/// wheel scrolls by meaning instead: arrow keys, which is xterm's own
/// fallback and what makes a wheel work in a pager or an agent TUI that
/// never asked for the mouse. Capped per event so a flick of inertial
/// scrolling does not type a hundred arrows into a prompt.
/// `with_terminal` wakes the pump so the scrolled frame goes out now rather
/// than at the next natural output.
///
/// "Never asked for the mouse" is the whole of that fallback's warrant, so it
/// is now a condition rather than a sentence. A program that IS tracking has
/// already said how it wants the wheel; this road is the one the window takes
/// when it deliberately withheld the notch (shift — see the wheel handler in
/// `ui/shell.js`), and answering that with arrows would type into the TUI
/// something nobody pressed. Measured on `claude`: a wheel notch scrolls its
/// transcript, an ArrowUp walks the composer's prompt history instead.
#[tauri::command(async)]
pub(crate) fn term_scroll(
    state: State<'_, AppState>,
    term: TermId,
    lines: i32,
) -> Result<(), String> {
    with_terminal(&state, term, |pty| {
        if pty.terminal().grid().alt_screen() {
            if pty.terminal().grid().mouse_tracking() != MouseTracking::Off {
                return Ok(());
            }
            let press = KeyPress {
                key: if lines > 0 { "ArrowUp" } else { "ArrowDown" }.to_string(),
                ctrl: false,
                alt: false,
                shift: false,
            };
            let Some(bytes) = encode_key(&press) else {
                return Ok(());
            };
            for _ in 0..lines.unsigned_abs().min(40) {
                pty.write_input(&bytes)?;
            }
            return Ok(());
        }
        pty.terminal_mut()
            .grid_mut()
            .scroll_view(isize::try_from(lines).unwrap_or(0));
        Ok(())
    })
}

/// Open or close one OSC 7788 fold region in a terminal's history.
///
/// The window hides a collapsed body on the live screen itself, but a
/// scrolled view is an absolute row-for-slot frame it cannot refill — so the
/// grid is told the reader's answer and composes scrollback without the body.
#[tauri::command(async)]
pub(crate) fn term_fold(
    state: State<'_, AppState>,
    term: TermId,
    id: u32,
    collapsed: bool,
) -> Result<bool, String> {
    with_terminal(&state, term, |pty| {
        Ok(pty
            .terminal_mut()
            .grid_mut()
            .set_fold_collapsed(id, collapsed))
    })
}

/// Every place a string occurs in a shell's history and on its screen.
///
/// Searching in Rust rather than in the window is not an optimisation, it is
/// the only place the question can be asked: the window holds the rows it is
/// currently *painting* and nothing else, so a search done there could only
/// ever see the screen — and the line somebody is looking for in a terminal is
/// almost never the one in front of them. This is the same reason the
/// scrollbar needed two new delta fields; the history lives here.
///
/// Literal, with case folding as the one option. A regular expression would
/// mean taking a new dependency for a feature that reads perfectly well
/// without one.
#[tauri::command(async)]
pub(crate) fn term_search(
    state: State<'_, AppState>,
    term: TermId,
    query: String,
    case_sensitive: bool,
) -> Result<Vec<TermHit>, String> {
    with_terminal(&state, term, |pty| {
        Ok(pty
            .terminal()
            .grid()
            .search(&query, case_sensitive, TERM_SEARCH_MAX))
    })
}

/// Put a searched-for line on screen, and answer where the view landed.
///
/// The window needs the answer, not just the move: it draws the scrollbar from
/// `view_offset`, and the frame carrying the new one arrives asynchronously —
/// so a caller that jumped and then had to wait for a frame to know where it
/// was would paint one stale thumb per hit.
#[tauri::command(async)]
pub(crate) fn term_view_to_line(
    state: State<'_, AppState>,
    term: TermId,
    line: usize,
) -> Result<usize, String> {
    with_terminal(&state, term, |pty| {
        Ok(pty.terminal_mut().grid_mut().view_to_line(line))
    })
}

/// The text of a selection, for the window to copy.
///
/// The window paints the rows it can see and nothing else. A selection is a
/// pair of points in the coordinate space `TermHit` speaks — absolute over
/// history and screen — and the one it dragged past the top of the pane
/// names lines the window never held; the grid holds them all, so the grid
/// answers (`TerminalGrid::text_between`), and every rule about what a copied
/// line is — a wide glyph whole, padding dropped, a collapsed fold's body
/// skipped, a newline per row — lives beside the cells rather than being
/// spelled a second time in JavaScript over rows it does not have.
#[tauri::command(async)]
pub(crate) fn term_lines(
    state: State<'_, AppState>,
    term: TermId,
    from: TermPoint,
    to: TermPoint,
) -> Result<String, String> {
    with_terminal(&state, term, |pty| {
        Ok(pty
            .terminal()
            .grid()
            .text_between((from.line, from.col), (to.line, to.col)))
    })
}

/// The lane twin of [`term_lines`].
#[tauri::command(async)]
pub(crate) fn lane_lines(
    state: State<'_, AppState>,
    id: LaneId,
    from: TermPoint,
    to: TermPoint,
) -> Result<String, String> {
    state
        .registry()
        .text_between(id, (from.line, from.col), (to.line, to.col))
        .ok_or_else(|| "레인이 떠 있지 않습니다".to_string())
}

/// Tell the program whether this terminal has the keyboard (`CSI ?1004`).
///
/// The mode was parsed and stored from the beginning and the bytes were never
/// sent — a field read by nothing, which is worse than no support at all: the
/// program's request is accepted and then never answered. An agent TUI asks
/// for this in its opening burst and uses it to stop drawing a caret it does
/// not own.
///
/// Whether to speak is the GRID's answer, not the window's. A window that
/// decided would need to be told the mode and kept in step with a program that
/// changes it while it runs — the same reasoning that keeps mouse reporting's
/// decision next to the modes.
#[tauri::command(async)]
pub(crate) fn term_focus(
    state: State<'_, AppState>,
    term: TermId,
    focused: bool,
) -> Result<(), String> {
    with_terminal(&state, term, |pty| {
        if !pty.terminal().grid().focus_reporting() {
            return Ok(());
        }
        pty.write_input(encode_focus(focused))
    })
}

/// What the pointer did, offered to the program running in this shell.
///
/// Whether it hears about it is ITS decision, recorded in the modes it set —
/// so the answer is worked out here, next to the grid holding those modes,
/// rather than in a window that would have to be told and kept in step.
#[tauri::command(async)]
pub(crate) fn term_mouse(
    state: State<'_, AppState>,
    term: TermId,
    event: MouseEvent,
) -> Result<(), String> {
    with_terminal(&state, term, |pty| {
        let bytes = {
            let grid = pty.terminal().grid();
            encode_mouse(&event, grid.mouse_tracking(), grid.mouse_sgr())
        };
        match bytes {
            Some(bytes) => pty.write_input(&bytes),
            None => Ok(()),
        }
    })
}

#[tauri::command(async)]
pub(crate) fn term_paste(
    app: AppHandle,
    state: State<'_, AppState>,
    hand: Hand<'_>,
    term: TermId,
    text: String,
    road: Option<ChipRoad>,
) -> Result<(), String> {
    let theirs = with_terminal(&state, term, |pty| {
        pty.terminal_mut().grid_mut().view_to_bottom();
        let bracketed = pty.terminal().grid().bracketed_paste();
        let bytes = encode_paste(&text, bracketed);
        let write = || pty.write_input(&bytes);
        match road {
            Some(_) => crate::prompt_transaction::chip_write(term, write),
            None => crate::prompt_transaction::human_write(term, &bytes, write),
        }
    })?;
    // A paste the person's hand made renews what a room may wake this pane
    // for; one an agent pressed from a window button does not (review
    // t-105562, 2).
    if road.is_none() {
        crate::prompt_transaction::renew_the_room(hand, term, text.as_bytes());
    }
    // A person's paste is their words as much as a typed key is, and takes a
    // worker's pane over the same way (t-57712).
    if theirs {
        let seat = orchestration::pane_taken_over(term, "paste", now_epoch_ms());
        tell_window_taken(&app, term, seat.as_deref());
        note_takeover(state.local_data_root(), term, seat, "paste");
    }
    if let Some(road) = road {
        note_chip(state.local_data_root(), term, road);
    }
    // A paste is a person's hand as much as a key is (t-6043).
    notify_call::note_hand(&app, term);
    Ok(())
}

/// Open the CLI's own way back to an earlier message on a pane's screen —
/// 「여기서 고쳐 보내기」 under the person's words (draft C10, t-82196).
///
/// The line is the catalog's (`rewind_command`) for the agent this window
/// knows runs in the pane, never one the page names. It is typed the way the
/// hand-over types `/exit` — its text, then its Enter (`ask::line_keys`) —
/// and its first key goes through the answer door
/// ([`answer_door::type_rewind`]): only into a pane the ledger does not drive
/// (`cmd::wire::ledger_pane_refusal` — a worker's seat, a coordinator's, or
/// any pane while the ledger cannot be read), whose agent ended its turn
/// and asks nothing (the hook's word, read now, not when the button stood),
/// and whose screen — read in the same hold as the write — shows its input
/// line empty and no menu. A refusal types nothing and returns the word the
/// page says it with.
///
/// A chip's write, never the person's words (t-57712): the window log says
/// what was opened, and a delivery yields to the line it reached.
#[tauri::command(async)]
pub(crate) fn pane_rewind(
    app: AppHandle,
    state: State<'_, AppState>,
    term: TermId,
) -> Result<(), String> {
    let agent = state
        .agent_terms()
        .get(&term)
        .copied()
        .ok_or("no agent this window knows runs in that pane")?;
    let command = zerocode_core::agent::agent_voice(agent)
        .rewind_command
        .ok_or_else(|| format!("{agent} has no way back this window knows"))?;
    // Each fact read under its own lock, one at a time. A seat is the
    // ledger's, read as the hand-over reads it (t-84850): its live workers'
    // and its runs' coordinators' seats as they stand now — and a ledger that
    // cannot be read refuses.
    let seat = crate::answer_door::rewind_seat_word(crate::cmd::wire::ledger_pane_refusal(term));
    let held = state
        .terminals()
        .handle(term)
        .ok_or("터미널이 떠 있지 않습니다")?;
    // The hook's word says the turn is over; the pane's output has to say so too (t-86909 r4
    // P3-3): a message the CLI held in its own queue begins its turn with no hook, and the way back
    // typed over that turn would open on a turn that runs. The same question the hand-over asks
    // before its exit command, one function for both (`answer_door::wait_for_rest`) — asked only
    // where the hook's word already says done, so a pane that works is not waited for.
    let said_done = state
        .pane_states()
        .get(&term)
        .is_some_and(|said| said.state == zerocode_core::hook::HookState::Done);
    let between_turns = said_done && crate::answer_door::wait_for_rest(&held);
    let pane = crate::answer_door::RewindPane {
        seat,
        between_turns,
        agent,
    };
    let (groups, step) = zerocode_core::ask::line_keys(command);
    let Some((first, rest)) = groups.split_first() else {
        return Err(format!("{agent}'s way back has nothing to type"));
    };
    with_terminal(&state, term, |pty| {
        pty.terminal_mut().grid_mut().view_to_bottom();
        Ok(())
    })?;
    // The word goes in as a bracketed paste, as the hand-over's exit command does (r4 P3-2): measured on 2.1.316,
    // `/rewind` typed as keys at vim NORMAL left `nd` on the line and the Enter sent it to the model, while the
    // paste opened the picker in that mode and in the default one.
    crate::answer_door::type_rewind(&held, &pane, &pasted_group_bytes(first))?;
    state.cadence().wake();
    crate::human_input::keyed(term);
    std::thread::sleep(step);
    walk_key_groups(&state, term, rest, step)?;
    note_chip(state.local_data_root(), term, ChipRoad::Rewind);
    notify_call::note_hand(&app, term);
    Ok(())
}

use zerocode_core::agent::turn_refusal as refused;

/// The pane a queue row's button is aimed at, as it stands now (t-86909): the
/// agent running there and whether its turn runs by the hook's word — read
/// when the button is pressed, not when it was drawn. A pane the ledger drives
/// (a worker's seat, a coordinator's, or any pane while the ledger cannot be
/// read) is refused before anything else is asked.
fn turn_pane(state: &State<'_, AppState>, term: TermId) -> Result<(&'static str, bool), String> {
    if let Some(word) = answer_door::turn_seat_word(crate::cmd::wire::ledger_pane_refusal(term)) {
        return Err(word.to_string());
    }
    let agent = state
        .agent_terms()
        .get(&term)
        .copied()
        .ok_or_else(|| refused::UNSUPPORTED.to_string())?;
    let working = state
        .pane_states()
        .get(&term)
        .is_some_and(|held| held.state == zerocode_core::hook::HookState::Working);
    Ok((agent, working))
}

/// One window-log line per queue door (t-86909): which door, which pane, and
/// the word it refused with — never the words it carried. A refusal that came
/// from reading the screen ([`refused::SCREEN`], [`refused::LINE`]) adds the look
/// the reading took (t-86909 r3, [`crate::composer_empty::look`]): the verdicts
/// it reached and no cell's character, so the next refusal from a real pane says
/// which part of the reading failed (the cursor, bracketed paste, the rules, the
/// caret) instead of leaving a guess.
fn note_turn_door(state: &State<'_, AppState>, door: &str, term: TermId, refusal: Option<&String>) {
    let line = door_note(door, term, refusal.map(String::as_str), || {
        let agent = state.agent_terms().get(&term).copied()?;
        with_terminal(state, term, |pty| {
            Ok(crate::composer_empty::look(agent, pty.terminal().grid()))
        })
        .ok()
    });
    crate::system_runtime::note_window_event(state.local_data_root(), &line);
}

/// The text of [`note_turn_door`]'s line: `look` is asked only for a refusal that
/// came from the screen. Tested in `main_unit_tests.rs`: the window's source tests
/// cut this file where a test module begins, and the fence contract allows none here.
pub(crate) fn door_note(
    door: &str,
    term: TermId,
    refusal: Option<&str>,
    look: impl FnOnce() -> Option<String>,
) -> String {
    let Some(word) = refusal else {
        return format!("{door}: pane {term} done");
    };
    let mut line = format!("{door}: pane {term} refused ({word})");
    if (word == refused::SCREEN || word == refused::LINE)
        && let Some(look) = look()
    {
        line.push_str(" — ");
        line.push_str(&look);
    }
    line
}

/// Put a queued message into the turn a pane is running, without stopping it
/// (t-86909, the conversation queue's 끼워 넣기): the words the person wrote in
/// the composer, sent on the road the catalog names for that agent
/// ([`zerocode_core::agent::SteerRoad`]) and no other.
///
/// - **Typed** (Claude Code): the words as one bracketed paste — a single line
///   too, so a Tab or a `^C` in them is text and not the CLI's key — then their
///   Enter, are typed at the pane's screen, where the CLI's own queue takes a
///   line entered mid-turn and folds it into the turn at its next step. Both
///   keys go through the answer door ([`answer_door::type_queued_line`]): only
///   into a pane no run sits in, whose CLI has shown it reads its input, whose
///   hook says a turn runs and whose screen — read in the same hold as the
///   write — shows its input line empty and no menu. The pane takes one answer
///   at a time, as it does for a card.
/// - **Channel** (zo): `session.steer` on the pane's own events channel. No
///   key is typed at all.
///
/// A refusal carries the word the page says it with and types nothing; the
/// page keeps the message in its queue. [`refused::LANDED`] is the
/// one refusal after the words went in: they are on the pane's line already.
#[tauri::command(async)]
pub(crate) fn pane_steer(
    app: AppHandle,
    state: State<'_, AppState>,
    term: TermId,
    text: String,
) -> Result<(), String> {
    let steered = steer_pane(&app, &state, term, &text);
    note_turn_door(&state, "pane_steer", term, steered.as_ref().err());
    steered
}

fn steer_pane(
    app: &AppHandle,
    state: &State<'_, AppState>,
    term: TermId,
    text: &str,
) -> Result<(), String> {
    use zerocode_core::agent::SteerRoad;
    let (agent, working) = turn_pane(state, term)?;
    let road = zerocode_core::agent::agent_voice(agent)
        .steer_road
        .ok_or_else(|| refused::UNSUPPORTED.to_string())?;
    if text.trim().is_empty() {
        return Err(refused::EMPTY.to_string());
    }
    if !working {
        return Err(refused::IDLE.to_string());
    }
    match road {
        SteerRoad::Channel => {
            let session = state
                .pane_sessions()
                .get(&term)
                .map(|held| held.id.clone())
                .ok_or_else(|| refused::NO_SESSION.to_string())?;
            let channel = crate::shell_runtime::zo_channel(state, &session)
                .map_err(|_| refused::NO_SESSION.to_string())?;
            crate::zo_notice::steer_turn(channel, session, text.to_string())?;
        }
        SteerRoad::Typed => steer_by_typing(state, term, agent, text)?,
    }
    state.cadence().wake();
    notify_call::note_hand(app, term);
    Ok(())
}

/// The typed road of [`pane_steer`]: the words as one bracketed paste, one
/// breath ([`zerocode_core::ask::line_keys`]'s submit delay), then Enter — both
/// through the answer door ([`type_queue_line`]).
fn steer_by_typing(
    state: &State<'_, AppState>,
    term: TermId,
    agent: &str,
    text: &str,
) -> Result<(), String> {
    let pane = answer_door::TurnPane {
        seat: None,
        working: true,
        agent,
        reads_input: crate::human_input::reads_input(term),
    };
    type_queue_line(
        state,
        term,
        &pane,
        answer_door::Moment::During,
        text,
        std::time::Duration::ZERO,
    )
}

/// How long the screen is given to show the input line empty once the stop of a
/// 바로 보내기 has gone (t-86909 r2): Claude Code redraws within a frame of the
/// Escape, but the hook's "done" and the redraw are separate bytes. A line that
/// holds words after this long holds them for a reason — the steered words the
/// stop took back onto it — and the send now's words wait.
const SEND_NOW_SCREEN_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// One line the queue types at a pane, on the pane's lease and through the
/// answer door — the words as a bracketed paste, a breath, their Enter
/// ([`answer_door::type_queued_line`]). The pane's view goes to the foot only
/// once the door said yes: a refused line leaves the pane where its reader had
/// it. The lease settles in the background whenever something went in, also
/// when the Enter after the words did not ([`refused::LANDED`]): the CLI has
/// not shown yet that it took those keys.
fn type_queue_line(
    state: &State<'_, AppState>,
    term: TermId,
    pane: &answer_door::TurnPane<'_>,
    moment: answer_door::Moment,
    text: &str,
    wait: std::time::Duration,
) -> Result<(), String> {
    let held = state
        .terminals()
        .handle(term)
        .ok_or_else(|| refused::NO_TERMINAL.to_string())?;
    let lease = answer_door::answer_lease(term).map_err(|_| refused::IN_FLIGHT.to_string())?;
    let (_, step) = zerocode_core::ask::line_keys(text);
    let timing = answer_door::Timing { step, wait };
    let sent = answer_door::type_queued_line(&held, term, pane, moment, text, timing);
    state.cadence().wake();
    let went_in = match &sent {
        Ok(()) => true,
        Err(word) => word == refused::LANDED,
    };
    if went_in {
        let _ = with_terminal(state, term, |pty| {
            pty.terminal_mut().grid_mut().view_to_bottom();
            Ok(())
        });
        answer_door::settle_in_background(lease);
    }
    sent
}

/// Stop the turn a pane is running so a queued message can go first (t-86909,
/// the conversation queue's 바로 보내기): the CLI's own stop key
/// (`interrupt_key`, Escape for Claude Code and zo) — the key a person's Esc
/// presses, observed as a stop gesture the same way ([`observe_stop_gesture`])
/// so the window learns the turn ended and the queue goes on.
///
/// Typed through the answer door under the same conditions as
/// [`pane_steer`]'s words: an Escape on a permission menu would refuse the
/// permission, and on a line holding a person's words the CLI may take them
/// back. Only a CLI whose stop key is named and whose input line the window can
/// read as empty ([`crate::composer_empty::reads`]) has this door.
#[tauri::command(async)]
pub(crate) fn pane_interrupt(
    app: AppHandle,
    state: State<'_, AppState>,
    term: TermId,
) -> Result<(), String> {
    let stopped = interrupt_pane(&app, &state, term);
    note_turn_door(&state, "pane_interrupt", term, stopped.as_ref().err());
    stopped
}

fn interrupt_pane(
    app: &AppHandle,
    state: &State<'_, AppState>,
    term: TermId,
) -> Result<(), String> {
    let (agent, working) = turn_pane(state, term)?;
    let key = zerocode_core::agent::agent_voice(agent)
        .interrupt_key
        .filter(|_| crate::composer_empty::reads(agent))
        .ok_or_else(|| refused::UNSUPPORTED.to_string())?;
    let bytes = encode_key(&KeyPress {
        key: key.to_string(),
        ctrl: false,
        alt: false,
        shift: false,
    })
    .ok_or_else(|| refused::UNSUPPORTED.to_string())?;
    let held = state
        .terminals()
        .handle(term)
        .ok_or_else(|| refused::NO_TERMINAL.to_string())?;
    let lease = answer_door::answer_lease(term).map_err(|_| refused::IN_FLIGHT.to_string())?;
    let pane = answer_door::TurnPane {
        seat: None,
        working,
        agent,
        reads_input: crate::human_input::reads_input(term),
    };
    let typed = answer_door::type_at_a_turn(&held, &pane, &bytes);
    state.cadence().wake();
    typed?;
    // Only a stop the door typed moves the pane's view (t-86909 r2): one it refused leaves
    // the pane where its reader had it.
    let _ = with_terminal(state, term, |pty| {
        pty.terminal_mut().grid_mut().view_to_bottom();
        Ok(())
    });
    answer_door::settle_in_background(lease);
    // A key can bring words onto a composer this window cannot read (the CLI
    // takes its own queue back into its line on a stop): the line is marked as
    // touched, so a door after this one yields to whatever is there.
    crate::human_input::keyed(term);
    observe_stop_gesture(app, term, &bytes);
    notify_call::note_hand(app, term);
    Ok(())
}

/// Put the words of a 바로 보내기 into a pane whose turn its stop has ended
/// (t-86909 r2): the message that came to the front of the queue, typed as one
/// bracketed paste and its Enter — through the answer door like every key the
/// queue's buttons cause. The window used to paste them and press Enter itself
/// (`term_paste`, `term_key`), looking at nothing: the stop's Escape makes
/// Claude Code take back onto its line any message it had not yet taken, and the
/// words pasted behind it and sent with the Enter went as one message.
///
/// The door asks again, at the moment the words are due: the ledger's seats, that
/// the CLI has shown it reads its input, that the hook no longer says a turn
/// runs, and — for up to [`SEND_NOW_SCREEN_WAIT`], read in the same hold as the
/// write — the input line empty with no menu. A refusal types nothing and carries
/// the word the page says it with ([`refused::LINE`] for a line that holds words);
/// the page keeps the message first in its queue. [`refused::LANDED`] is the one
/// refusal after the words went in.
#[tauri::command(async)]
pub(crate) fn pane_send_now(
    app: AppHandle,
    state: State<'_, AppState>,
    term: TermId,
    text: String,
) -> Result<(), String> {
    let sent = send_now_pane(&app, &state, term, &text);
    note_turn_door(&state, "pane_send_now", term, sent.as_ref().err());
    sent
}

fn send_now_pane(
    app: &AppHandle,
    state: &State<'_, AppState>,
    term: TermId,
    text: &str,
) -> Result<(), String> {
    let (agent, working) = turn_pane(state, term)?;
    if !crate::composer_empty::reads(agent) {
        return Err(refused::UNSUPPORTED.to_string());
    }
    if text.trim().is_empty() {
        return Err(refused::EMPTY.to_string());
    }
    let pane = answer_door::TurnPane {
        seat: None,
        working,
        agent,
        reads_input: crate::human_input::reads_input(term),
    };
    type_queue_line(
        state,
        term,
        &pane,
        answer_door::Moment::After,
        text,
        SEND_NOW_SCREEN_WAIT,
    )?;
    notify_call::note_hand(app, term);
    Ok(())
}

/// Answer an agent's question from a card, by walking its own TUI.
///
/// The keys are the measured protocol (`zerocode_core::ask`), and this
/// command owns only what Orca's renderer owned around them
/// (`sendNativeChatAskAnswer`, index-ftls8Hg_.js:65269): one key group per
/// second — the TUI redraws between groups, and a burst outruns it — and text
/// travelling as a paste (`buildNativeChatPasteBytes`: multiline wrapped,
/// a single line sanitized bare).
///
/// **Typed through the answer door** ([`answer_door`]). The card was drawn
/// from what the agent said it asked, and the pane may have moved on since:
/// the first key is typed only if the screen still shows that question, read
/// and written in one hold of the pane's lock, and the pane takes one answer
/// at a time — a second press is refused, not typed over the first. A refusal
/// is an `Err` carrying [`answer_door::QUESTION_CHANGED`] or
/// [`answer_door::ANSWER_IN_FLIGHT`], which the page turns into words.
///
/// An agent whose TUI nobody measured, stopped on a numbered menu, gets the
/// menu's own way of choosing: the selection walked to the row, looked at,
/// and taken ([`answer_door::choose_row`]). A question with no rows to choose
/// from gets the answer as a sentence instead (`sendNativeChatMessage`,
/// :65167): the text, then Enter after the submit delay.
///
/// Refused outright when nothing was answered — `hasAskAnswer` is the send
/// button's rule and this side holds it too, because an empty walk would
/// still press Enter at whatever the TUI is showing.
///
/// The page is not its only caller: a worker's coordinator answering the
/// question the worker's CLI asked (t-82296) walks the same door, under the
/// same refusals ([`crate::worker_question`]), and tells them apart through
/// [`refused_as_passed`] and [`refused_in_flight`].
#[tauri::command(async)]
pub(crate) fn answer_ask(
    app: AppHandle,
    term: TermId,
    agent: String,
    prompt: zerocode_core::ask::AskPrompt,
    selections: Vec<zerocode_core::ask::AskSelection>,
) -> Result<(), String> {
    use zerocode_core::ask;
    let state = app.state::<AppState>();
    if !ask::has_answer(&prompt, &selections) {
        return Err("고른 답이 없습니다".to_string());
    }
    let Some(held) = state.terminals().handle(term) else {
        return Err("터미널이 떠 있지 않습니다".to_string());
    };
    let lease = answer_door::answer_lease(term).map_err(answer_door::Refusal::into_message)?;
    // `has_answer` found an answered question, so there is a first one.
    let question = &prompt.questions[0];
    let (groups, step) = match ask::keys_for(&agent, &prompt, &selections) {
        Some(groups) => (
            groups,
            std::time::Duration::from_millis(ask::QUESTION_STEP_MS),
        ),
        None if prompt.questions.len() == 1 && !question.options.is_empty() => {
            return answer_on_menu(&app, &state, &held, term, question, &selections, lease);
        }
        None => ask::line_keys(&ask::format_answer(&prompt, &selections)),
    };
    let Some((first, rest)) = groups.split_first() else {
        return Ok(());
    };
    let typed = answer_door::type_if_up(
        &held,
        &answer_door::Expect::question(question),
        &key_group_bytes(first),
    )
    .map_err(|error| error.to_string())?;
    state.cadence().wake();
    if !typed {
        return Err(answer_door::QUESTION_CHANGED.to_string());
    }
    let rest = rest.to_vec();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let walked = rest.is_empty() || {
            std::thread::sleep(step);
            walk_key_groups(&state, term, &rest, step).is_ok()
        };
        if walked {
            // Every group landed, so the walk reached its own submitting
            // Enter — the early returns above are the paths where it did not,
            // and none of them arrives here. The card knows what it
            // answered, so its road skips the keystroke test and only the
            // pane's own gates remain; Orca gives this surface a separate
            // door for exactly that reason
            // (`inferQuestionAnsweredFromCurrentStatus`).
            clear_answered_wait(&app, term, &AnswerRoad::Card);
        }
        answer_door::settle(lease);
    });
    Ok(())
}

/// Whether `term`'s screen still shows `question` — asked of a worker's
/// question the window wrote down before a restart, before it is carried
/// again (t-82296). A pane the window does not hold shows nothing.
pub(crate) fn question_is_up(
    app: &AppHandle,
    term: TermId,
    question: &zerocode_core::ask::AskQuestion,
) -> bool {
    app.state::<AppState>()
        .terminals()
        .handle(term)
        .is_some_and(|held| answer_door::question_is_up(&held, question))
}

/// Whether an answer is still being typed into `term` — a walk a card or a
/// worker's coordinator started, and the settle after its last key
/// (t-84470). Asked by taking the pane's answer lease and letting it go at
/// once, so it is asked only of a pane whose question the window keeps off
/// the person's screen: no card of theirs can be pressed meanwhile.
pub(crate) fn answer_in_flight(term: TermId) -> bool {
    answer_door::answer_lease(term).is_err()
}

/// Whether [`answer_ask`] refused because the pane's screen no longer shows
/// the question — the refusal a caller outside the page tells apart
/// (t-82296), asked here so the door's own words stay behind the answer
/// commands (t-84470).
pub(crate) fn refused_as_passed(why: &str) -> bool {
    why == answer_door::QUESTION_CHANGED
}

/// Whether [`answer_ask`] refused because another answer is still being
/// typed into the pane.
pub(crate) fn refused_in_flight(why: &str) -> bool {
    why == answer_door::ANSWER_IN_FLIGHT
}

/// A card's choice on the numbered menu of a CLI whose TUI nobody measured:
/// the row it picked, walked to and taken through the answer door.
///
/// A menu takes a row, not a sentence and not a set — an answer that is only
/// typed text, several picks or a multi-select has no one row to take and is
/// refused with [`answer_door::MENU_NEEDS_A_ROW`].
fn answer_on_menu(
    app: &AppHandle,
    state: &State<'_, AppState>,
    held: &crate::terminal_registry::HeldTerminal,
    term: TermId,
    question: &zerocode_core::ask::AskQuestion,
    selections: &[zerocode_core::ask::AskSelection],
    lease: tokio::sync::OwnedMutexGuard<()>,
) -> Result<(), String> {
    use zerocode_core::ask;
    let row = answer_door::chosen_row(question, selections)
        .ok_or_else(|| answer_door::MENU_NEEDS_A_ROW.to_string())?;
    answer_door::choose_row(
        held,
        question,
        row,
        std::time::Duration::from_millis(ask::ROW_STEP_MS),
        std::time::Duration::from_millis(ask::ROW_SETTLE_MS),
        &|| state.cadence().wake(),
    )
    .map_err(answer_door::Refusal::into_message)?;
    clear_answered_wait(app, term, &AnswerRoad::Card);
    answer_door::settle_in_background(lease);
    Ok(())
}

/// What one key group is, as the bytes the pty takes: keys as themselves,
/// text as a paste.
pub(crate) fn key_group_bytes(group: &zerocode_core::ask::KeyGroup) -> Vec<u8> {
    use zerocode_core::ask::KeyGroup;
    match group {
        KeyGroup::Raw(raw) => raw.clone().into_bytes(),
        KeyGroup::Text(text) => encode_paste(text, text.contains(['\r', '\n'])),
    }
}

/// [`key_group_bytes`] for the first group of a line the window types by itself
/// at a CLI's empty field — the hand-over's exit command, the way back
/// ([`pane_rewind`]): its text ALWAYS goes in as a bracketed paste, a one-line
/// word too (t-86909 r4 P3-2). As keys, `/exit` in Claude Code's vim mode at
/// NORMAL is a row of vim commands (measured on 2.1.316: a `t` stayed on the
/// line and the Enter sent it to the model as a request); a paste lands whole
/// in either mode, and ended the CLI at NORMAL too. The door that types it
/// ([`answer_door::type_if_up`]) has read the field first, and for the CLIs it
/// can read that reading includes bracketed paste being on.
pub(crate) fn pasted_group_bytes(group: &zerocode_core::ask::KeyGroup) -> Vec<u8> {
    use zerocode_core::ask::KeyGroup;
    match group {
        KeyGroup::Text(text) => encode_paste(text, true),
        KeyGroup::Raw(_) => key_group_bytes(group),
    }
}

/// Walk key groups into a pane the way a person's answer walks a TUI: each
/// group after `step`, text as a paste and keys as their bytes, through the
/// one door every write to a shell takes (`with_terminal`). Ok when every
/// group landed; Err names why the walk stopped: a pane that left or a child
/// that stopped reading.
///
/// What the walk does NOT ask is whether the screen is still the question it
/// began on — a walk's own keys change the screen, so the question is asked
/// once, before the first group, by whoever started the walk
/// ([`answer_door::type_if_up`]).
pub(crate) fn walk_key_groups(
    state: &State<'_, AppState>,
    term: TermId,
    groups: &[zerocode_core::ask::KeyGroup],
    step: std::time::Duration,
) -> Result<(), String> {
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            std::thread::sleep(step);
        }
        let bytes = key_group_bytes(group);
        with_terminal(state, term, |pty| pty.write_input(&bytes))?;
    }
    Ok(())
}

/// Answer a permission request from a card: one key, at once.
///
/// Orca's approval card sends raw and dismisses itself in the same breath
/// (`onChoose` → `sendRaw`, index-ftls8Hg_.js:69583) — no pacing, no walk,
/// because the TUI is sitting on a numbered prompt: Allow is the digit that
/// picks the first row and Deny is escape, which is a refusal everywhere
/// (`parseApprovalFromStatus`, :69216). Which byte means which lives in the
/// tested crate; this command only spends it.
///
/// Spent through the answer door, because both keys are harmful on the wrong
/// screen: Allow is a digit that picks the first row of whatever menu is up,
/// and Deny is the Escape that stops a running turn. So the pane must still
/// hold the permission it asked (the hook's word) AND still show a numbered
/// menu (the screen's).
#[tauri::command(async)]
pub(crate) fn answer_approval(
    state: State<'_, AppState>,
    term: TermId,
    allow: bool,
) -> Result<(), String> {
    let key = if allow {
        zerocode_core::ask::APPROVAL_ALLOW
    } else {
        zerocode_core::ask::APPROVAL_DENY
    };
    let holds_a_permission = state
        .pane_states()
        .get(&term)
        .is_some_and(|row| row.approval.is_some());
    if !holds_a_permission {
        return Err(answer_door::QUESTION_CHANGED.to_string());
    }
    let Some(held) = state.terminals().handle(term) else {
        return Err("터미널이 떠 있지 않습니다".to_string());
    };
    let lease = answer_door::answer_lease(term).map_err(answer_door::Refusal::into_message)?;
    let typed = answer_door::type_if_up(&held, &answer_door::Expect::any_menu(), key.as_bytes())
        .map_err(|error| error.to_string())?;
    state.cadence().wake();
    answer_door::settle_in_background(lease);
    if typed {
        Ok(())
    } else {
        Err(answer_door::QUESTION_CHANGED.to_string())
    }
}

/// Type the value a person gave a secret card, and the return that sends it,
/// into the pane whose question it answers.
///
/// Through the answer door, so the value goes in only while the pane still shows
/// the same question (`line` and `kind`, as the card was raised), and only while
/// a job of the pane's own holds its terminal without echo (`secret_route_open`).
/// A value that is
/// not one line of visible text is refused before it is held anywhere. The value
/// is kept as bytes that are wiped when this call returns, and no log, record or
/// ledger line names it.
#[tauri::command(async)]
pub(crate) fn answer_secret(
    state: State<'_, AppState>,
    term: TermId,
    kind: SecretKind,
    line: String,
    value: String,
) -> Result<(), String> {
    let held = state.terminals().handle(term);
    let agent_pane = state.agent_terms().contains_key(&term);
    answer_door::answer_secret_into(
        held,
        term,
        SecretPrompt { kind, line },
        value,
        agent_pane,
        &|| state.cadence().wake(),
    )
}

#[tauri::command(async)]
pub(crate) fn term_resize(
    state: State<'_, AppState>,
    term: TermId,
    rows: u16,
    cols: u16,
) -> Result<(), String> {
    with_terminal(&state, term, |pty| pty.resize(rows, cols))
}

#[tauri::command]
pub(crate) fn focus_lane(
    app: AppHandle,
    state: State<'_, AppState>,
    id: LaneId,
) -> Result<(), String> {
    let _crumb = crate::crumbs::Command::enter("focus_lane");
    let event = {
        let mut registry = state.registry();
        registry.focus(id).map_err(|error| error.to_string())?
    };
    emit_lane_event(&app, event);
    Ok(())
}

#[tauri::command]
pub(crate) fn close_lane(
    app: AppHandle,
    state: State<'_, AppState>,
    id: LaneId,
) -> Result<(), String> {
    let _crumb = crate::crumbs::Command::enter("close_lane");
    let (removed, orphaned_session) = {
        let mut registry = state.registry();
        let Some(removed) = registry.remove(id) else {
            return Err(format!("no lane with id {id}"));
        };
        // Only when no OTHER lane is still showing that session: the same
        // session can be staged twice, and cutting a live lane's only
        // permission path is worse than leaving one thread parked.
        let session = removed.lane.session_id.clone().filter(|session| {
            !registry
                .lanes()
                .any(|lane| lane.session_id.as_deref() == Some(session.as_str()))
        });
        (removed, session)
    };
    // The bell's memory of this lane goes with it — AFTER the registry block
    // above has ended, keeping the lock order (the bell is never taken while
    // the registry is held). A closed lane that kept its entry would hand a
    // stale last-state to nothing forever; the review that found the ring
    // race found this leak beside it.
    state.lane_bell().forget(id);
    zo_integration_runtime::prune_owner(state.inner(), ZoChannelOwner::Lane(id));
    // The subscriber is parked in a blocking read, so this does not join it —
    // it stops the thread from forwarding the next frame, which is what keeps
    // a closed lane from raising a permission modal.
    if let Some(session) = orphaned_session {
        detach_zo_channel_if_owned(state.inner(), &session, ZoChannelOwner::Lane(id));
    }
    let _ = app.emit(
        "lane:closed",
        ClosedPayload {
            lane: id,
            orphaned: removed.orphaned,
        },
    );
    if let Some(refocused) = removed.refocused {
        emit_lane_event(&app, refocused);
    }
    Ok(())
}

/// Typed text — what the IME hands over, already composed. Raw UTF-8 to the
/// child; no encoding table involved.
#[tauri::command(async)]
pub(crate) fn text_input(
    state: State<'_, AppState>,
    id: LaneId,
    text: String,
) -> Result<(), String> {
    state.cadence().wake();
    state
        .registry()
        .write_input(id, text.as_bytes())
        .map_err(|error| error.to_string())
}

/// A named key or a chord. The webview sends the DOM vocabulary and the
/// encoder in `zerocode-pty` owns the bytes; a key it does not know is
/// swallowed here, deliberately.
#[tauri::command(async)]
pub(crate) fn key_input(
    state: State<'_, AppState>,
    id: LaneId,
    press: KeyPress,
) -> Result<(), String> {
    let Some(bytes) = encode_key(&press) else {
        return Ok(());
    };
    state.cadence().wake();
    state
        .registry()
        .write_input(id, &bytes)
        .map_err(|error| error.to_string())
}

/// The lane twin of [`term_scroll`]: history on the primary screen, arrow
/// keys on the alternate one, capped per event the same way. The grid's own
/// rules (clamping, anchoring) ride along through `Registry::scroll_view`,
/// and typing snaps back to live inside `write_input` itself. Including the
/// one condition on that fallback: a program still tracking the mouse is not
/// answered with arrows it never asked for.
#[tauri::command(async)]
pub(crate) fn lane_scroll(
    state: State<'_, AppState>,
    id: LaneId,
    lines: i32,
) -> Result<(), String> {
    state.cadence().wake();
    let mut registry = state.registry();
    if registry.alt_screen(id) == Some(true) {
        if registry
            .mouse_modes(id)
            .is_some_and(|(tracking, _)| tracking != MouseTracking::Off)
        {
            return Ok(());
        }
        let press = KeyPress {
            key: if lines > 0 { "ArrowUp" } else { "ArrowDown" }.to_string(),
            ctrl: false,
            alt: false,
            shift: false,
        };
        let Some(bytes) = encode_key(&press) else {
            return Ok(());
        };
        for _ in 0..lines.unsigned_abs().min(40) {
            registry
                .write_input(id, &bytes)
                .map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    registry
        .scroll_view(id, isize::try_from(lines).unwrap_or(0))
        .map_err(|error| error.to_string())
}

/// The lane twin of [`term_fold`]: the reader's fold answer, for scrollback.
#[tauri::command(async)]
pub(crate) fn lane_fold(
    state: State<'_, AppState>,
    id: LaneId,
    fold: u32,
    collapsed: bool,
) -> Result<bool, String> {
    state
        .registry()
        .set_fold_collapsed(id, fold, collapsed)
        .map_err(|error| error.to_string())
}

/// What the pointer did, offered to the agent running in this lane.
///
/// The lane twin of [`term_mouse`]. Same rule, same encoder: whether the
/// program hears about it is the program's decision, read from the modes it
/// set rather than decided by the window.
#[tauri::command(async)]
pub(crate) fn mouse_input(
    state: State<'_, AppState>,
    id: LaneId,
    event: MouseEvent,
) -> Result<(), String> {
    let registry = state.registry();
    let Some((tracking, sgr)) = registry.mouse_modes(id) else {
        return Ok(());
    };
    let Some(bytes) = encode_mouse(&event, tracking, sgr) else {
        return Ok(());
    };
    drop(registry);
    state.cadence().wake();
    state
        .registry()
        .write_input(id, &bytes)
        .map_err(|error| error.to_string())
}

/// Pasted text, wrapped in bracketed-paste markers when the program asked for
/// them — pasting without the brackets makes a multi-line paste execute line
/// by line.
#[tauri::command(async)]
pub(crate) fn paste_input(
    state: State<'_, AppState>,
    id: LaneId,
    text: String,
) -> Result<(), String> {
    state.cadence().wake();
    let mut registry = state.registry();
    let bracketed = registry.bracketed_paste(id).unwrap_or(false);
    let bytes = encode_paste(&text, bracketed);
    registry
        .write_input(id, &bytes)
        .map_err(|error| error.to_string())
}

#[tauri::command(async)]
pub(crate) fn resize_lane(
    state: State<'_, AppState>,
    id: LaneId,
    rows: u16,
    cols: u16,
) -> Result<(), String> {
    // A resize makes the program redraw, which is a frame to catch.
    state.cadence().wake();
    state
        .registry()
        .resize(id, rows, cols)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerocode_pty::Terminal;

    #[test]
    fn tier3_cursor_base_fits_in_js_safe_integer() {
        // JS Number.MAX_SAFE_INTEGER = 2^53 - 1
        assert!(TIER3_CURSOR_BASE + 1_000_000 < (1u64 << 53));
    }

    #[test]
    fn pty_blocks_log_streams_osc133_completed_and_active_turns() {
        let mut term = Terminal::new(10, 80);
        term.feed(
            b"\x1b]133;A\x07% \x1b]133;B\x07git status\r\n\x1b]133;C\x07On branch main\r\n\x1b]133;D;0\x07",
        );

        let first = pty_blocks_log(term.grid_mut(), LogRead::Tail, Some("s-1"));
        assert!(first.found);
        assert_eq!(first.next, TIER3_CURSOR_BASE + 1);
        assert_eq!(first.start, 0);
        assert!(!first.folded);
        assert!(first.live_turns.is_empty());
        assert_eq!(first.turns.len(), 2);
        assert_eq!(first.turns[0].turn.role, "tool");
        assert_eq!(first.turns[0].turn.text, "Bash · git status");
        assert_eq!(
            first.turns[0].turn.tool.as_ref().expect("tool").kind,
            "bash"
        );
        assert_eq!(first.turns[1].turn.role, "tool_result");
        assert_eq!(first.turns[1].turn.text, "On branch main");
        assert!(!first.turns[1].turn.tool.as_ref().expect("tool").is_error);

        // Start a second command still in progress.
        term.feed(b"\x1b]133;A\x07% \x1b]133;B\x07cargo test\r\n\x1b]133;C\x07running...\r\n");
        let mid = pty_blocks_log(term.grid_mut(), LogRead::After(first.next), Some("s-1"));
        assert!(mid.found);
        assert!(mid.turns.is_empty());
        assert_eq!(mid.next, first.next);
        assert_eq!(mid.live_turns.len(), 2);
        assert_eq!(mid.live_turns[0].text, "Bash · cargo test");
        assert_eq!(mid.live_turns[1].text, "running...");

        // Finish the command with non-zero exit code.
        term.feed(b"\x1b]133;D;2\x07");
        let done = pty_blocks_log(term.grid_mut(), LogRead::After(mid.next), Some("s-1"));
        assert!(done.found);
        assert!(done.live_turns.is_empty());
        assert_eq!(done.next, TIER3_CURSOR_BASE + 2);
        assert_eq!(done.turns.len(), 2);
        assert!(done.turns[1].turn.tool.as_ref().expect("tool").is_error);
        assert!(done.turns[1].turn.text.contains("exit code 2"));
    }

    #[test]
    fn pty_blocks_log_paginates_older_osc133_blocks_with_before() {
        let mut term = Terminal::new(10, 80);
        for idx in 1..=45 {
            let chunk = format!(
                "\x1b]133;A\x07% \x1b]133;B\x07cmd-{idx}\r\n\x1b]133;C\x07out-{idx}\r\n\x1b]133;D;0\x07"
            );
            term.feed(chunk.as_bytes());
        }
        let tail = pty_blocks_log(term.grid_mut(), LogRead::Tail, None);
        assert!(tail.found);
        assert!(tail.folded);
        assert!(tail.start > TIER3_CURSOR_BASE);
        assert_eq!(tail.next, TIER3_CURSOR_BASE + 45);
        assert_eq!(tail.turns.len(), PTY_BLOCK_PAGE_LIMIT * 2);

        let earlier = pty_blocks_log(term.grid_mut(), LogRead::Before(tail.start), None);
        assert!(earlier.found);
        assert!(!earlier.folded);
        assert_eq!(earlier.start, 0);
        assert!(earlier.more);
        assert_eq!(earlier.next, tail.start);
        assert_eq!(earlier.turns.len(), 10);
        assert_eq!(earlier.turns[0].turn.text, "Bash · cmd-1");
    }

    #[test]
    fn pty_blocks_log_heuristic_fallback_handles_non_osc133_clis_and_ssh() {
        let mut term = Terminal::new(10, 80);
        // Empty screen returns not found.
        let empty = pty_blocks_log(term.grid_mut(), LogRead::Tail, None);
        assert!(!empty.found);

        // Non-OSC-133 CLI / SSH output with ANSI + box divider chrome.
        term.feed(b"\x1b[36m---------\x1b[0m\r\n");
        term.feed(b"Connected to acme-host\r\n");
        let snap1 = pty_blocks_log(term.grid_mut(), LogRead::Tail, None);
        assert!(snap1.found);
        assert!(snap1.turns.is_empty());
        assert_eq!(snap1.live_turns.len(), 1);
        assert_eq!(snap1.live_turns[0].role, "assistant");
        assert_eq!(snap1.live_turns[0].text, "Connected to acme-host");
        assert_eq!(snap1.next, TIER3_CURSOR_BASE + 1);

        // Unchanged poll keeps exact same seq.
        let snap2 = pty_blocks_log(term.grid_mut(), LogRead::After(snap1.next), None);
        assert!(snap2.found);
        assert_eq!(snap2.next, snap1.next);

        // New output advances monotonic seq.
        term.feed(b"Ready.\r\n");
        let snap3 = pty_blocks_log(term.grid_mut(), LogRead::After(snap2.next), None);
        assert!(snap3.found);
        assert_eq!(snap3.next, TIER3_CURSOR_BASE + 2);
        assert_eq!(snap3.live_turns[0].text, "Connected to acme-host\nReady.");
    }
}
