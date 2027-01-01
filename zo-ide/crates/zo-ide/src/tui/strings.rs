//! English phrase table for live Working-line and helper progress facts.
//!
//! The TUI does not have a locale subsystem. Keeping the new wording here
//! still gives every renderer and wire publisher one source of truth.
//!
//! None of these words is a tool name. `ACTIVITY_WAITING`,
//! `ACTIVITY_RECONNECTING` and `ACTIVITY_QUIET` are the verbs of
//! `session_status.activity` — status facts — and they never travel as a
//! `PreToolUse` `tool_name`: the window reads that hook as "the agent reached
//! for a tool" and drops a parked approval on it (t-2550).

use std::time::Duration;

use super::activity::Activity;
use super::shimmer::fmt_elapsed_compact;

/// The start page's heading. The window's new-conversation page asks the same
/// (`newChat.heading`), so the two read as one product.
pub const START_HEADING: &str = "What should we do?";
/// The head of the start page's list (`newChat.recent` in the window).
pub const START_CONTINUE: &str = "Continue a conversation";
/// The keys the start page names, each with what it opens.
pub const START_TIPS: [(&str, &str); 4] = [
    (super::keymap::KEY_SLASH, "commands"),
    (super::keymap::KEY_MENTION, "files"),
    (super::keymap::KEY_PERMISSIONS, "permissions"),
    (super::keymap::KEY_SHORTCUTS, "shortcuts"),
];

/// How the answer to a slash command nobody has begins.
pub const UNRECOGNIZED_COMMAND: &str = "Unrecognized command";
/// Codex's answer to a slash command nobody has.
#[must_use]
pub fn unrecognized_command(name: &str) -> String {
    format!("{UNRECOGNIZED_COMMAND} '/{name}'. Type \"/\" for a list of supported commands.")
}
/// `/fast` on a model that serves no priority tier: the command is listed in
/// `/help` whatever the model is, so it is not called unrecognized.
pub const NO_FAST_MODE: &str = "this model has no fast mode";

/// The words under an `AskUserQuestion` question, one per key — Claude Code
/// 2.1.345's (t-174220 명세 H9). [`super::question::tips`] lays them out.
pub const QUESTION_NAVIGATE: &str = "↑/↓ to navigate";
pub const QUESTION_SWITCH: &str = "←/→ to switch";
pub const QUESTION_SELECT: &str = "enter to select";
pub const QUESTION_TOGGLE: &str = "space to toggle";
pub const QUESTION_SUBMIT: &str = "enter to submit";
pub const QUESTION_CONFIRM: &str = "enter to confirm";
pub const QUESTION_CANCEL: &str = "esc to cancel";

pub const SHORTCUTS_TITLE: &str = "Keyboard shortcuts";
pub const SHORTCUTS_CUT: &str = "… /help shows all";
pub const SHORTCUTS_COMPOSE: &str = "Compose";
pub const SHORTCUTS_SESSION: &str = "Session";
pub const SHORTCUTS_TRANSCRIPT: &str = "Transcript (open first)";
pub const SHORTCUTS_GUIDE: &str = "/ to search commands · /result tool evidence · /harness session setup";
pub const SHORTCUT_COMMANDS: &str = "Commands";
pub const SHORTCUT_MENTION: &str = "Mention files";
pub const SHORTCUT_HISTORY: &str = "History";
pub const SHORTCUT_TRANSCRIPT: &str = "Open transcript";
pub const SHORTCUT_VIEW: &str = "Turns / full view";
pub const SHORTCUT_LIVE_DETAILS: &str = "Toggle live details";
pub const SHORTCUT_AGENTS: &str = "Agents";
pub const SHORTCUT_AGENTS_EMPTY: &str = "Agents (empty prompt)";
pub const SHORTCUT_WARNINGS: &str = "Warnings";
pub const SHORTCUT_PERMISSIONS: &str = "Cycle permissions";
pub const SHORTCUT_QUEUE: &str = "Queue message";
pub const SHORTCUT_EDIT_QUEUED: &str = "Edit last queued message";
pub const SHORTCUT_NEW_LINE: &str = "New line";
pub const SHORTCUT_PASTE_IMAGE: &str = "Paste image";
pub const SHORTCUT_SHOW: &str = "Show shortcuts";
pub const SHORTCUT_QUIT: &str = "Quit";
pub const SHORTCUT_INTERRUPT: &str = "Interrupt";
pub const SHORTCUT_BACKGROUND: &str = "Command to background";
pub const SHORTCUT_REDRAW: &str = "Redraw screen";
pub const SHORTCUT_STASH: &str = "Stash / restore draft";
pub const SHORTCUT_SEARCH: &str = "Search past prompts";
pub const SHORTCUT_COPY: &str = "Copy last answer";
pub const SHORTCUT_EFFORT_DOWN: &str = "Lower effort";
pub const SHORTCUT_EFFORT_UP: &str = "Raise effort";
pub const SHORTCUT_THINKING: &str = "Cycle thinking";
pub const SHORTCUT_SCROLL: &str = "Scroll";
pub const SHORTCUT_TRANSCRIPT_ENDS: &str = "Top / latest";

pub const RUNNING_STOP: &str = " stop";
pub const NOTHING_FOR_THE_BACKGROUND: &str = "what runs now cannot move to the background";
pub const RUNNING_BACKGROUND: &str = " background";
pub const RUNNING_DETAILS: &str = " details";
pub const RUNNING_FOLD: &str = " fold";
pub const RUNNING_TRANSCRIPT: &str = " transcript";
pub const RUNNING_SHORTCUTS: &str = " shortcuts";
pub const SEARCH_LABEL: &str = "search past prompts: ";
pub const SEARCH_KEEP: &str = " keep";
pub const SEARCH_OLDER: &str = " older";
pub const SEARCH_CANCEL: &str = " cancel";
pub const DRAFT_STASHED: &str = "Draft stashed";
pub const DRAFT_RESTORED: &str = "Draft restored";
pub const DRAFT_STASH_EMPTY: &str = "No draft to stash or restore";

pub(super) fn effort_change_failed(error: &impl std::fmt::Display) -> String {
    format!("effort change failed: {error}")
}

pub(super) fn permission_change_notice(active: &str, required: &str, show_hint: bool) -> String {
    use super::keymap::KEY_PERMISSIONS;
    if show_hint {
        format!("{active} · {KEY_PERMISSIONS} to change · needs {required}")
    } else {
        format!("{active} · needs {required}")
    }
}

/// A plan update and a helper's report, as the fold counts them.
pub const STEP_PLAN: &str = "Plan";
pub const STEP_AGENT: &str = "Agent";
pub const COUNTED_FILES: &str = "files";
pub const COUNTED_PATTERNS: &str = "patterns";
pub const TO_EXPAND: &str = " to expand";

/// Before the checks named on the row a turn ends on.
pub const VERIFIED_BY: &str = "verified by";
/// Factual lead phrases for the marks look's turn-end row.
pub const TURN_DONE_IN: &str = "Worked for";
/// Before the clock a turn ended at, on the row it ends on.
pub const TURN_DONE_AT: &str = "done";
/// After what a turn leaves running, on the row it ends on.
pub const STILL_RUNNING: &str = "still running";
pub const TURN_ENDED_IN: &str = "Ended in";
pub const TURN_STOPPED: &str = "Stopped";
pub const TURN_STOPPED_IN: &str = "Stopped in";
pub const TURN_ERROR_IN: &str = "Ended with error in";

pub const WORKING: &str = "Working";
/// The status row's word while `/compact` summarizes the conversation
/// (t-10956) — a job that can take minutes on a large one.
pub const COMPACTING: &str = "Compacting conversation";

/// `/btw`: the popup row, and what the person is told.
pub const BTW_COMMAND_DESCRIPTION: &str = "ask about this conversation on the side, kept out of it";
pub const BTW_USAGE: &str = "btw: /btw <question> answers beside the work, and the conversation never holds it";
pub const BTW_NO_CONVERSATION: &str = "Nothing to ask about yet — /btw reads the conversation so far";
pub const BTW_ONE_REQUEST: &str = "This model answers one request at a time — ask again when the turn has ended";
pub const BTW_HELD_ELSEWHERE: &str = "/btw cannot read this model's conversation, which its own program holds — ask it as a normal prompt";
pub const BTW_ANSWERING: &str = "Answering…";
pub const BTW_NO_WORDS: &str = "The model answered without a word. Ask it as a normal prompt.";
pub const BTW_WANTED_TOOL: &str = "The model wanted to look something up, which /btw does not do. Ask it as a normal prompt.";

/// Over the words typed while a tool runs, while they are answered beside it.
pub const BESIDE_ANSWERING: &str = "Answering beside the work…";

/// zo's own line under the answer to such words: the tool still runs, whatever
/// the model said of it. Or under words it did not `answer`, because they need
/// a tool themselves.
#[must_use]
pub fn beside_the_work(answered: bool, command: bool, to_background: bool) -> String {
    let (tool, esc) = if command {
        ("command", "esc ends it and sends your words")
    } else {
        ("tool", "esc interrupts and sends your words")
    };
    let now = if answered { format!("The {tool} is still running") } else { format!("Taken up when the {tool} ends") };
    let background = if to_background { " · ctrl+b sends them while it goes on" } else { "" };
    format!("{now} · {esc}{background}")
}

/// `/rewind` (t-19459): the popup row, and what the person is told.
pub const REWIND_COMMAND_DESCRIPTION: &str = "recover a turn, list checkpoints or restore files";
pub const REWIND_USAGE: &str = "rewind: /rewind opens recovery · /rewind list lists checkpoints · /rewind N [force] restores files · /rewind turn drops the last turn";
pub const REWIND_NOTHING: &str = "Nothing to rewind — the conversation has no finished turn to drop";
pub const REWIND_BLOCKED: &str = "Nothing was rewound — the last record is a summary or system notice, which a rewind does not remove";
pub const REWIND_NOT_SAVED: &str = "Nothing was rewound — the saved transcript changed on disk, so the conversation was left as it was";
pub const REWIND_FILES_ONLY: &str = "Files only — the conversation was not rewound; /rewind turn drops the last turn";
pub const REWIND_LIST_NOTE: &str = "Checkpoints last only while this session is open. They cover recorded file-tool edits, not untracked shell or helper changes.";
pub const REWIND_BUSY: &str = "'/rewind' is disabled while a task is in progress.";

/// The reminder the model reads after `/rewind N` changed files: the
/// conversation still holds the edits the rewind undid.
#[must_use]
pub fn workspace_restored_reminder(turn: usize, files: usize) -> String {
    format!(
        "{open}\nThe person rewound the workspace to before turn {turn}: {files} file(s) were put back (or deleted) outside this conversation. Edits you made in earlier turns to those files may no longer exist — read a file again before you edit it.\n</system-reminder>",
        open = core_types::session::REMINDER_TAG_OPEN,
    )
}

/// "Rewound 1 turn" — what `/rewind turn` took out of the conversation.
#[must_use]
pub fn rewound_turn(messages: usize) -> String {
    format!("Rewound 1 turn · {messages} messages removed from the conversation and the saved transcript")
}

/// How far a `/compact` summary has come, beside its status row's clock.
#[must_use]
pub fn compaction_progress(streamed_chars: u64) -> String {
    format!("{streamed_chars} chars of summary so far")
}
/// The title row of a committed thinking cell (t-5872) — codex's reasoning
/// cells carry the model's own bold heading; Anthropic thinking has none, so
/// the cell says what it is.
pub const THINKING: &str = "Thinking";
/// The `/thinking` popup row.
pub const THINKING_COMMAND_DESCRIPTION: &str = "show or hide the model's thinking";
/// The `/theme` popup row.
pub const THEME_COMMAND_DESCRIPTION: &str = "choose zo's color theme";
/// The `/theme` picker's title and the row under it. The row ends in the
/// one word that tells the list can be narrowed, so it is kept short enough
/// for an 80-column terminal to show to its end.
pub const THEME_PICKER_TITLE: &str = "Select Theme";
pub const THEME_PICKER_NOTE: &str =
    "A move shows the theme — enter saves it, esc goes back · type to filter";
/// The widest a typed query is shown in the `/theme` picker, in cells: what
/// leaves the count after it on an 80-column terminal.
const THEME_QUERY_CELLS: usize = 30;
/// The row under the `/theme` picker's title: what the keys do, and once
/// something is typed, the query and how many of the `total` themes it
/// leaves (`shown`). A long query is cut so that the count is always seen.
#[must_use]
pub fn theme_picker_note(query: &str, shown: usize, total: usize) -> String {
    if query.is_empty() {
        return THEME_PICKER_NOTE.to_string();
    }
    format!(
        "filter: \"{}\" · {shown} of {total} — backspace clears",
        theme_query_shown(query)
    )
}
/// What the `/theme` picker says where its list was when no theme matches
/// `query`.
#[must_use]
pub fn theme_no_match(query: &str) -> String {
    format!("no theme matches \"{}\"", theme_query_shown(query))
}
/// `query` as the `/theme` picker shows it: whole while it is no wider than
/// `THEME_QUERY_CELLS`, else its head and `…`.
fn theme_query_shown(query: &str) -> String {
    if super::ansi::str_width(query) <= THEME_QUERY_CELLS {
        return query.to_string();
    }
    let mut shown = String::new();
    let mut used = 0;
    for ch in query.chars() {
        let cells = super::ansi::char_width(ch);
        if used + cells >= THEME_QUERY_CELLS {
            break;
        }
        used += cells;
        shown.push(ch);
    }
    shown.push('…');
    shown
}
/// The `/theme` picker's word for the `terminal` row, and what `/theme
/// terminal` says it did: it draws in the terminal's own theme, the window's.
pub const THEME_TERMINAL_ROW: &str = "follows the terminal's theme";
/// The mark on the `/theme` picker's row of the named theme in use: a
/// change of the terminal's theme leaves it as it is.
pub const THEME_PINNED_ROW: &str = "pinned";
/// What choosing a named theme says beside its name: it stays when the
/// terminal's theme changes, and the word that follows it.
pub const THEME_PINNED: &str = "pinned — /theme terminal follows the terminal's theme";
/// The `/theme` picker's mark on the row of a theme whose file held `count`
/// mistakes, after the theme's slug. What the mistakes are is in the warning
/// lines, said once (`/warnings`); the mark is on the row every time.
#[must_use]
pub fn theme_file_problems(count: usize) -> String {
    let noun = if count == 1 { "problem" } else { "problems" };
    format!("⚠ {count} {noun} in its file")
}
/// Why the theme `name` has a file in the person's themes folder and is no
/// theme: the folder holds more theme files than `cap`, the most that are
/// read, and this one is past the first `cap` by name. Said at start, and by
/// `/theme <name>` in place of the names there are.
#[must_use]
pub fn theme_past_cap(name: &str, cap: usize) -> String {
    format!("theme {name:?} was not read: it is past the first {cap} theme files by name")
}
/// The three steps of `/thinking`: one row, the whole block, none.
pub const THINKING_LIVE: &str = "live thinking shown · /thinking hides it";
pub const THINKING_ONE_LINE: &str = "thinking on one row · /thinking shows it whole";
pub const THINKING_WHOLE: &str = "thinking shown whole · /thinking hides it";
/// A finished thinking block's row: `✻ Thought for 4s · <what about>`.
pub const THOUGHT: &str = "Thought";
pub const THOUGHT_FOR: &str = "Thought for";
pub const THINKING_HIDDEN: &str = "thinking hidden · /thinking shows it";

/// The status row's word for a route Jev (or the step table) chose this
/// turn: `jev · opus · effort max · stuck_check_red` (t-5872). `who` is the
/// seat that decided, `model` the wire model when it differs from the
/// session's, `effort` the level the next request carries, and `reason` one
/// step-governor token.
#[must_use]
pub fn route_fact(who: &str, model: Option<&str>, effort: &str, reason: &str) -> String {
    match model {
        Some(model) => format!("{who} · {model} · effort {effort} · {reason}"),
        None => format!("{who} · effort {effort} · {reason}"),
    }
}
/// The words for a row its provider's list stopped naming — a discovered
/// row a session had selected (t-3054), or a shipped one the provider
/// withdrew (t-6248): the row stays, dimmed, with the local clock of the
/// first answer that missed it. Choosing it still works; the wire decides.
/// `zo models` says it in the same words.
pub const UNLISTED_SINCE: &str = "공급자 목록에서 빠짐";

/// `공급자 목록에서 빠짐 · <시각>` for one unlisted row.
#[must_use]
pub fn unlisted_since(when: &str) -> String {
    format!("{UNLISTED_SINCE} · {when}")
}

/// The words for a Gemini row the Google (Antigravity) login cannot take
/// (t-71998): nothing it has — its registry, under any name, nor the Google
/// key's list — serves it. The picker dims the row and Enter takes nothing;
/// the status line says it beside a saved pick of it; `zo models` says it on
/// the row.
pub const ANTIGRAVITY_UNLISTED: &str = "이 계정의 Antigravity 목록에 없음";

/// `Antigravity 목록에 없는 이름 — gemini-3.1-pro로 보냄`: a saved Gemini pick the
/// login's registry serves under another release's name (t-71998). The pick
/// still goes, to that release; a new pick is made by its name.
#[must_use]
pub fn antigravity_renamed(release: &str) -> String {
    format!("Antigravity 목록에 없는 이름 — {release}로 보냄")
}

/// `Antigravity 목록 확인 못 함 · 10-23 05:10 목록`: the login's registry could
/// not be read, and the list read at that local clock decides (t-71998);
/// `… · 출하 목록` when none was ever read and the shipped catalog decides.
#[must_use]
pub fn antigravity_unconfirmed(read_at: Option<&str>) -> String {
    match read_at {
        Some(when) => format!("Antigravity 목록 확인 못 함 · {when} 목록"),
        None => "Antigravity 목록 확인 못 함 · 출하 목록".to_string(),
    }
}
pub const ACTIVITY_WAITING: &str = "waiting";
pub const ACTIVITY_RECONNECTING: &str = "reconnecting";
pub const ACTIVITY_QUIET: &str = "quiet";
pub const ACTIVITY_REASONING_SILENTLY: &str = "reasoning silently";
/// The conversation is being compacted — the turn's own (t-68694) or a
/// `/compact` — and the summary is what the row waits on.
pub const ACTIVITY_COMPACTING: &str = "compacting";
pub const ACTIVITY_MODEL_TARGET: &str = "model";
pub const ACTIVITY_PHASE_STARTED: &str = "started";
/// The reason beside a call that never got its result — the turn was
/// cancelled, panicked, or was replayed without one. A row that says nothing
/// beside its ✘ read as the tool's own failure ("Failed to apply patch"
/// without a reason, 2026-09-07).
pub const TOOL_CALL_INTERRUPTED: &str = "interrupted before its result";

/// `… N more lines` — the lines of a cell the viewport did not draw: a created
/// file's tail in the transcript, or a live cell taller than the rows above
/// the composer (t-3063).
#[must_use]
pub fn more_lines(more: usize) -> String {
    format!("… {more} more lines")
}
/// `+2 lines` — the lines of a command's script after the first, which its
/// row in the `turns` view does not show.
#[must_use]
pub fn command_more_lines(more: usize) -> String {
    format!("+{more} {}", if more == 1 { "line" } else { "lines" })
}
/// After a command's first line that leaves a quote or a pipe open: the line
/// shown is not the whole command.
pub const COMMAND_CONTINUES: &str = " …";
/// The header of a message a peer agent sent with `SendMessage`.
pub const PEER_MESSAGE: &str = "Message";

/// `from <name>` — who sent a peer message, after the header's separator.
#[must_use]
pub fn peer_message_from(from: &str) -> String {
    format!("from {from}")
}

#[must_use]
pub fn current_tool(tool: &str, target: Option<&str>, elapsed: Duration) -> String {
    let elapsed = fmt_elapsed_compact(elapsed.as_secs());
    match target {
        Some(target) => format!("{tool} · {target} · {elapsed}"),
        None => format!("{tool} · {elapsed}"),
    }
}

#[must_use]
pub fn helper_wave(total: usize, running: usize) -> String {
    let done = total.saturating_sub(running);
    format!("agents {total} · running {running} · done {done}")
}

/// One helper's row: `label · model · 12 tool uses · 1m 20s · Read · src/a.rs
/// · "…its last output line"`. Every part after the label is optional and
/// simply absent when unknown — codex's `multi_agents.rs` rows name the
/// agent, its model and effort, and its last message the same way. The one
/// spelling for the status line under `Working`, the live row inside the
/// spawn cell and the `/agents` picker.
#[must_use]
pub fn helper(
    label: &str,
    model: Option<&str>,
    tool_calls: u64,
    elapsed: Duration,
    activity: &Activity,
    output_tail: Option<&str>,
) -> String {
    let mut parts: Vec<String> = vec![label.to_string()];
    if let Some(model) = model.map(str::trim).filter(|model| !model.is_empty()) {
        parts.push(model.to_string());
    }
    parts.push(core_types::helper_run::tool_uses(tool_calls));
    parts.push(fmt_elapsed_compact(elapsed.as_secs()));
    parts.push(activity.tool.clone());
    if let Some(target) = activity.target.as_deref() {
        parts.push(target.to_string());
    }
    if let Some(tail) = output_tail.map(str::trim).filter(|tail| !tail.is_empty()) {
        parts.push(format!("\"{tail}\""));
    }
    parts.join(core_types::helper_run::FACT_SEPARATOR)
}

/// Where a ledger worker runs: a CLI of its own in a window tab of its own.
pub const LEDGER_HELPER_WHERE: &str = "running in its own tab";

/// A ledger worker's row (t-69472): what its parent can know of it — the
/// helper, its model, how long it has run, and where its work is. Its tool
/// calls and its words are in its own tab, so the row counts and quotes none.
/// A last stop the ledger recorded ([`ledger_stop`]) stands right after the
/// helper: a row cut at a narrow pane's edge keeps it (review t-147804, 15).
#[must_use]
pub fn ledger_helper(label: &str, model: Option<&str>, elapsed: Duration, stop: Option<&str>) -> String {
    let mut parts: Vec<String> = vec![label.to_string()];
    parts.extend(stop.map(str::to_string));
    if let Some(model) = model.map(str::trim).filter(|model| !model.is_empty()) {
        parts.push(model.to_string());
    }
    parts.push(fmt_elapsed_compact(elapsed.as_secs()));
    parts.push(LEDGER_HELPER_WHERE.to_string());
    parts.join(core_types::helper_run::FACT_SEPARATOR)
}

/// A ledger worker's last stop (the manifest's `ledgerStop`) and how long
/// ago: `went quiet 3m 00s ago`. The stop stays after the worker moves
/// again, so the row says when, not that it is stopped (t-146919).
#[must_use]
pub fn ledger_stop(kind: &str, ago: Duration) -> String {
    let what = match kind {
        "went_quiet" => "went quiet",
        "turn_failed" => "turn failed",
        "resume_ceiling" => "automatic resumes used up",
        other => other,
    };
    format!("{what} {} ago", fmt_elapsed_compact(ago.as_secs()))
}

/// The word before the report file a finished helper's cell names (t-69472).
pub const SPAWN_REPORT: &str = "full report";

/// What a helper's row adds once it has been quiet past the bar outside any
/// tool call (t-11354): a doubt, and the one place to stop or message just
/// that helper.
#[must_use]
pub fn helper_may_be_stuck() -> String {
    format!("may be stuck — {} to stop or message it", super::agents::OPEN_KEY_LABEL)
}

/// A wait with no sign of the model reasoning, with its own clock; the words
/// are core's (`QuietStretch::words`).
#[must_use]
pub fn waiting_for_model(elapsed: Duration) -> String {
    format!(
        "{} {}",
        core_types::QuietStretch::Waiting.words().phrase,
        fmt_elapsed_compact(elapsed.as_secs())
    )
}

/// The stream is alive and the model is reasoning without visible output —
/// the status line's word for it, with its own clock; the words are core's.
#[must_use]
pub fn reasoning_silently(elapsed: Duration) -> String {
    format!(
        "{} · {}",
        core_types::QuietStretch::Reasoning.words().phrase,
        fmt_elapsed_compact(elapsed.as_secs())
    )
}

#[must_use]
pub fn reconnecting(attempt: u32, seconds_left: u64) -> String {
    format!("reconnecting · {}", reconnecting_fact(attempt, seconds_left))
}

/// The retry's standing, as the `target` of a `reconnecting` status fact.
#[must_use]
pub fn reconnecting_fact(attempt: u32, seconds_left: u64) -> String {
    if seconds_left > 0 {
        format!("attempt {attempt} in {seconds_left}s")
    } else {
        format!("attempt {attempt}")
    }
}

/// How long nothing has happened and what happened last — the body of the
/// `quiet` line.
#[must_use]
pub fn quiet_fact(elapsed: Duration, last: Option<&Activity>) -> String {
    let elapsed = fmt_elapsed_compact(elapsed.as_secs());
    match last {
        Some(last) => format!("{elapsed} · {}", last_activity(last)),
        None => elapsed,
    }
}

#[must_use]
pub fn quiet(elapsed: Duration, last: Option<&Activity>) -> String {
    format!("quiet {}", quiet_fact(elapsed, last))
}

#[must_use]
pub fn last_activity(last: &Activity) -> String {
    match last.target.as_deref() {
        Some(target) => format!("last: {} {target}", last.tool),
        None => format!("last: {}", last.tool),
    }
}

/* ---- PushNotification's one transcript line (t-2943) ---- */

/// Where a `PushNotification` went and what it said — the line the person
/// scrolling back reads to know the bell they heard was this one. Every road
/// has a word, though only the delivered two are ever drawn.
#[must_use]
pub fn push_notification_line(road: runtime::message_stream::NotificationRoad, body: &str) -> String {
    use runtime::message_stream::NotificationRoad;
    let went = match road {
        NotificationRoad::Window => "창에 알림",
        NotificationRoad::Terminal => "터미널 벨",
        NotificationRoad::SkippedAttended => "알림 생략 · 자리에 있음",
        NotificationRoad::SkippedNowhere => "알림 생략 · 보낼 곳 없음",
    };
    format!("{went} · {body}")
}

/* ---- a teammate pane's own lines (t-2513 §2.2) ---- */

/// The first line a teammate pane shows: who sent it and what kind of helper
/// it is. `{parent}` is the parent session id.
#[must_use]
pub fn teammate_banner(parent: Option<&str>, kind: &str) -> String {
    match parent {
        Some(parent) => format!("부모 {parent} 가 맡긴 일 · {kind}"),
        None => format!("부모가 맡긴 일 · {kind}"),
    }
}

/// After a turn: the answer went up, and the pane waits for the parent's
/// next word. A person at the keyboard may close it.
/// The idle teammate's line — who it waits for and the way out by hand. The
/// coordinator's own way out is `StopAgent`; the line fits a sixty-column
/// pane, so it does not say so. The segments are split on ` · ` (the e2es
/// wait for the first one).
pub const TEAMMATE_IDLE: &str = "오케스트레이션 코디네이터 대기 중 · Esc 두 번이면 닫기";
/// A line a person typed into an idle teammate pane: the parent drives it.
pub const TEAMMATE_PARENT_DRIVES: &str = "이 판은 부모가 몬다 · 부모의 SendMessage 로 다음 턴이 열린다";
/// The parent's next word arrived and opens turn `n`.
#[must_use]
pub fn teammate_next_turn(turn: u32) -> String {
    format!("부모의 다음 지시 · 턴 {turn}")
}
/// The last line a teammate pane leaves on screen.
///
/// The pane STAYS after the process exits — the window keeps a closed pane's
/// scrollback — so this is the sentence somebody scrolling back reads to know
/// the child did not die: it finished and handed its answers up.
pub const TEAMMATE_CLOSING: &str = "끝 · 부모에게 돌려줌";
/// Why the pane is leaving, one line per reason.
#[must_use]
pub fn teammate_closing_reason(reason: runtime::subagent_panes::CloseReason) -> &'static str {
    use runtime::subagent_panes::CloseReason;
    match reason {
        CloseReason::ParentLost => "부모 채널이 사라져 닫는다",
        CloseReason::IdleBudget => "유휴 상한이 지나 닫는다",
        CloseReason::ClosedByParent => "부모가 닫았다",
        CloseReason::UserExit => "사람이 닫았다",
        CloseReason::LaneDone | CloseReason::Delivered => "답이 부모에게 닿아 닫는다",
    }
}
/// The parent released this pane with its answer in hand, and a person has
/// pressed a key here — so it stays for them (t-11753). Esc twice still closes
/// it, and the idle budget still does.
pub const TEAMMATE_KEPT_FOR_PERSON: &str = "답은 부모에게 닿았다 · 여기서 손을 대서 판을 남긴다";
/// A pane that was cut after its parent gave up waiting for it (t-19898): a
/// tmux that answered too late, a window that was busy. Nobody waits for this
/// helper's answer, so it starts no work and leaves — and this is the line a
/// person who finds the pane reads, before the process ends.
pub const TEAMMATE_SPLIT_GIVEN_UP: &str = "부모가 이 판 열기를 포기했다 · 일하지 않고 닫는다";

/* ---- a background command's completion cell (t-3177) ---- */

/// The one dim word after the command in a background bash's `Ran` header —
/// the only glyphs that tell its completion cell from the cell the same
/// command draws in the foreground. Everything else (verb, bullet colour,
/// output preview, elision) is the foreground formatter's.
pub const COMMAND_BACKGROUND: &str = "· background";

/// The row a diff draws where it skips the unchanged lines between two hunks.
#[must_use]
pub fn unchanged_lines(count: usize) -> String {
    if count == 1 { "⋯ 1 unchanged line".to_string() } else { format!("⋯ {count} unchanged lines") }
}

/// A tool row's verb (t-48216): `✓ Read src/app.py      12 lines`.
pub const TOOL_READ: &str = "Read";
pub const TOOL_SEARCH: &str = "Search";
pub const TOOL_LIST: &str = "List";
pub const TOOL_RUN: &str = "Run";
pub const TOOL_EDIT: &str = "Edit";
pub const TOOL_CREATE: &str = "Create";
pub const TOOL_DELETE: &str = "Delete";
pub const TOOL_CHECK: &str = "Check";
pub const TOOL_FETCH: &str = "Fetch";
pub const TOOL_SPAWN: &str = "Spawn";
/// Where a web search looks, in the place a file search names its path:
/// `✓ Search rust async on the web`.
pub const THE_WEB: &str = "the web";
/// What an image item of an MCP tool's result stands as among its text
/// items, under the call's row (t-51389).
pub const MCP_IMAGE_ITEM: &str = "[image]";
/// What any other item that is not text stands as there — a resource, a link.
pub const MCP_RESOURCE_ITEM: &str = "[resource]";
/// The role word of a delegation that runs on the helper model the person
/// chose for the session (`helperModel`, the `/model` menu's Sidekick).
pub const ROLE_SIDEKICK: &str = "sidekick";
/// The role word of the advisor model (`advisorModel`, the `/model` menu's
/// Advisor) on the line a turn ends on.
pub const ROLE_ADVISOR: &str = "advisor";
/// What an `Advisor` call's row says while the advisor model reads.
pub const ADVISOR_READING: &str = "reading the conversation";

/// A model as a role row names it: the model, then the effort its requests
/// carry when one was chosen (`claude-sonnet-5 low`).
#[must_use]
pub fn model_with_effort(model: &str, effort: Option<&str>) -> String {
    match effort.map(str::trim).filter(|effort| !effort.is_empty()) {
        Some(effort) => format!("{model} {effort}"),
        None => model.to_string(),
    }
}

/// `sidekick claude-sonnet-5 low` — who implemented, as a step names it.
#[must_use]
pub fn sidekick(model: &str, effort: Option<&str>) -> String {
    format!("{ROLE_SIDEKICK} {}", model_with_effort(model, effort))
}
/// A check row's result: the command exited 0 after the turn's last edit.
pub const CHECK_PASSED: &str = "passed after the last edit";
/// How a finished tool row's call ended.
/// `/copy` with no finished answer yet.
pub const COPY_NOTHING: &str = "nothing to copy yet — /copy takes the last finished answer";
/// `/copy` when neither the system clipboard nor a terminal took it.
pub const COPY_FAILED: &str = "could not reach the clipboard";

/// `/copy`'s confirmation: how much of the answer went.
#[must_use]
pub fn copied_answer(rows: usize) -> String {
    format!("copied the last answer ({})", line_count(rows))
}

/// `/copy` in a remote session. OSC 52 gets no answer, so this claims only
/// that the answer was sent.
#[must_use]
pub fn sent_answer(rows: usize) -> String {
    format!(
        "sent the last answer ({}) to your terminal — if a paste does not bring it, the terminal blocks clipboard writes (OSC 52)",
        line_count(rows)
    )
}

pub const TOOL_DONE: &str = "✓";
pub const TOOL_FAILED: &str = "✗";
/// A tool row's result when the call did not run or did not succeed.
pub const TOOL_DECLINED_RESULT: &str = "declined";
pub const TOOL_NOT_RUN_RESULT: &str = "not run";
pub const TOOL_INTERRUPTED_RESULT: &str = "interrupted";
pub const TOOL_FAILED_RESULT: &str = "failed";
/// Tag appended in a folded cell when an earlier failed attempt succeeded on retry.
pub const TOOL_RETRIED_RESULT: &str = "retried";

/// A tool row's result: how many lines the call read or printed.
#[must_use]
pub fn line_count(count: usize) -> String {
    if count == 1 { "1 line".to_string() } else { format!("{count} lines") }
}

/// A tool row's result when the output was cut before it reached zo.
#[must_use]
pub fn lines_at_least(count: usize) -> String {
    format!("{count}+ lines")
}

#[must_use]
pub fn match_count(count: usize) -> String {
    match count {
        0 => "no matches".to_string(),
        1 => "1 match".to_string(),
        _ => format!("{count} matches"),
    }
}

#[must_use]
pub fn entry_count(count: usize) -> String {
    match count {
        1 => "1 entry".to_string(),
        _ => format!("{count} entries"),
    }
}

#[must_use]
pub fn exit_code(code: i32) -> String {
    format!("exit {code}")
}

/// A permission card's risk line: `High risk`.
#[must_use]
pub fn risk(level: &str) -> String {
    format!("{level} risk")
}

/// A search's words — a pattern the model wrote, a question it asked the
/// web — as a call's argument carries them: in quotation marks, so the row
/// does not read as zo saying them. A path and a command are not quoted: they
/// are names, and the row's own words around them already say which.
#[must_use]
pub fn quoted(text: &str) -> String {
    format!("\"{text}\"")
}

/// An address as a row shows it: without its scheme (`https://`), which says
/// nothing a row needs.
#[must_use]
pub fn address_shown(url: &str) -> &str {
    url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url)
}

/// An MCP tool's name as a row says it: `mcp__almanac__read_webpage` is the
/// tool `read_webpage` of the server `almanac`, `almanac · read_webpage`. The
/// first `__` after the prefix splits them; a name that is not in that shape
/// stays as it is.
#[must_use]
pub fn mcp_name_shown(name: &str) -> String {
    match name.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")) {
        Some((server, tool)) if !server.is_empty() && !tool.is_empty() => format!("{server} · {tool}"),
        _ => name.to_string(),
    }
}

/// A result's size as a row says it: `812 B`, `3.1 KB`, `1.2 MB`.
#[must_use]
pub fn size_shown(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    #[allow(clippy::cast_precision_loss)]
    let kb = bytes as f64 / KB;
    if kb < KB { format!("{kb:.1} KB") } else { format!("{:.1} MB", kb / KB) }
}

/* ---- `/plan` (t-95970) ---- */

/// `/plan` in the command popup.
pub const PLAN_COMMAND_DESCRIPTION: &str = "approve the plan (off) or go back to plan mode (on)";
/// `/plan off` left plan mode: the plan is approved and writes are back.
pub const PLAN_OFF: &str = "Plan mode off · plan approved · permissions → workspace-write";
/// `/plan on` entered plan mode.
pub const PLAN_ON: &str = "Plan mode on · read-only until /plan off approves a plan";
/// `/plan off` outside plan mode.
pub const PLAN_ALREADY_OFF: &str = "Plan mode is already off";
/// `/plan on` inside plan mode.
pub const PLAN_ALREADY_ON: &str = "Plan mode is already on · /plan off approves the plan";
/// Bare `/plan`, or a word it does not know.
pub const PLAN_USAGE: &str = "plan: /plan off approves the plan and restores workspace-write · /plan on enters plan mode (read-only)";

/* ---- `/resume` reading a saved conversation (t-95970) ---- */

/// The status line while a saved conversation opens, before the reader's
/// first step.
pub const OPENING_SAVED_CONVERSATION: &str = "Opening saved conversation · Esc to cancel";

/// The same line once the reader reports a step: how much of the file is
/// read, in MiB with one decimal, and the share of it.
#[must_use]
pub fn opening_progress(read: u64, total: u64) -> String {
    let percent = if total == 0 { 100 } else { read.min(total).saturating_mul(100) / total };
    format!(
        "Opening saved conversation · {} of {} MiB ({percent}%) · Esc to cancel",
        tenths_of_mib(read),
        tenths_of_mib(total)
    )
}

/// `bytes` as MiB with one decimal, rounded down: `1.5`.
fn tenths_of_mib(bytes: u64) -> String {
    let tenths = bytes.saturating_mul(10) / (1024 * 1024);
    format!("{}.{}", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod opening_tests {
    use super::{address_shown, mcp_name_shown, opening_progress, quoted, size_shown};

    #[test]
    fn the_opening_line_says_how_much_is_read_in_mib_and_percent() {
        assert_eq!(
            opening_progress(3 * 1024 * 1024 / 2, 6 * 1024 * 1024),
            "Opening saved conversation · 1.5 of 6.0 MiB (25%) · Esc to cancel"
        );
        assert_eq!(opening_progress(0, 0), "Opening saved conversation · 0.0 of 0.0 MiB (100%) · Esc to cancel");
        assert_eq!(opening_progress(9, 4), "Opening saved conversation · 0.0 of 0.0 MiB (100%) · Esc to cancel");
    }

    #[test]
    fn an_mcp_tool_is_its_server_and_its_name_and_an_address_loses_its_scheme() {
        assert_eq!(mcp_name_shown("mcp__almanac__read_webpage"), "almanac · read_webpage");
        assert_eq!(mcp_name_shown("mcp__a__b__c"), "a · b__c", "only the first `__` splits");
        for plain in ["Sleep", "mcp__", "mcp__server", "mcp____tool", "mcp__server__"] {
            assert_eq!(mcp_name_shown(plain), plain);
        }
        assert_eq!(address_shown("https://huggingface.co/api/x"), "huggingface.co/api/x");
        assert_eq!(address_shown("http://a.test"), "a.test");
        assert_eq!(address_shown("a.test/x"), "a.test/x");
        assert_eq!(quoted("a b"), "\"a b\"");
    }

    #[test]
    fn a_size_is_said_in_the_unit_that_fits() {
        assert_eq!(size_shown(0), "0 B");
        assert_eq!(size_shown(812), "812 B");
        assert_eq!(size_shown(1024), "1.0 KB");
        assert_eq!(size_shown(3174), "3.1 KB");
        assert_eq!(size_shown(1_572_864), "1.5 MB");
    }
}

#[cfg(test)]
mod route_fact_tests {
    use super::route_fact;

    #[test]
    fn route_fact_labels_effort_and_keeps_the_step_reason_verbatim() {
        assert_eq!(
            route_fact("step", None, "high", "stuck_check_red"),
            "step · effort high · stuck_check_red"
        );
        assert_eq!(
            route_fact("jev", Some("opus"), "max", "stuck_check_red"),
            "jev · opus · effort max · stuck_check_red"
        );
    }
}
