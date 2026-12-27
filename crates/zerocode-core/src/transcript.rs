//! Reading what a conversation last said, out of the files the vendors write.
//!
//! Two consumers, one reader. The vault reads a transcript's HEAD to preview a
//! past session; the board reads a live transcript's TAIL to put the agent's
//! last words on its card. Both are the same job — JSONL lines whose `content`
//! is a string for one vendor and an array of typed parts for another — so the
//! extraction lives here once, and the two surfaces cannot learn to read the
//! same file differently.
//!
//! The board's half copies Orca's measured flow (out/main/index.js:9842-9859):
//! a `Stop` hook carries `last_assistant_message` directly, or names a
//! `transcript_path` whose tail holds the answer, or carries neither — and
//! that last case CLEARS the card's line rather than leaving the previous
//! turn's answer under a new turn's prompt. The prompt itself arrives on
//! `UserPromptSubmit` as a payload field (`prompt`) and needs no file at all.
//!
//! Everything here is read-only and bounded, for the vault's reason: these
//! are the vendors' files, records of somebody's work, and a reader that
//! could be made to slurp a 2 GB file into memory is a reader that takes the
//! window down with it.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// How long a title or preview line is kept.
pub const SUMMARY_CHARS: usize = 240;

/// How much of a transcript's tail is searched for the last assistant turn.
///
/// Orca scans backwards in 64 KiB chunks up to 4 MiB (out/main/index.js:9092).
/// One bounded read of the last 256 KiB finds the same answer in practice —
/// an assistant turn further back than that is buried under a quarter
/// megabyte of newer lines, and the honest answer for a tail that holds no
/// assistant text is nothing, not a deeper dig.
pub const MAX_TAIL_BYTES: u64 = 256 * 1024;

/// The label zo puts on reasoning it carries into a later turn as a text
/// block — its "reasoning passport" (`api::REASONING_PASSPORT_LABEL` in
/// zo-ide; spelled once more here because this crate cannot depend on zo).
/// The label is the model's to read, never the
/// person's: a text block that starts with it is reasoning, and the page shows
/// it as such (2026-09-08: the agent tab printed `[earlier reasoning] **…**`
/// as prose).
pub const REASONING_PASSPORT_LABEL: &str = "[earlier reasoning]";

/// The reasoning a part carries, if it is reasoning at all: a `thinking`
/// block's thought (Claude Code and zo both write one), or a text block that
/// wears the passport label (the label taken off).
fn reasoning_text(part: &serde_json::Value) -> Option<String> {
    let kind = part.get("type").and_then(serde_json::Value::as_str)?;
    let text = match kind {
        "thinking" => part.get("thinking").and_then(serde_json::Value::as_str)?,
        "text" => {
            let text = part.get("text").and_then(serde_json::Value::as_str)?;
            text.trim_start().strip_prefix(REASONING_PASSPORT_LABEL)?
        }
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// How every steer zo stores opens: the first words of its
/// `STEERING_PREAMBLE` (`runtime::conversation` in zo-ide; spelled once more
/// here because this crate cannot depend on zo), the line zo puts ahead of
/// words the person sent while a turn ran. The line is the model's to read,
/// never the person's (2026-11-08: the conversation page drew it in the
/// person's bubble, after their words).
pub const STEERING_FRAME_HEAD: &str = "[User steering — ";

/// The person's words in a text block zo stored as steers — each
/// `<preamble line>\n<words>`, several joined by a blank line — with every
/// preamble line taken off, or `None` when the block does not open with one.
/// The head and the line's closing `]` are matched, not the whole sentence,
/// as zo's own replay does (`plain_session::steered_words`), so a steer stored
/// before the sentence last changed reads back too. A block that held only
/// frames gives no words.
fn steered_words(text: &str) -> Option<String> {
    let next_frame = format!("\n\n{STEERING_FRAME_HEAD}");
    let mut steers = Vec::new();
    let mut framed = false;
    let mut rest = text.trim_start();
    while let Some(frame) = rest.strip_prefix(STEERING_FRAME_HEAD) {
        let (preamble, said) = frame.split_once('\n').unwrap_or((frame, ""));
        if !preamble.trim_end().ends_with(']') {
            break;
        }
        framed = true;
        let (words, after) = said
            .find(&next_frame)
            .map_or((said, ""), |at| (&said[..at], &said[at + 2..]));
        if !words.trim().is_empty() {
            steers.push(words.trim());
        }
        rest = after;
    }
    framed.then(|| steers.join("\n\n"))
}

/// The words out of a `content` value, whatever shape it came in.
///
/// A string for one vendor, an array of typed parts for another, and inside the
/// array either `text` or `content`. Nothing here guesses at a tool result — a
/// part with no text contributes nothing rather than a `[object Object]`.
pub fn message_text(content: Option<&serde_json::Value>) -> Option<String> {
    let content = content?;
    if let Some(text) = content.as_str() {
        let trimmed = text.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    let parts = content.as_array()?;
    let mut out = String::new();
    for part in parts {
        let text = part
            .get("text")
            .and_then(|v| v.as_str())
            .or_else(|| part.get("content").and_then(|v| v.as_str()));
        if let Some(text) = text {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(text.trim());
        }
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// One line, whitespace collapsed, cut on a word break.
///
/// The same rule a task title uses ([`crate::task::WorktreeTask`]) because a
/// session and a dispatched task are the same thing to a reader, so they must
/// not be summarized two different ways.
pub fn clamp(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= SUMMARY_CHARS {
        return collapsed;
    }
    let cut: String = collapsed.chars().take(SUMMARY_CHARS).collect();
    let at = cut.rfind(' ').unwrap_or(cut.len());
    format!("{}…", cut[..at].trim_end())
}

/// The assistant's words out of one transcript line, or nothing.
///
/// The shapes are the ones the vault's parsers already read from real files:
/// claude writes `{type:"assistant", message:{role, content:[{text}]}}`, and
/// the flatter vendors put `role`/`content` at the top. A line that is not an
/// assistant turn — a user turn, a tool result, a summary record — answers
/// nothing, so the backwards scan keeps walking.
fn assistant_line_text(line: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let record = value.as_object()?;
    if is_antigravity_planner(&value) {
        return message_text(record.get("content"));
    }
    let message = record.get("message").and_then(|v| v.as_object());
    let role = record
        .get("role")
        .and_then(|v| v.as_str())
        .or_else(|| message?.get("role")?.as_str())
        .or_else(|| {
            (record.get("type").and_then(|v| v.as_str()) == Some("assistant"))
                .then_some("assistant")
        });
    if role != Some("assistant") {
        return None;
    }
    let content = message
        .and_then(|m| m.get("content"))
        .or_else(|| record.get("content"));
    message_text(content)
}

/// The bounded tail of the file at `path`, as whole lines.
///
/// One read serves every question asked of a transcript's END — the last
/// assistant turn for a card, whether a Codex rollout stops inside a turn for
/// a wake — so the two cannot learn to read the same file differently. When
/// the read starts mid-file its first line is somebody's half — dropped, not
/// parsed: half a JSON line is not a JSON line, and the half that decodes by
/// luck would be read as a record nobody wrote.
struct Tail {
    text: String,
    /// Whether the file went on above the window: this is a tail, not the
    /// whole file.
    cut: bool,
}

impl Tail {
    fn read(path: &Path) -> Option<Self> {
        Self::read_within(path, MAX_TAIL_BYTES)
    }

    /// The last `window` bytes, for a question that has to look further
    /// back than a card's line does ([`last_naming_prompt`]).
    fn read_within(path: &Path, window: u64) -> Option<Self> {
        let mut file = std::fs::File::open(path).ok()?;
        let size = file.metadata().ok()?.len();
        if size == 0 {
            return None;
        }
        let start = size.saturating_sub(window);
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut bytes = Vec::new();
        file.take(window).read_to_end(&mut bytes).ok()?;
        Some(Self {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            cut: start > 0,
        })
    }

    /// The whole lines in the window, oldest first.
    fn lines(&self) -> impl DoubleEndedIterator<Item = &str> {
        let mut lines = self.text.lines();
        if self.cut {
            lines.next();
        }
        lines
    }
}

/// The whole lines in the bounded tail of the file at `path`, oldest first.
///
/// The same `Tail` every other question about a transcript's END is asked
/// of, handed out as lines for a reader in another crate — the quota-wall
/// marker table, which reads a Codex rollout's last turn edge and a Claude
/// transcript's last record. `None` is a file that cannot be read or is
/// empty, never an empty tail of a file that exists.
pub fn tail_lines(path: &Path) -> Option<Vec<String>> {
    let tail = Tail::read(path)?;
    Some(tail.lines().map(str::to_string).collect())
}

/// How far back from a transcript's end [`newest_line_holding`] reads.
pub const LOOK_BACK_BYTES: u64 = 32 * 1024 * 1024;

/// The newest whole line of the file at `path` that holds `needle`, read
/// backwards from the end in [`MAX_TAIL_BYTES`] steps, never further than
/// `cap` bytes back — `None` when no such line stands that near the end, or
/// the file cannot be read.
///
/// For a record a transcript writes once per turn rather than on every line:
/// Codex stamps a turn's effort in the `turn_context` that opens it, and a
/// long turn's tool output pushes that line out of the bounded tail (this
/// machine's rollouts on 2026-11-08: 1.8–2.3 MiB from the end, past the
/// 256 KiB tail, so the effort chip read nothing and said 「기본」).
#[must_use]
pub fn newest_line_holding(path: &Path, needle: &str, cap: u64) -> Option<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let floor = len.saturating_sub(cap);
    let mut end = len;
    // The front of the chunk read last: a line that may go on in the chunk
    // before it, so it is joined to that chunk rather than judged half read.
    let mut carry: Vec<u8> = Vec::new();
    while end > floor {
        let start = end.saturating_sub(MAX_TAIL_BYTES).max(floor);
        let mut chunk = vec![0; usize::try_from(end - start).ok()?];
        file.seek(SeekFrom::Start(start)).ok()?;
        file.read_exact(&mut chunk).ok()?;
        chunk.extend_from_slice(&carry);
        let whole = if start == 0 {
            &chunk[..]
        } else {
            // Everything after the first newline is whole lines; what is
            // before it is carried into the next, earlier read.
            let Some(cut) = chunk.iter().position(|byte| *byte == b'\n') else {
                carry = chunk;
                end = start;
                continue;
            };
            carry = chunk[..cut].to_vec();
            &chunk[cut + 1..]
        };
        let found = String::from_utf8_lossy(whole)
            .lines()
            .rev()
            .find(|line| line.contains(needle))
            .map(str::to_string);
        if found.is_some() {
            return found;
        }
        end = start;
    }
    None
}

/// What Claude Code writes on the line that hands a compacted conversation its
/// own summary, exactly as it writes it (this machine's transcripts, 2.1.3xx).
pub const COMPACT_SUMMARY_MARK: &str = "\"isCompactSummary\":true";

/// How much of a compaction summary a handover carries, in characters — about
/// a thousand tokens, paid once by the agent that takes the work over.
pub const COMPACT_SUMMARY_MAX_CHARS: usize = 4_000;

/// The sections of Claude Code's compaction summary a handover keeps: what was
/// asked, what went wrong and how it was fixed, how problems were worked
/// through, and what stands next. The rest — key concepts, files with their
/// code, every message the person wrote — is long, and the repository and the
/// transcript already hold it. On 2026-11-12 one summary here ran 26,419
/// characters, most of them code.
const COMPACT_SUMMARY_KEEPS: [&str; 6] = [
    "Primary Request and Intent",
    "Errors and fixes",
    "Problem Solving",
    "Pending Tasks",
    "Current Work",
    "Optional Next Step",
];

/// The summary's other numbered sections. Only a heading named here or in
/// [`COMPACT_SUMMARY_KEEPS`] starts a section: a summary's own numbered lists
/// sit at the line's start too (`1. When job finishes: …` inside Pending
/// Tasks, on this machine), and reading one as a heading would end the section
/// it belongs to.
const COMPACT_SUMMARY_DROPS: [&str; 3] = [
    "Key Technical Concepts",
    "Files and Code Sections",
    "All user messages",
];

/// The kept sections of the compaction summary on one transcript line, or
/// `None` when the line is not a compaction summary.
///
/// A summary whose numbered headings this does not recognise (another CLI
/// version's shape) is kept whole up to the cap rather than dropped: a summary
/// cut short still says more than none. Credential values are masked
/// ([`crate::credential::mask_values`]) — the agent that reads this is often
/// another provider's model.
#[must_use]
pub fn compact_summary_text(line: &str) -> Option<String> {
    let row: serde_json::Value = serde_json::from_str(line).ok()?;
    if row.get("type").and_then(serde_json::Value::as_str) != Some("user")
        || row
            .get("isCompactSummary")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
    {
        return None;
    }
    let content = row.get("message")?.get("content")?;
    let text = match content {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let kept = kept_summary_sections(&text);
    let chosen = if kept.trim().is_empty() { text } else { kept };
    let masked = crate::credential::mask_values(chosen.trim());
    if masked.is_empty() {
        return None;
    }
    Some(match masked.char_indices().nth(COMPACT_SUMMARY_MAX_CHARS) {
        Some((cut, _)) => format!("{}…", &masked[..cut]),
        None => masked,
    })
}

/// The sections of `text` named in [`COMPACT_SUMMARY_KEEPS`], each from its
/// numbered heading (`4. Errors and fixes:`) to the next known heading, in the
/// order the summary has them. Empty when no kept heading is recognised.
fn kept_summary_sections(text: &str) -> String {
    let named =
        |title: &str, names: &[&str]| names.iter().any(|name| name.eq_ignore_ascii_case(title));
    let heading = |line: &str| -> Option<bool> {
        let rest = line.trim_start();
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        let after = rest[digits..].strip_prefix(". ")?;
        let (title, _) = after.split_once(':')?;
        let title = title.trim();
        if digits == 0 {
            return None;
        }
        if named(title, &COMPACT_SUMMARY_KEEPS) {
            Some(true)
        } else if named(title, &COMPACT_SUMMARY_DROPS) {
            Some(false)
        } else {
            None
        }
    };
    let mut kept = String::new();
    let mut keeping = false;
    for line in text.lines() {
        if let Some(keep) = heading(line) {
            keeping = keep;
        }
        if keeping {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept
}

/// The kept sections of the newest compaction summary in the transcript at
/// `path` ([`compact_summary_text`]), looking no further back than
/// [`LOOK_BACK_BYTES`] — `None` when the conversation was never compacted that
/// near its end, or by a CLI that writes no such line.
#[must_use]
pub fn latest_compact_summary(path: &Path) -> Option<String> {
    newest_line_holding(path, COMPACT_SUMMARY_MARK, LOOK_BACK_BYTES)
        .and_then(|line| compact_summary_text(&line))
}

/// The last assistant turn in the transcript at `path`, clamped for a card.
///
/// A bounded read of the file's tail, scanned backwards line by line.
pub fn last_assistant_message(path: &Path) -> Option<String> {
    last_assistant_words(path).map(|said| clamp(&said))
}

/// [`last_assistant_message`], whole: the words as the transcript holds
/// them, paragraphs and all — for a reader of what the answer says rather
/// than a card's line (the completion claim seat, t-11349).
#[must_use]
pub fn last_assistant_words(path: &Path) -> Option<String> {
    let tail = Tail::read(path)?;
    tail.lines()
        .rev()
        .find_map(|line| assistant_line_text(line.trim()))
}

/// Codex's own words for the two edges of a turn, as its rollout records them:
/// `{type:"event_msg", payload:{type:…}}`. Measured against
/// `codex-runtime-home/home/sessions/**/rollout-*.jsonl` (243 files, every one
/// carrying at least one edge; an Esc lands as `turn_aborted` with
/// `reason:"interrupted"`), and the same three names sit in the codex binary's
/// string table.
const CODEX_TURN_OPENED: &str = "task_started";
const CODEX_TURN_CLOSED: [&str; 2] = ["task_complete", "turn_aborted"];

/// Whether the Codex rollout at `path` stops inside a turn.
///
/// The hook is a poor witness for a Codex pane's turn: a pane that went
/// `idle` (this window's own "agent left" observation) keeps that word while
/// the rollout goes on recording tool calls, and Codex's `Stop` hook fires
/// 5 ms–3 s BEFORE `task_complete` reaches the file. The rollout is the one
/// witness that outlives the process, so a wake asks it: `Some(true)` when the
/// newest turn edge in the tail is `task_started`, `Some(false)` when it is
/// `task_complete` or `turn_aborted`, `None` when there is no file to ask.
///
/// A window that holds no edge at all is decided by whether it is the whole
/// file. A finished turn closes within a few KiB of its last words (≤18 KiB
/// after `task_complete`, across those 243 rollouts), so a full window of
/// items with no edge is the middle of a turn longer than the window — while a
/// whole file with no edge is a session in which no turn ever began.
pub fn codex_turn_open(path: &Path) -> Option<bool> {
    let tail = Tail::read(path)?;
    for line in tail.lines().rev() {
        match codex_turn_edge(line.trim()) {
            Some(TurnEdge::Opened) => return Some(true),
            Some(TurnEdge::Closed) => return Some(false),
            None => {}
        }
    }
    Some(tail.cut)
}

enum TurnEdge {
    Opened,
    Closed,
}

/// The turn edge one rollout line records, if it records one.
///
/// Decided on the parsed record's `type` fields, never on the bytes: a tool
/// output that happens to quote `"task_complete"` is a string inside an item,
/// not an edge. The substring test before the parse only spares the parse for
/// the items and token counts that make up most of a rollout.
fn codex_turn_edge(line: &str) -> Option<TurnEdge> {
    if !line.contains("event_msg") {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    if value.get("type").and_then(|v| v.as_str()) != Some("event_msg") {
        return None;
    }
    let kind = value.get("payload")?.get("type")?.as_str()?;
    if kind == CODEX_TURN_OPENED {
        Some(TurnEdge::Opened)
    } else if CODEX_TURN_CLOSED.contains(&kind) {
        Some(TurnEdge::Closed)
    } else {
        None
    }
}

/// The envelopes a CLI wraps around a turn that nobody typed.
///
/// A harness resuming an agent, a scheduled wake-up landing, a slash command
/// expanding — each of those arrives at the hook as a `prompt`, because from
/// the CLI's side it IS this turn's input. It is not what a person said, and a
/// row that names an agent after `<task-notification>` has told the reader
/// nothing except that this window shows its own plumbing.
///
/// A closed list rather than "anything in angle brackets": somebody pasting
/// `<div>` into a prompt meant to paste `<div>`.
const MACHINE_ENVELOPES: [&str; 13] = [
    "task-notification",
    "system-reminder",
    "local-command-caveat",
    "command-name",
    "command-message",
    "command-args",
    "command-contents",
    // What a local slash command printed, replayed into the next turn. The
    // session-title road already skips it (`claude_session_title`); a row that
    // names an agent after it would be reading the same machinery aloud.
    "local-command-stdout",
    "user-prompt-submit-hook",
    // What Codex writes into a rollout under the user's role, in its own
    // voice (measured on 2026-11-11, the user-role records of 60 rollouts on
    // one machine: the folder and date of the turn in 56 of them, the plugins
    // it suggests in 20, a turn it cut short and a page it opened in one
    // each). A session card previewed them as what the person said.
    "environment_context",
    "recommended_plugins",
    "turn_aborted",
    "external_codex_apps_open_page",
];

/// The envelope that carries a slash command's arguments: the one a person
/// wrote the words of.
const COMMAND_ARGUMENTS_ENVELOPE: &str = "command-args";

/// Drops the leading machine envelopes and returns what a person actually
/// typed after them, which is often nothing.
fn past_the_envelopes(prompt: &str) -> &str {
    let mut rest = prompt.trim_start();
    // Bounded rather than `loop`: a payload is outside this program's control,
    // and the real ones carry two or three of these at most.
    for _ in 0..8 {
        let Some(tag) = MACHINE_ENVELOPES
            .iter()
            .find(|tag| rest.starts_with(&format!("<{tag}>")))
        else {
            return rest;
        };
        let close = format!("</{tag}>");
        // An unclosed envelope swallows the rest of the text — there is no
        // person's sentence to find after a tag that never ends.
        let Some(at) = rest.find(&close) else {
            return "";
        };
        rest = rest[at + close.len()..].trim_start();
    }
    rest
}

/// Extracts the person's request from an Antigravity `USER_INPUT` step's
/// `content`, stripping XML metadata blocks (`<ADDITIONAL_METADATA>`,
/// `<USER_SETTINGS_CHANGE>`, etc.) outside `<USER_REQUEST>…</USER_REQUEST>`.
/// Content with no wrapper is returned trimmed as-is.
#[must_use]
pub fn user_request_in(content: &str) -> &str {
    content
        .split_once("<USER_REQUEST>")
        .and_then(|(_, rest)| rest.split_once("</USER_REQUEST>"))
        .map(|(inner, _)| inner)
        .unwrap_or(content)
        .trim()
}

/// The frame a CLI writes around a block the person pasted:
/// `<pasted_content id="…">` before it and `</pasted_content id="…">` after.
const PASTED_FRAMES: [&str; 2] = ["<pasted_content", "</pasted_content"];

/// `text` without the frames a CLI wrote around what was pasted into it —
/// what was pasted stays, the frame tags go (t-10993).
///
/// A title that shows the frame shows this window's plumbing instead of the
/// words: a finished worker's sidebar row read `<pasted_content id="8a76">
/// You are a worke…`. The one reading of that frame — the card prompt, a
/// restart's remembered prompt, a stored session's title and the pointer
/// replay all ask here. A frame that never closes swallows the rest, as an
/// unclosed envelope does (`past_the_envelopes`). Text with no frame is
/// handed back as it is.
#[must_use]
pub fn without_pasted_frames(text: &str) -> std::borrow::Cow<'_, str> {
    let next_frame = |rest: &str| PASTED_FRAMES.iter().filter_map(|tag| rest.find(tag)).min();
    let Some(mut at) = next_frame(text) else {
        return std::borrow::Cow::Borrowed(text);
    };
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        kept.push_str(&rest[..at]);
        let Some(end) = rest[at..].find('>') else {
            return std::borrow::Cow::Owned(kept);
        };
        rest = &rest[at + end + 1..];
        match next_frame(rest) {
            Some(found) => at = found,
            None => break,
        }
    }
    kept.push_str(rest);
    std::borrow::Cow::Owned(kept)
}

/// The words of a prompt that are the task's own (t-14869): the frame a CLI
/// puts around a pasted block dropped ([`without_pasted_frames`]), and — in a
/// worker's prompt — only what follows the window's briefing
/// ([`crate::orchestration::BRIEFING_HANDS_OVER`]), whose words are the same
/// in every prompt.
pub(crate) fn task_words(prompt: &str) -> String {
    let unframed = without_pasted_frames(prompt);
    unframed
        .split_once(crate::orchestration::BRIEFING_HANDS_OVER)
        .map_or_else(|| unframed.to_string(), |(_, task)| task.to_string())
}

/// The prompt a `UserPromptSubmit` hook payload carries, clamped for a card.
///
/// The frames around a pasted block ([`without_pasted_frames`]) and the
/// machine envelopes are dropped first (see `MACHINE_ENVELOPES`), so a card
/// shows the sentence a person typed under the scaffolding rather than the
/// scaffolding — and shows nothing at all when the whole turn was machinery.
pub fn prompt_in_payload(payload: &str) -> Option<String> {
    prompt_in_parsed(&crate::payload::HookPayload::of(payload))
}

/// [`prompt_in_payload`], for a caller that already paid the parse.
#[must_use]
pub fn prompt_in_parsed(payload: &crate::payload::HookPayload<'_>) -> Option<String> {
    prompt_line(payload.tree()?.get("prompt")?.as_str()?).map(|line| clamp(&line))
}

/// What a person typed in a `UserPromptSubmit`-family payload, whole: past
/// the frames around what was pasted ([`without_pasted_frames`]) and the
/// machine envelopes, uncut, its lines kept — for a reader that needs the
/// words themselves rather than a card's line (the tool guards' task line
/// and the words an order in a tool's text must not be, t-10916).
#[must_use]
pub fn prompt_words_in_parsed(payload: &crate::payload::HookPayload<'_>) -> Option<String> {
    prompt_words(payload.tree()?.get("prompt")?.as_str()?)
}

/// [`prompt_words_in_parsed`], for a reader that holds the prompt itself.
#[must_use]
pub fn prompt_words(prompt: &str) -> Option<String> {
    let unframed = without_pasted_frames(prompt);
    let words = past_the_envelopes(&unframed).trim();
    (!words.is_empty()).then(|| words.to_string())
}

/// The frame a CLI writes around a letter from another of its sessions:
/// `<cross-session-message from="…" from-name="…">` before it and
/// `</cross-session-message>` after.
///
/// Not one of [`MACHINE_ENVELOPES`]: its opening carries attributes, as a
/// pasted block's does ([`PASTED_FRAMES`]), and it does not lead the prompt —
/// the CLI stands sentences of its own before and after it.
const PEER_LETTER_FRAMES: [&str; 2] = ["<cross-session-message", "</cross-session-message>"];

/// Whether `text` holds a letter another session sent: the frame a CLI opens
/// before one and closes after it (`PEER_LETTER_FRAMES`).
///
/// The frame is the whole test. The sentences a CLI writes beside a letter
/// change with its version, and it also hands a letter over bare. A person
/// who writes the tag's name closed nothing around anything, so a frame that
/// never opens or never closes is theirs — as an envelope that never closes
/// is ([`searchable_words`]).
#[must_use]
pub fn holds_a_peer_letter(text: &str) -> bool {
    peer_letter(text).is_some()
}

/// The attribute of a letter's opening that names the session it came from,
/// as that session is called on the sender's side (`from-name="zerocode-41"`).
const PEER_LETTER_SENDER: &str = "from-name";

/// A letter another session sent, as the frame around it says it.
struct PeerLetter<'a> {
    /// The sending session's name, when the frame says one.
    from: Option<&'a str>,
    /// What the letter says, the frame taken off.
    body: &'a str,
}

impl PeerLetter<'_> {
    /// `said` of this letter with who sent it: `zerocode-41: 레인이 끝났다`.
    fn told(&self, said: &str) -> String {
        match self.from {
            Some(from) => format!("{from}: {said}"),
            None => said.to_string(),
        }
    }

    /// The letter on one line, for a name: its sender and the line it opens
    /// with. `None` for a letter that says nothing.
    fn name(&self) -> Option<String> {
        let opens = self
            .body
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())?;
        Some(self.told(opens))
    }
}

/// The letter in `text`: the first frame a CLI opened before one and closed
/// after it ([`PEER_LETTER_FRAMES`]). The one reading of that frame — the
/// test that a prompt is a letter ([`holds_a_peer_letter`]) and the line a
/// letter is shown and named by both ask here.
fn peer_letter(text: &str) -> Option<PeerLetter<'_>> {
    let [opens, closes] = PEER_LETTER_FRAMES;
    let at = text.find(opens)?;
    let opened = at + text[at..].find('>')?;
    let closed = opened + text[opened..].find(closes)?;
    let from = text[at + opens.len()..opened]
        .split_once(&format!("{PEER_LETTER_SENDER}=\""))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(name, _)| name.trim())
        .filter(|name| !name.is_empty());
    Some(PeerLetter {
        from,
        body: text[opened + 1..closed].trim(),
    })
}

/// A prompt as a card says it on one line and a pane is named by it: a letter
/// another session sent by who sent it and the line it opens with, anything
/// else by its words ([`prompt_words`]).
///
/// A pane a letter opened was named `<cross-session-mes…` on the tab strip,
/// the sidebar and the session list (2026-11-11, t-103659): the frame was
/// the first thing in the prompt and nothing read it. The hook's prompt, a
/// restart's remembered prompt and a stored session's card all ask here, so
/// the three surfaces name a letter alike.
#[must_use]
pub fn prompt_line(prompt: &str) -> Option<String> {
    let unframed = without_pasted_frames(prompt);
    match peer_letter(&unframed) {
        Some(letter) => letter.name(),
        None => prompt_words(prompt),
    }
}

/// What a prompt asks with, for a reader that searches rather than names.
///
/// A name can lose an odd prompt; a question must not. So where
/// [`prompt_words`] drops everything after an envelope that never closes,
/// this keeps it, because a person typed that tag; and a slash command's
/// arguments stay, in both shapes a CLI hands them over, while the command's
/// own name goes. A letter from another session asks nothing, whatever
/// stands beside it ([`holds_a_peer_letter`]).
#[must_use]
pub fn searchable_words(prompt: &str) -> Option<String> {
    let unframed = without_pasted_frames(prompt);
    if holds_a_peer_letter(&unframed) {
        return None;
    }
    let mut rest = unframed.trim_start();
    let mut arguments = "";
    for _ in 0..8 {
        let Some(tag) = MACHINE_ENVELOPES
            .iter()
            .find(|tag| rest.starts_with(&format!("<{tag}>")))
        else {
            break;
        };
        let close = format!("</{tag}>");
        let Some(at) = rest.find(&close) else {
            break;
        };
        if *tag == COMMAND_ARGUMENTS_ENVELOPE {
            arguments = rest[tag.len() + 2..at].trim();
        }
        rest = rest[at + close.len()..].trim_start();
    }
    let words = if rest.is_empty() { arguments } else { rest };
    let words = past_a_slash_command(words).trim();
    (!words.is_empty()).then(|| words.to_string())
}

/// `/name rest` without the `/name`. A first word with another slash in it is
/// a path somebody typed, so it stays.
fn past_a_slash_command(words: &str) -> &str {
    let Some(named) = words.strip_prefix('/') else {
        return words;
    };
    let name_ends = named.find(char::is_whitespace).unwrap_or(named.len());
    if named[..name_ends].contains('/') {
        return words;
    }
    &named[name_ends..]
}

/// `text` without the machine envelopes that stand closed inside it, wherever
/// they stand. An envelope that never closes stays: past the head of a turn
/// ([`past_the_envelopes`]) a tag with no end is somebody's own word.
fn without_envelopes_inside(text: &str) -> std::borrow::Cow<'_, str> {
    let mut kept: Option<String> = None;
    let mut rest = text;
    loop {
        // The first envelope in what is left that opens and closes.
        let found = MACHINE_ENVELOPES
            .iter()
            .filter_map(|tag| {
                let at = rest.find(&format!("<{tag}>"))?;
                let close = format!("</{tag}>");
                let end = at + rest[at..].find(&close)? + close.len();
                Some((at, end))
            })
            .min();
        let Some((at, end)) = found else {
            break;
        };
        kept.get_or_insert_with(|| String::with_capacity(text.len()))
            .push_str(&rest[..at]);
        rest = &rest[end..];
    }
    match kept {
        None => std::borrow::Cow::Borrowed(text),
        Some(mut kept) => {
            kept.push_str(rest);
            std::borrow::Cow::Owned(kept)
        }
    }
}

/// What a card SHOWS of one thing the user side of a conversation said: the
/// words, without the frames around what was pasted
/// ([`without_pasted_frames`]) and without the machine envelopes — the ones
/// that lead it, as a prompt is read ([`prompt_words`]), and the ones a CLI
/// tucked in after the words. `None` when the whole turn was machinery.
///
/// The one reading of a stored turn for a list: a session card's title and
/// its preview lines both ask here ([`crate::vault`]), so the window draws
/// what it is handed and strips nothing itself.
#[must_use]
pub fn shown_words(said: &str) -> Option<String> {
    let unframed = without_pasted_frames(said);
    // A letter is shown as who sent it and what it says; the sentences a CLI
    // stands beside its frame are the CLI's.
    if let Some(letter) = peer_letter(&unframed) {
        return (!letter.body.is_empty()).then(|| letter.told(letter.body));
    }
    let words = without_envelopes_inside(past_the_envelopes(&unframed));
    let words = words.trim();
    (!words.is_empty()).then(|| words.to_string())
}

/// The words a card may be NAMED by, out of one thing the user side said:
/// what it shows ([`shown_words`]), with any wrapper tag a CLI still dressed
/// it in peeled off the front and its closing half off the tail —
/// `<teammate-message from=…>` and whatever the next CLI invents. `None`
/// when nothing readable is left, so the caller tries the next turn.
///
/// Only a name is peeled this far. A preview keeps a tag no table knows: it
/// may be the person's own, and a name is the one line that must not read as
/// plumbing ("세션 내용도 orca처럼 나와야하는데 태그가 붙어서 보임", 1-g101).
#[must_use]
pub fn naming_words(said: &str) -> Option<String> {
    // A letter names by its sender and the line it opens with — the line a
    // pane a letter opened is named by ([`prompt_line`]).
    if let Some(letter) = peer_letter(&without_pasted_frames(said)) {
        return letter.name();
    }
    let shown = shown_words(said)?;
    let mut rest = shown.trim_start();
    while rest.starts_with('<') {
        let Some(end) = rest.find('>') else { break };
        rest = rest[end + 1..].trim_start();
    }
    // And the closing halves off the tail, so a message that is one whole
    // envelope names itself by its inside alone. Only `</…>` groups at the
    // very end — a `<` standing MID-sentence is often the person's own
    // ("a < b", `Vec<String>`), and mangling real words to hide a tag would
    // be the worse trade.
    let mut tail = rest.trim_end();
    while tail.ends_with('>') {
        let Some(open) = tail.rfind("</") else { break };
        if tail[open..].find('>') != Some(tail[open..].len() - 1) {
            break;
        }
        tail = tail[..open].trim_end();
    }
    // Still `<`-headed after the peel — an unclosed wrapper — is not a name;
    // the caller moves to the next user line, the retained scanner's own
    // stance on `<`-headed content.
    (!tail.is_empty() && !tail.starts_with('<')).then(|| tail.to_string())
}

/// The words that only tell an agent to go on — in the five languages the
/// window speaks — and so say nothing about what the turn is for (t-11540).
///
/// The one list. A person's `계속` or `ㄱㄱ` is the most common prompt a long
/// conversation gets, and a pane named after it read 「계속」 on the board,
/// the sidebar and the relation map while it ran a release. Written as the
/// words compare ([`names_the_turn`]): lowercase, with no spaces or marks —
/// `go on`, `Go on!` and `go-on` are all `goon` there. `r` is `ㄱ` typed with
/// the keyboard left in English, which is how it arrives.
const GO_ON_WORDS: &[&str] = &[
    // 한국어
    "계속",
    "계속해",
    "계속해줘",
    "계속해요",
    "계속해주세요",
    "계속하자",
    "계속진행",
    "진행",
    "진행해",
    "진행해줘",
    "진행해주세요",
    "이어서",
    "이어서해줘",
    "ㄱ",
    "r",
    "고",
    "가자",
    "응",
    "어",
    "네",
    "넵",
    "예",
    "ㅇ",
    "ㅇㅋ",
    "오케이",
    "좋아",
    "그래",
    // English
    "continue",
    "goon",
    "go",
    "keepgoing",
    "proceed",
    "carryon",
    "resume",
    "next",
    "yes",
    "yeah",
    "yep",
    "y",
    "ok",
    "okay",
    "k",
    "sure",
    // 日本語
    "続けて",
    "続けてください",
    "続き",
    "続行",
    "進めて",
    "はい",
    "うん",
    // 中文
    "继续",
    "繼續",
    "好",
    "好的",
    "嗯",
    "是",
    "对",
    "對",
    "可以",
    "行",
    // Español
    "sigue",
    "seguir",
    "continúa",
    "continua",
    "continuar",
    "adelante",
    "sí",
    "si",
    "vale",
    "dale",
];

/// Whether `prompt` says what the turn is about — the test a prompt passes
/// before it may name a conversation (t-11540).
///
/// Two kinds of prompt name nothing: one that is only a word telling the
/// agent to go on (`GO_ON_WORDS`, or one of them said again — `ㄱㄱㄱ`),
/// and the one line this window types at an idle pane when mail is waiting
/// ([`crate::orchestration::is_pointer_text`]), which a coordinator's pane
/// receives more often than anything a person types. The whole prompt is
/// judged: `계속 진행하되 시험부터` asks for something and names the turn.
/// Case, spaces and marks do not count, and a prompt of marks alone names
/// nothing either.
#[must_use]
pub fn names_the_turn(prompt: &str) -> bool {
    if crate::orchestration::is_pointer_text(prompt) {
        return false;
    }
    let word: String = prompt
        .chars()
        .filter(|one| one.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if word.is_empty() {
        return false;
    }
    !GO_ON_WORDS.iter().any(|go_on| {
        let times = word.len() / go_on.len();
        word.len().is_multiple_of(go_on.len()) && times > 0 && word == go_on.repeat(times)
    })
}

/// How far back in a transcript [`last_naming_prompt`] looks: Orca's own
/// bound for a backwards scan (4 MiB, out/main/index.js:9092). A coordinator's
/// conversation puts a quarter megabyte of tool traffic and pointers between
/// two things a person asked, so the card's tail window ([`MAX_TAIL_BYTES`])
/// would find none; past this, the honest answer is none.
pub const NAMING_PROMPT_SEARCH_BYTES: u64 = 4 * 1024 * 1024;

/// The newest prompt in the transcript at `path` that names its turn
/// ([`names_the_turn`]), clamped for a card — what a conversation stored
/// under a go-on word is called instead (t-11540).
///
/// A prompt is what a person typed: a Claude `user` record's own words (not a
/// tool's result, not a record the CLI marks as its own), Codex's
/// `user_message` event, or a flatter vendor's `role: user` line — past the
/// frames around what was pasted and the machine envelopes, the same reading
/// the hook's prompt gets ([`prompt_words_in_parsed`]).
#[must_use]
pub fn last_naming_prompt(path: &Path) -> Option<String> {
    last_naming_prompt_words(path).map(|prompt| clamp(&prompt))
}

/// [`last_naming_prompt`]'s prompt whole, not clamped for a card — what a
/// caller that must tell one long prompt from another reads (t-78356): two
/// launch briefings share their first lines and differ past where a card
/// cuts them.
#[must_use]
pub fn last_naming_prompt_words(path: &Path) -> Option<String> {
    let tail = Tail::read_within(path, NAMING_PROMPT_SEARCH_BYTES)?;
    tail.lines().rev().find_map(|line| {
        let prompt = prompt_line(&typed_prompt(line.trim())?)?;
        names_the_turn(&prompt).then_some(prompt)
    })
}

/// How many copies of copies are followed back to the conversation they carry
/// on. One login change makes one; the bound is for a file naming itself.
const COPIES_FOLLOWED: usize = 32;

/// What the Claude conversation at `path` is called: the title its CLI wrote
/// for it, or the name a person gave it there. `None` for a conversation with
/// neither, and for every other CLI's file.
///
/// Claude Code copies a conversation it resumes under another login than the
/// one that began it, and names the copy after its first words alone:
/// 「Branched session (Branch 4)」 over 「폴더 열기가 느린 문제」, on every
/// pane a restart brought back after an account switch (2026-12-24). A copy's
/// own title is that mark, so the name is the conversation's it was copied
/// from. A branch a person asked for wears the mark too: named (`/branch
/// try-b`), it keeps its own name, `try-b (Branch)`.
#[must_use]
pub fn conversation_title(path: &Path) -> Option<String> {
    let mut path = path.to_path_buf();
    for _ in 0..COPIES_FOLLOWED {
        let marked = match Tail::read(&path)?.lines().rev().find_map(title_line) {
            Some(title) if copy_name(&title).is_none() => return Some(clamp(&title)),
            marked => marked,
        };
        let head = head_of(&path)?;
        let original = copied_from(&head, &path)?;
        if let Some(title) = marked
            && copy_name(&title).is_some_and(|name| !named_by_the_cli(name, &head))
            && head_of(&original).is_none_or(|before| !login_changed(&head, &before))
        {
            return Some(clamp(&title));
        }
        path = original;
    }
    None
}

/// The ids of the conversations the Claude one at `path` carries on under
/// another login, nearest first: the ones Claude Code copied it from because
/// the account had changed. A copy a person asked for (`/branch`) keeps its
/// login and is a conversation of its own — the original stays one a person
/// may open beside it.
#[must_use]
pub fn carried_on_from(path: &Path) -> Vec<String> {
    let mut ids = Vec::new();
    let mut path = path.to_path_buf();
    let Some(mut head) = head_of(&path) else {
        return ids;
    };
    while ids.len() < COPIES_FOLLOWED {
        let Some(original) = copied_from(&head, &path) else {
            break;
        };
        let Some(before) = head_of(&original) else {
            break;
        };
        if !login_changed(&head, &before) {
            break;
        }
        ids.extend(
            original
                .file_stem()
                .map(|id| id.to_string_lossy().into_owned()),
        );
        (path, head) = (original, before);
    }
    ids
}

/// The title one transcript line writes down: the CLI's own (`ai-title`) or a
/// person's (`custom-title`).
fn title_line(line: &str) -> Option<String> {
    if !line.contains("-title\"") {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let field = match value.get("type")?.as_str()? {
        "ai-title" => "aiTitle",
        "custom-title" => "customTitle",
        _ => return None,
    };
    let said = value.get(field)?.as_str()?.trim();
    (!said.is_empty()).then(|| said.to_string())
}

/// How Claude Code titles a copy of a conversation it finds no first words in.
const NAMELESS_COPY: &str = "Branched session";

/// The name before the mark Claude Code puts on a copy, ` (Branch)` or
/// ` (Branch 2)`; `None` for a title without the mark.
fn copy_name(title: &str) -> Option<&str> {
    let (name, nth) = title.strip_suffix(')')?.rsplit_once(" (Branch")?;
    let numbered = nth
        .strip_prefix(' ')
        .is_some_and(|nth| nth.bytes().all(|byte| byte.is_ascii_digit()));
    (nth.is_empty() || numbered).then_some(name)
}

/// Whether nobody chose a copy's `name`: Claude Code calls it after the first
/// words typed in it. Those of a long conversation stand further in than
/// `head` reads, and its copy goes by them.
fn named_by_the_cli(name: &str, head: &str) -> bool {
    let begins = |said: String| {
        let words: Vec<_> = said.split_whitespace().collect();
        words.join(" ").starts_with(name)
    };
    name == NAMELESS_COPY || head.lines().filter_map(typed_prompt).any(begins)
}

/// The first [`MAX_TAIL_BYTES`] of a transcript, where Claude Code writes
/// whose the conversation is and what it was copied from.
fn head_of(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_TAIL_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The transcript the one at `path` was copied from, off the first record that
/// names it (`forkedFrom`). The id becomes a file's name, so only one that can
/// be nothing else is read as one.
fn copied_from(head: &str, path: &Path) -> Option<PathBuf> {
    let id = head.lines().find_map(|line| {
        if !line.contains("\"forkedFrom\"") {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        let id = value.get("forkedFrom")?.get("sessionId")?.as_str()?;
        id.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            .then(|| id.to_string())
    })?;
    Some(path.with_file_name(format!("{id}.jsonl")))
}

/// Whether the copy that begins with `head` was made because the login had
/// changed since the conversation that begins with `before`.
fn login_changed(head: &str, before: &str) -> bool {
    matches!(
        (session_owner(head), session_owner(before)),
        (Some(now), Some(then)) if now != then
    )
}

/// Whose login a Claude conversation began under (`session-owner`).
fn session_owner(head: &str) -> Option<serde_json::Value> {
    head.lines().find_map(|line| {
        if !line.contains("\"session-owner\"") {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        (value.get("type")?.as_str()? == "session-owner")
            .then(|| serde_json::json!([value.get("accountUuid"), value.get("organizationUuid")]))
    })
}

/// Whether a person typed the prompt the CLI numbered `prompt_id`, from that
/// prompt's own record in the transcript at `path` (t-11540).
///
/// Claude Code fires `UserPromptSubmit` for every prompt that opens a turn —
/// what a person typed or queued, and also a check the agent scheduled on
/// itself and a background task's notice — and the hook's payload does not
/// say which (2.1.283: `session_id`, `transcript_path`, `prompt_id`, …, no
/// source). The record it writes AFTER the hook does: the same `promptId`,
/// with the CLI's own voice marked (`spoken_by_the_cli`). `None` is not
/// known: not written yet (the hook fires first), or not in the card's
/// tail window ([`MAX_TAIL_BYTES`]) — the record lands just before the turn's
/// first answer, so the pane's next event finds it there.
#[must_use]
pub fn prompt_typed_by_a_person(path: &Path, prompt_id: &str) -> Option<bool> {
    let tail = Tail::read(path)?;
    tail.lines().rev().find_map(|line| {
        // Most lines are the turn's traffic; only one that mentions the
        // number is worth parsing.
        if !line.contains(prompt_id) {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        let record = value.as_object()?;
        if record.get("promptId").and_then(serde_json::Value::as_str) != Some(prompt_id) {
            return None;
        }
        // A tool's result rides the same number; the prompt is the record
        // that carries words.
        let words = record.get("message")?.get("content")?;
        let carries_words = words.is_string()
            || words.as_array().is_some_and(|parts| {
                parts.iter().any(|part| {
                    part.get("type").and_then(serde_json::Value::as_str) == Some("text")
                })
            });
        carries_words.then(|| !spoken_by_the_cli(record))
    })
}

/// A Claude record the CLI wrote in its own voice rather than the person's:
/// a meta line, a compaction summary, a helper's sidechain, or a prompt whose
/// source is the CLI itself (`promptSource: "system"` — a scheduled check, a
/// background task's notice; a person's is `typed` or `queued`) (t-11540).
fn spoken_by_the_cli(record: &serde_json::Map<String, serde_json::Value>) -> bool {
    let flag = |key: &str| record.get(key).and_then(serde_json::Value::as_bool) == Some(true);
    record.get("origin").and_then(serde_json::Value::as_str) == Some("notice")
        || flag("isMeta")
        || flag("isCompactSummary")
        || flag("isSidechain")
        || record
            .get("promptSource")
            .and_then(serde_json::Value::as_str)
            == Some("system")
}

/// What a person typed, out of one transcript line, or nothing.
fn typed_prompt(line: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let record = value.as_object()?;
    // Codex: the event its rollout writes for what was typed.
    if let Some(payload) = record
        .get("payload")
        .filter(|_| record.get("type").and_then(serde_json::Value::as_str) == Some("event_msg"))
    {
        return (payload.get("type").and_then(serde_json::Value::as_str) == Some("user_message"))
            .then(|| payload.get("message")?.as_str().map(str::to_string))
            .flatten();
    }
    // Claude's own records: the CLI talking, not the person.
    if spoken_by_the_cli(record) {
        return None;
    }
    let message = record.get("message").and_then(serde_json::Value::as_object);
    let role = record
        .get("role")
        .and_then(serde_json::Value::as_str)
        .or_else(|| message?.get("role")?.as_str());
    if role != Some("user") {
        return None;
    }
    let content = message
        .and_then(|held| held.get("content"))
        .or_else(|| record.get("content"))?;
    typed_words(content)
}

/// The words in a user turn's `content`: the string, or its `text` parts.
/// Typed words are `text` parts; a tool's result rides the same role, and is
/// nothing a person said.
#[must_use]
pub fn typed_words(content: &serde_json::Value) -> Option<String> {
    if let Some(text) = content.as_str() {
        return Some(text.to_string());
    }
    let words: Vec<&str> = content
        .as_array()?
        .iter()
        .filter(|part| part.get("type").and_then(serde_json::Value::as_str) == Some("text"))
        .filter_map(|part| part.get("text")?.as_str())
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// What the agent said as its turn ended, from a `Stop`-family payload.
///
/// Orca's own three answers in order (out/main/index.js:9843-9859): the
/// payload's explicit field, the tail of the transcript the payload names,
/// or nothing — and nothing means the caller CLEARS its line, because a card
/// showing the previous turn's answer under this turn's prompt is a card
/// lying about which question was answered.
pub fn said_in_payload(payload: &str) -> Option<String> {
    said_in_parsed(&crate::payload::HookPayload::of(payload))
}

/// [`said_in_payload`], for a caller that already paid the parse.
#[must_use]
pub fn said_in_parsed(payload: &crate::payload::HookPayload<'_>) -> Option<String> {
    match said_at_in_parsed(payload)? {
        SaidAt::Words(words) => Some(clamp(&words)),
        SaidAt::Transcript(path) => last_assistant_message(&path),
    }
}

/// Where a turn-ending payload keeps what the agent said: its own words, or
/// the transcript whose tail holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaidAt {
    Words(String),
    Transcript(std::path::PathBuf),
}

/// Where a `Stop`-family payload keeps the agent's answer — Orca's first two
/// answers ([`said_in_payload`]), neither read nor clamped yet: the payload's
/// explicit field, else the transcript it names.
#[must_use]
pub fn said_at_in_parsed(payload: &crate::payload::HookPayload<'_>) -> Option<SaidAt> {
    let value = payload.tree()?;
    for key in ["last_assistant_message", "lastAssistantMessage", "message"] {
        if let Some(direct) = value.get(key).and_then(|v| v.as_str())
            && !direct.trim().is_empty()
        {
            return Some(SaidAt::Words(direct.to_string()));
        }
    }
    let path = value
        .get("transcript_path")
        .or_else(|| value.get("transcriptPath"))?
        .as_str()?;
    Some(SaidAt::Transcript(Path::new(path).to_path_buf()))
}

/// What a tool answered mid-turn, from a `PostToolUse`-family payload.
///
/// Orca updates the card's answer line with each tool result as it lands
/// (`extractClaudeToolFields`, out/main/index.js:9541 — `PostToolUse` writes
/// `lastAssistantMessage` from the response, `PostToolUseFailure` falls back
/// through `error` and `message`), so a person supervising five agents reads
/// what each one just did without waiting for the turn to end. The response
/// shapes are `extractToolResponseText`'s (:9067): the string itself, an
/// object's `text_result_for_llm`/`textResultForLlm`/`text`, or the first
/// `content[]` part with non-blank text.
pub fn tool_said_in_payload(payload: &str) -> Option<String> {
    tool_said_in_parsed(&crate::payload::HookPayload::of(payload))
}

/// [`tool_said_in_payload`], for a caller that already paid the parse.
#[must_use]
pub fn tool_said_in_parsed(payload: &crate::payload::HookPayload<'_>) -> Option<String> {
    let said = tool_response_text(payload.tree()?.get("tool_response")?)?;
    Some(clamp(&said))
}

/// The failure spelling: the response's own text when it carries one, else
/// the payload's `error`, else its `message` (out/main/index.js:9548).
pub fn tool_failure_in_payload(payload: &str) -> Option<String> {
    tool_failure_in_parsed(&crate::payload::HookPayload::of(payload))
}

/// [`tool_failure_in_payload`], for a caller that already paid the parse.
#[must_use]
pub fn tool_failure_in_parsed(payload: &crate::payload::HookPayload<'_>) -> Option<String> {
    tool_failure_words(payload.tree()?).map(|said| clamp(&said))
}

/// [`tool_failure_in_payload`]'s words, whole: the failed tool's own text, or
/// the payload's `error`, or its `message` — for a reader of what a failure
/// said rather than a card's line (the completion claim seat, t-11349).
#[must_use]
pub fn tool_failure_words(value: &serde_json::Value) -> Option<String> {
    value
        .get("tool_response")
        .and_then(tool_response_text)
        .or_else(|| {
            ["error", "message"].iter().find_map(|key| {
                value
                    .get(key)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
            })
        })
}

/// `extractToolResponseText` (:9067), shape for shape — also the tool
/// guards' last reader of a finished tool's text (`crate::hook_guard`).
pub(crate) fn tool_response_text(response: &serde_json::Value) -> Option<String> {
    if let Some(text) = response.as_str() {
        return (!text.is_empty()).then(|| text.to_string());
    }
    let record = response.as_object()?;
    for key in ["text_result_for_llm", "textResultForLlm", "text"] {
        if let Some(direct) = record.get(key).and_then(|v| v.as_str())
            && !direct.is_empty()
        {
            return Some(direct.to_string());
        }
    }
    record
        .get("content")?
        .as_array()?
        .iter()
        .find_map(|part| part.get("text").and_then(|v| v.as_str()))
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string)
}

/// What the agent stopped to ask, out of a `NeedsAttention` payload.
///
/// Three shapes, in the order they identify themselves (the payload's own
/// fields, not the event name — a `PermissionRequest` and a `Notification`
/// both land here and each carries a different half):
///
/// 1. An `AskUserQuestion`/`RequestUserInput` tool call — the question text
///    itself, out of `tool_input.questions[].question`. Orca detects the
///    same two tool names, normalised the same way (`isAskUserQuestionTool`,
///    out/main/index.js:8177).
/// 2. Any other tool asking for permission — the tool's name and the one
///    input string that identifies what it wants (`command`, `file_path`,
///    `path`, `url` or `pattern` — Orca's `summarizeApprovalInput` fields,
///    :9011).
/// 3. A notification — its `message`.
///
/// One measured divergence, on purpose: Orca's card shows the RAW JSON of
/// its `interactivePrompt` (`{"approval":{"tool":…}}`, drawn verbatim at
/// I18nProvider-4EBrmTGg.js:96446). The JSON shape is protocol for its
/// interactive answer UI, not copy — a person supervising five agents reads
/// `Bash · rm -rf build` faster than an escaped object, so what leaves here
/// is the sentence, not the wire format.
pub fn ask_in_payload(payload: &str) -> Option<String> {
    ask_in_parsed(&crate::payload::HookPayload::of(payload))
}

/// [`ask_in_payload`], for a caller that already paid the parse.
#[must_use]
pub fn ask_in_parsed(payload: &crate::payload::HookPayload<'_>) -> Option<String> {
    let value = payload.tree()?;
    let tool = value
        .get("tool_name")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let input = value.get("tool_input");
    let normalized: String = tool
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase();
    if normalized == "askuserquestion" || normalized == "requestuserinput" {
        let questions = input
            .and_then(|v| v.get("questions"))
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|q| q.get("question").and_then(|v| v.as_str()))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        if !questions.trim().is_empty() {
            return Some(clamp(&questions));
        }
    }
    if !tool.is_empty() {
        let telling = ["command", "file_path", "path", "url", "pattern"]
            .iter()
            .find_map(|key| input.and_then(|v| v.get(key)).and_then(|v| v.as_str()))
            .unwrap_or("");
        return Some(clamp(&if telling.is_empty() {
            tool.to_string()
        } else {
            format!("{tool} · {telling}")
        }));
    }
    let message = value.get("message").and_then(|v| v.as_str())?.trim();
    (!message.is_empty()).then(|| clamp(message))
}

/// One turn of a transcript, as a reader meets it.
///
/// `role` is the vendor's own word for who spoke — `user`, `assistant`, or
/// `tool` for a call the assistant made. The WORDS around it belong to the
/// window: a card already says 나 and the agent's name in the language in
/// force, and a second vocabulary down here would be that catalog's rival.
///
/// `at_ms` is the moment the line was written, when the vendor stamped one
/// (see `moment_of`) — what lets a page say how long a run of tool calls
/// took rather than when it happened to read them. Absent, the page keeps
/// its own clock; this file never guesses a moment.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TranscriptTurn {
    pub role: String,
    pub text: String,
    pub at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<TranscriptTool>,
    /// The images the turn carries — a person's pasted screenshot, what a
    /// tool handed back — as references ([`TranscriptImage`]); the page
    /// asks for each one when it comes into view.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<TranscriptImage>,
    /// The words are the CLI's own error where the answer goes, not an
    /// answer: its kind as the CLI names it (`rate_limit`,
    /// `authentication_failed`, `server_error`…), `unknown` where it names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_error: Option<String>,
}

/// Which error a Claude line is, where it is the CLI's own error in the place
/// of an answer — a usage limit, an expired login, a refused request. The
/// transcript marks it `isApiErrorMessage`, the stream `is_api_error_message`.
fn api_error_in(row: &serde_json::Value) -> Option<String> {
    ["isApiErrorMessage", "is_api_error_message"]
        .iter()
        .any(|key| row.get(key).and_then(serde_json::Value::as_bool) == Some(true))
        .then(|| {
            row.get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown")
                .to_string()
        })
}

/// An image a turn carries, as a reference: its kind and where its base64
/// stands (`"<offset>:<len>"` bytes into the file the turn was read from, as
/// [`elide_payloads`] left it), never the payload itself — a screenshot is
/// half a megabyte, and a page shows a dozen of them as pills (t-6323 A8).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TranscriptImage {
    pub media_type: String,
    pub at: String,
}

/// The images among a message's parts: `image` blocks whose base64 was set
/// aside ([`PAYLOAD_AT_KEY`]). An image still inline in the line — one no
/// reader set aside, or too small to — has no place to be fetched from and
/// is left out.
fn images_in(parts: Option<&serde_json::Value>) -> Vec<TranscriptImage> {
    parts
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|part| part.get("type").and_then(serde_json::Value::as_str) == Some("image"))
        .filter_map(|part| {
            let source = part.get("source")?;
            let at = source.get(PAYLOAD_AT_KEY)?.as_str()?;
            Some(TranscriptImage {
                media_type: source
                    .get("media_type")
                    .and_then(serde_json::Value::as_str)
                    .filter(|kind| kind.starts_with("image/"))?
                    .to_string(),
                at: at.to_string(),
            })
        })
        .collect()
}

/// The vendor's call identity and bounded details, used to join a result to
/// its command even when several tools run between two assistant messages.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TranscriptTool {
    pub call_id: String,
    pub name: String,
    /// What kind of call it is, reduced from its name by the one table the
    /// window keeps ([`crate::hook::Tool::named`] — `read`, `edit`, `write`,
    /// `bash`, `grep`, `task`, `web`, `websearch`; a tool that table does not
    /// know keeps its own name): the word the page draws a step's mark and
    /// words by, so the page holds no list of vendor names to disagree with
    /// this one. Empty when the call names nothing.
    pub kind: String,
    pub input: String,
    pub is_error: bool,
    /// The edits the call describes, as rows to draw under it — the
    /// extension's inline diff. Empty for a call that edits nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<TranscriptEdit>,
    /// The file the call read or wrote, and where in it ([`file_in`]) —
    /// what the page's tool row opens. `None` for a call that names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<TranscriptFile>,
    /// What a result recorded of itself beside its words ([`ToolFacts`]) —
    /// `None` on a call, and on a result that recorded nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<ToolFacts>,
}

/// What a tool's result recorded of itself beside its words (t-22100): the
/// HTTP status and the size of a page it fetched, as Claude Code writes them on
/// the result's line — `toolUseResult` in a session file, `tool_use_result` on
/// its stream — under `code` and `bytes`. The conversation says a page read's
/// result with them (「200 · 256 KB」): the words the model wrote about a page
/// are not the page's size. Numbers only, read as they are; a result that
/// recorded neither carries none, and a status outside HTTP's three-digit codes
/// is no status.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ToolFacts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

/// The status codes HTTP defines: three digits, 100 through 599 (RFC 9110 §15).
const HTTP_STATUS_CODES: std::ops::Range<u64> = 100..600;

/// The facts a result line recorded of its result ([`ToolFacts`]), or `None`.
fn facts_in(record: Option<&serde_json::Value>) -> Option<ToolFacts> {
    let record = record?.as_object()?;
    let status = record
        .get("code")
        .and_then(serde_json::Value::as_u64)
        .filter(|code| HTTP_STATUS_CODES.contains(code))
        .and_then(|code| u16::try_from(code).ok());
    let bytes = record.get("bytes").and_then(serde_json::Value::as_u64);
    (status.is_some() || bytes.is_some()).then_some(ToolFacts { status, bytes })
}

/// The file a tool call read or wrote, and where in it — what the Claude
/// Code extension's tool header links (`fileToolHeader`, 2.1.280): a read
/// opens where it began, an edit where its new text stands, a write at the
/// file's top.
///
/// Carried as the call said it. `offset` and `limit` are the CLI's own count
/// and are not converted here: Claude Code's `offset` IS the first line it
/// returns (measured 2026-09-23 — `offset: 10930` came back opening
/// `10930→`), zo's `read_file` counts from 0 (its schema). Which one a page
/// holds is the agent's catalog fact (`AgentVoice::read_offset_base`); this
/// reader cannot know it and does not guess.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TranscriptFile {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    /// The start of the text an edit wrote, to find its place by (the
    /// extension hands its host the new string as `searchText`) — at most
    /// [`FILE_SEARCH_CHARS`], which places it as surely as the whole.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
}

/// How much of an edit's new text the page searches its file for.
pub const FILE_SEARCH_CHARS: usize = 400;

/// What kind of call a tool call is — the word [`TranscriptTool::kind`]
/// carries: the vendor's name reduced by the one table the window keeps
/// ([`crate::hook::Tool::named`]), a tool that table has no word for keeping
/// its own name, and empty for a call that names nothing. zo hands its deferred
/// tools through one wrapper whose input names the tool it stands for
/// (`CapabilityInvoke {"name": "WebSearch", …}`); the call is that tool.
#[must_use]
pub fn tool_kind(name: &str, input: Option<&serde_json::Value>) -> String {
    let wrapped = if name == "CapabilityInvoke" || name.starts_with("CapabilityInvoke ") {
        tool_input(input).and_then(|map| {
            map.get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
    } else {
        None
    };
    crate::hook::Tool::named(wrapped.as_deref().unwrap_or(name))
        .map(|tool| tool.as_str().to_string())
        .unwrap_or_default()
}

/// The file a tool call names, when the call is a read, an edit or a write
/// (`hook::Tool::named` — the tool's reduced name, never its vendor): a
/// search names a directory to look in and a command a line to run, and
/// neither is a file to open. Field names are the whole test, as for
/// [`edits_in`]: `file_path` (Claude Code, Gemini CLI), `notebook_path`, and
/// zo's `path`, camelCase accepted.
#[must_use]
pub fn file_in(name: &str, input: Option<&serde_json::Value>) -> Option<TranscriptFile> {
    use crate::hook::Tool;
    let tool = Tool::named(name)?;
    if !matches!(tool, Tool::Read | Tool::Edit | Tool::Write) {
        return None;
    }
    let map = tool_input(input)?;
    let text_at = |map: &serde_json::Map<String, serde_json::Value>, keys: &[&str]| {
        keys.iter()
            .find_map(|key| map.get(*key)?.as_str())
            .map(unquote_arg)
            .map(str::to_string)
    };
    let path = text_at(
        &map,
        &[
            "file_path",
            "filePath",
            "notebook_path",
            "notebookPath",
            "path",
            "Path",
            "TargetFile",
        ],
    )
    .filter(|path| !path.trim().is_empty())?;
    let reads = matches!(tool, Tool::Read);
    let number = |key: &str| reads.then(|| map.get(key)?.as_u64()).flatten();
    let search = matches!(tool, Tool::Edit)
        .then(|| {
            text_at(&map, &["new_string", "newString"]).or_else(|| {
                let first = map.get("edits")?.as_array()?.first()?.as_object()?;
                text_at(first, &["new_string", "newString"])
            })
        })
        .flatten()
        .filter(|text| !text.trim().is_empty())
        .map(|text| text.chars().take(FILE_SEARCH_CHARS).collect());
    Some(TranscriptFile {
        path,
        offset: number("offset"),
        limit: number("limit"),
        search,
    })
}

/// One file's change inside a tool call, drawn as an inline diff under the
/// call's row (the Claude Code extension's block beneath `● Write`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TranscriptEdit {
    pub path: String,
    pub lines: Vec<crate::compact_diff::DiffLine>,
    /// Rows past [`EDIT_DIFF_LINES`], left out; the page says how many.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub truncated: usize,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// The most rows one edit is drawn with. A 2,000-line `Write` is a file, not
/// a turn; the page shows this much and says how much more there was.
pub const EDIT_DIFF_LINES: usize = 400;

impl TranscriptEdit {
    pub fn at(path: &str, lines: Vec<crate::compact_diff::DiffLine>) -> Self {
        let truncated = lines.len().saturating_sub(EDIT_DIFF_LINES);
        let mut lines = lines;
        lines.truncate(EDIT_DIFF_LINES);
        Self {
            path: path.to_string(),
            lines,
            truncated,
        }
    }

    /// A whole file written: every line added, numbered from its top.
    fn written(path: &str, content: &str) -> Self {
        let hunks = crate::compact_diff::compact_line_diff("", content);
        Self::at(path, crate::compact_diff::hunk_lines(&hunks, true))
    }

    /// A snippet replaced: the diff of the two strings, its place in the
    /// file unknown, so the gutters stay blank.
    pub fn replaced(path: &str, old: &str, new: &str) -> Option<Self> {
        let hunks = crate::compact_diff::compact_line_diff(old, new);
        (!hunks.is_empty()).then(|| Self::at(path, crate::compact_diff::hunk_lines(&hunks, false)))
    }
}

/// How a patch in Codex's envelope begins — the line every reader of one
/// keys on (this file's patch readers, `hook::touched_in`).
pub(crate) const PATCH_BEGINS: &str = "*** Begin Patch";

/// The edits a tool call describes, read from the shapes the vendors write:
///
/// - Claude Code — `Edit {file_path, old_string, new_string}`, `MultiEdit
///   {file_path, edits: [{old_string, new_string}]}`, `Write {file_path,
///   content}`, `NotebookEdit {notebook_path, new_source}`;
/// - zo — `edit_file`/`write_file` with `path` (camelCase accepted);
/// - Gemini CLI — `replace {file_path, old_string, new_string}`, `write_file`;
/// - Codex — `apply_patch`: its own tool whose input IS the patch, `shell
///   ["apply_patch", patch]`, or an `exec` script calling
///   `tools.apply_patch("…")` (the patch a JS string literal inside it).
///
/// Which vendor wrote the call is not asked — the field names and the
/// tool's reduced name (`hook::Tool::named`) are the whole test, so a fifth
/// CLI writing any of these shapes is read too. A call that edits nothing
/// (a read, a search, a plain command) answers empty.
#[must_use]
pub fn edits_in(name: &str, input: Option<&serde_json::Value>) -> Vec<TranscriptEdit> {
    let Some(input) = input else {
        return Vec::new();
    };
    let tool = crate::hook::Tool::named(name);
    if let Some(map) = tool_input(Some(input)) {
        return edits_of_object(tool.as_ref(), &map);
    }
    let serde_json::Value::String(text) = input else {
        return Vec::new();
    };
    match tool {
        Some(crate::hook::Tool::Edit) => patch_edits(text),
        Some(crate::hook::Tool::Bash) => script_patch_edits(text),
        _ => Vec::new(),
    }
}

fn edits_of_object(
    tool: Option<&crate::hook::Tool>,
    map: &serde_json::Map<String, serde_json::Value>,
) -> Vec<TranscriptEdit> {
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| map.get(*key).and_then(serde_json::Value::as_str))
    };
    let path = text(&["file_path", "path", "notebook_path", "filePath"]).unwrap_or_default();
    match tool {
        Some(crate::hook::Tool::Edit) => {
            if let Some(patch) = text(&["input", "patch"])
                && patch.contains(PATCH_BEGINS)
            {
                return patch_edits(patch);
            }
            if let Some(edits) = map.get("edits").and_then(serde_json::Value::as_array) {
                return edits
                    .iter()
                    .filter_map(serde_json::Value::as_object)
                    .filter_map(|edit| replaced_in(path, edit))
                    .collect();
            }
            if let Some(edit) = replaced_in(path, map) {
                return vec![edit];
            }
            text(&["new_source"])
                .map(|content| vec![TranscriptEdit::written(path, content)])
                .unwrap_or_default()
        }
        Some(crate::hook::Tool::Write) => text(&["content", "new_source", "text"])
            .map(|content| vec![TranscriptEdit::written(path, content)])
            .unwrap_or_default(),
        Some(crate::hook::Tool::Bash) => match map.get("command") {
            Some(serde_json::Value::Array(argv))
                if argv.first().and_then(serde_json::Value::as_str) == Some("apply_patch") =>
            {
                argv.get(1)
                    .and_then(serde_json::Value::as_str)
                    .map(patch_edits)
                    .unwrap_or_default()
            }
            Some(serde_json::Value::String(command)) => script_patch_edits(command),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn replaced_in(
    path: &str,
    map: &serde_json::Map<String, serde_json::Value>,
) -> Option<TranscriptEdit> {
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| map.get(*key).and_then(serde_json::Value::as_str))
    };
    let old = text(&["old_string", "oldString", "old_str", "old_text"]);
    let new = text(&["new_string", "newString", "new_str", "new_text"]);
    if old.is_none() && new.is_none() {
        return None;
    }
    TranscriptEdit::replaced(path, old.unwrap_or_default(), new.unwrap_or_default())
}

/// Codex's patch format, one edit per file:
///
/// ```text
/// *** Begin Patch
/// *** Update File: path      (hunks: `@@ heading`, ` ctx`, `-old`, `+new`)
/// *** Move to: new path
/// *** Add File: path         (`+` lines, numbered from 1)
/// *** Delete File: path
/// *** End Patch
/// ```
#[must_use]
pub fn patch_edits(patch: &str) -> Vec<TranscriptEdit> {
    use crate::compact_diff::DiffLine;
    let mut edits: Vec<TranscriptEdit> = Vec::new();
    let mut current: Option<(String, Vec<DiffLine>)> = None;
    let mut added_at: Option<u32> = None;
    let close = |current: &mut Option<(String, Vec<DiffLine>)>, edits: &mut Vec<TranscriptEdit>| {
        if let Some((path, lines)) = current.take() {
            edits.push(TranscriptEdit::at(&path, lines));
        }
    };
    for raw in patch.lines() {
        if let Some(path) = raw.strip_prefix("*** Update File: ") {
            close(&mut current, &mut edits);
            current = Some((path.trim().to_string(), Vec::new()));
            added_at = None;
            continue;
        }
        if let Some(path) = raw.strip_prefix("*** Add File: ") {
            close(&mut current, &mut edits);
            current = Some((path.trim().to_string(), Vec::new()));
            added_at = Some(1);
            continue;
        }
        if let Some(path) = raw.strip_prefix("*** Delete File: ") {
            close(&mut current, &mut edits);
            edits.push(TranscriptEdit::at(
                path.trim(),
                vec![DiffLine::marker("meta", raw)],
            ));
            continue;
        }
        let Some((_, lines)) = current.as_mut() else {
            continue;
        };
        if raw.starts_with("*** Move to: ") {
            lines.push(DiffLine::marker("meta", raw));
            continue;
        }
        if raw.starts_with("@@") {
            lines.push(DiffLine::marker("hunk", raw));
            continue;
        }
        if raw.starts_with("*** ") {
            // `*** End Patch`, `*** End of File`.
            continue;
        }
        let mut body = raw.chars();
        match body.next() {
            Some('+') => {
                let new = added_at;
                if let Some(at) = added_at.as_mut() {
                    *at += 1;
                }
                lines.push(DiffLine {
                    kind: "add".into(),
                    text: body.as_str().to_string(),
                    old: None,
                    new,
                });
            }
            Some('-') => lines.push(DiffLine {
                kind: "del".into(),
                text: body.as_str().to_string(),
                old: None,
                new: None,
            }),
            Some(' ') => lines.push(DiffLine {
                kind: "ctx".into(),
                text: body.as_str().to_string(),
                old: None,
                new: None,
            }),
            _ => lines.push(DiffLine {
                kind: "ctx".into(),
                text: raw.to_string(),
                old: None,
                new: None,
            }),
        }
    }
    close(&mut current, &mut edits);
    edits
}

/// The patches a script applies — every `apply_patch(` whose argument is a
/// string literal carrying a patch. Codex's `exec` tool writes
/// `text(await tools.apply_patch("*** Begin Patch\n…"))`.
fn script_patch_edits(script: &str) -> Vec<TranscriptEdit> {
    let mut edits = Vec::new();
    let mut from = 0;
    while let Some(found) = script[from..].find("apply_patch(") {
        let open = from + found + "apply_patch(".len();
        from = open;
        let rest = &script[open..];
        let quote_at = open + rest.len() - rest.trim_start().len();
        if let Some(literal) = js_string_literal(script, quote_at)
            && literal.contains(PATCH_BEGINS)
        {
            edits.extend(patch_edits(&literal));
        }
    }
    edits
}

/// The JS string literal opening at `at` (`"…"`, `'…'` or a template),
/// unescaped, or `None` when nothing opens there.
fn js_string_literal(text: &str, at: usize) -> Option<String> {
    let mut chars = text.get(at..)?.chars();
    let quote = chars.next()?;
    if !matches!(quote, '"' | '\'' | '`') {
        return None;
    }
    let mut out = String::new();
    while let Some(character) = chars.next() {
        if character == quote {
            return Some(out);
        }
        if character != '\\' {
            out.push(character);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '0' => out.push('\0'),
            '\n' => {}
            'x' => {
                let code: String = chars.by_ref().take(2).collect();
                out.push(char::from_u32(u32::from_str_radix(&code, 16).ok()?)?);
            }
            'u' => {
                let code: String = if text.get(at..)?.is_empty() {
                    String::new()
                } else {
                    let mut probe = chars.clone();
                    if probe.next() == Some('{') {
                        chars.next();
                        chars.by_ref().take_while(|c| *c != '}').collect()
                    } else {
                        chars.by_ref().take(4).collect()
                    }
                };
                out.push(char::from_u32(u32::from_str_radix(&code, 16).ok()?)?);
            }
            other => out.push(other),
        }
    }
    None
}

/// Complete JSONL records inside a byte-limited read. Offsets are bytes, not
/// the length of a lossy UTF-8 conversion. An oversized line is skipped in
/// bounded steps so it cannot block every subsequent conversation turn.
pub struct TranscriptChunk<'a> {
    pub bytes: &'a [u8],
    /// Where `bytes` begins in the read — past a half line the read opened
    /// inside.
    pub start: usize,
    pub consumed: usize,
    pub skipped: bool,
}

#[must_use]
pub fn complete_transcript_chunk(
    bytes: &[u8],
    starts_mid_line: bool,
    full: bool,
) -> TranscriptChunk<'_> {
    let end = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1);
    let start = if starts_mid_line {
        bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(end, |at| at + 1)
    } else {
        0
    };
    let oversized = end == 0 && full;
    TranscriptChunk {
        bytes: &bytes[start..end],
        start,
        consumed: if oversized { bytes.len() } else { end },
        skipped: starts_mid_line || oversized,
    }
}

/* ---- inline payloads (t-6323 A8) ---- */

/// The inline payloads a transcript line may carry — a pasted image's or a
/// tool's screenshot's base64, which Claude Code writes twice on a tool's
/// line (`message.content[].source.data` and `toolUseResult.file.base64`) —
/// are what makes such a line too long to read: of the 146 image lines in
/// this machine's last 40 transcripts, 135 were past the 256 KB read and
/// were dropped whole, words and all (measured 2026-09-23, t-6323 A8).
/// Set aside, each payload leaves behind where it stands in the file, and
/// the page asks for it when the image comes into view.
const PAYLOAD_KEYS: [&[u8]; 2] = [b"\"data\":\"", b"\"base64\":\""];

/// A base64 run shorter than this stays where it is: it weighs nothing, and
/// a short run under a `data` key may be a value a person reads (a digest, a
/// key id) — the smallest picture is well past it.
pub const PAYLOAD_ELIDE_MIN: usize = 256;

/// The key an elided payload leaves behind: `"<offset>:<len>"`, bytes into
/// the file the line was read from.
pub const PAYLOAD_AT_KEY: &str = "zerocode_at";

fn is_base64(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=')
}

/// Set aside large base64 strings only in the transcript's image blocks
/// and its duplicate image file. Tool inputs named `data` or `base64` remain
/// evidence. The compact candidate is parsed to prove each field's image
/// context without allocating or parsing the large payload itself.
#[must_use]
pub fn elide_payloads(bytes: &[u8], base: u64) -> std::borrow::Cow<'_, [u8]> {
    let mut payloads = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let Some((key, hit)) = PAYLOAD_KEYS
            .iter()
            .filter_map(|key| find(&bytes[at..], key).map(|hit| (key, at + hit)))
            .min_by_key(|(_, hit)| *hit)
        else {
            break;
        };
        let start = hit + key.len();
        let end = start
            + bytes[start..]
                .iter()
                .take_while(|byte| is_base64(**byte))
                .count();
        if end < bytes.len() && bytes[end] == b'"' && end - start >= PAYLOAD_ELIDE_MIN {
            payloads.push(start..end);
            at = end + 1;
        } else {
            at = start;
        }
    }
    if payloads.is_empty() {
        return std::borrow::Cow::Borrowed(bytes);
    }
    let compact = with_payload_places(bytes, base, &payloads);
    let mut images = std::collections::HashSet::new();
    for line in compact.split(|byte| *byte == b'\n') {
        let Ok(row) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        image_payload_places(row.pointer("/message/content"), &mut images);
        if let Some(file) = row
            .get("toolUseResult")
            .filter(|result| result["type"] == "image")
            .and_then(|result| result.get("file"))
            && file["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("image/"))
            && let Some(place) = file[PAYLOAD_AT_KEY].as_str()
        {
            images.insert(place.to_string());
        }
    }
    let candidates = payloads.len();
    payloads
        .retain(|range| images.contains(&format!("{}:{}", base + range.start as u64, range.len())));
    if payloads.is_empty() {
        std::borrow::Cow::Borrowed(bytes)
    } else if payloads.len() == candidates {
        std::borrow::Cow::Owned(compact)
    } else {
        std::borrow::Cow::Owned(with_payload_places(bytes, base, &payloads))
    }
}

fn with_payload_places(bytes: &[u8], base: u64, payloads: &[std::ops::Range<usize>]) -> Vec<u8> {
    let mut out =
        Vec::with_capacity(bytes.len() - payloads.iter().map(std::ops::Range::len).sum::<usize>());
    let mut kept = 0;
    for range in payloads {
        out.extend_from_slice(&bytes[kept..range.start]);
        out.extend_from_slice(
            format!(
                "\",\"{PAYLOAD_AT_KEY}\":\"{}:{}",
                base + range.start as u64,
                range.len()
            )
            .as_bytes(),
        );
        kept = range.end;
    }
    out.extend_from_slice(&bytes[kept..]);
    out
}

fn image_payload_places(
    parts: Option<&serde_json::Value>,
    images: &mut std::collections::HashSet<String>,
) {
    for part in parts
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        match part["type"].as_str() {
            Some("image") => {
                let source = &part["source"];
                if source["type"] == "base64"
                    && source["media_type"]
                        .as_str()
                        .is_some_and(|kind| kind.starts_with("image/"))
                    && let Some(place) = source[PAYLOAD_AT_KEY].as_str()
                {
                    images.insert(place.to_string());
                }
            }
            Some("tool_result") => image_payload_places(part.get("content"), images),
            _ => {}
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Whether `bytes` is a payload as [`elide_payloads`] sets one aside:
/// base64 and nothing else — what a place handed back to the window must
/// hold, so the place cannot be aimed at anything else a file keeps.
#[must_use]
pub fn is_payload(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(|byte| is_base64(*byte))
}

/// A transcript read is bounded by bytes; individual expanded tool cells also
/// need a bound so one large result does not monopolise the conversation.
const TOOL_DETAIL_CHARS: usize = 16 * 1024;

/// How much of a tool's input and of its result a read hands over.
///
/// The page's tool cell shows a bounded detail ([`Detail::Clipped`]). A
/// reader that masks credentials and then cuts a digest of its own —
/// `worker-transcript` ([`crate::worker_transcript`], t-6742) — takes the
/// text [`Detail::Whole`]: a cut made HERE, before its mask, can fall
/// between a URL's userinfo and the `@` that marks it, or between a glued
/// password and the program its line names later, and hand the mask a
/// prefix it no longer recognises; and the length that reader reports
/// would be this cut's, not the text's. Whole is bounded by the read that
/// handed the line over, never by nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    /// At most `TOOL_DETAIL_CHARS` characters, and `…` where more stood.
    Clipped,
    /// Every character, for a reader that masks first and cuts after.
    Whole,
}

impl Detail {
    fn kept(self, text: &str) -> String {
        if self == Self::Whole {
            return text.to_string();
        }
        let mut chars = text.chars();
        let mut kept: String = chars.by_ref().take(TOOL_DETAIL_CHARS).collect();
        if chars.next().is_some() {
            kept.push('…');
        }
        kept
    }
}

fn tool_args(part: &serde_json::Value) -> Option<&serde_json::Value> {
    part.get("input")
        .or_else(|| part.get("arguments"))
        .or_else(|| part.get("args"))
}

fn unquote_arg(value: &str) -> &str {
    if value.len() >= 2
        && value.starts_with('"')
        && value.ends_with('"')
        && !value[1..value.len() - 1].contains('"')
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn transcript_tool(part: &serde_json::Value, result: bool, detail: Detail) -> TranscriptTool {
    let name = part
        .get(if result { "tool_name" } else { "name" })
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let args = tool_args(part);
    let input = if result {
        String::new()
    } else {
        tool_input(args)
            .and_then(|input| {
                input
                    .get("command")
                    .or_else(|| input.get("cmd"))
                    .or_else(|| input.get("CommandLine"))
                    .and_then(serde_json::Value::as_str)
                    .map(|val| unquote_arg(val).to_string())
                    .or_else(|| serde_json::to_string_pretty(&input).ok())
            })
            .or_else(|| {
                part.get("input")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default()
    };
    TranscriptTool {
        call_id: part
            .get("call_id")
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                part.get(if result { "tool_use_id" } else { "id" })
                    .and_then(serde_json::Value::as_str)
            })
            .or_else(|| part.get("tool_call_id").and_then(serde_json::Value::as_str))
            .unwrap_or_default()
            .to_string(),
        name: name.to_string(),
        kind: tool_kind(name, args),
        input: detail.kept(&input),
        edits: if result {
            Vec::new()
        } else {
            edits_in(name, args)
        },
        file: if result { None } else { file_in(name, args) },
        is_error: part
            .get("is_error")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        facts: None,
    }
}

/// The moment a transcript line was written, in epoch milliseconds.
///
/// Claude Code and ATIF stamp `timestamp` (ISO 8601, with a zone); Antigravity
/// stamps `created_at` (ISO 8601); zo's session store stamps `updated_at_ms`
/// (epoch ms). A stamp without a zone is refused by the calendar crate rather
/// than resolved in whatever zone this machine is in.
fn moment_of(row: &serde_json::Value) -> Option<i64> {
    if let Some(stamp) = row
        .get("timestamp")
        .or_else(|| row.get("created_at"))
        .and_then(serde_json::Value::as_str)
    {
        return crate::civil::epoch_ms_of_iso(stamp);
    }
    row.get("updated_at_ms")
        .and_then(serde_json::Value::as_u64)
        .and_then(|ms| i64::try_from(ms).ok())
}

/// What one tool call is called, and the one argument worth showing.
///
/// The verb alone ("Read") says nothing about which read; the whole input is
/// a JSON object nobody wants in a conversation. The argument shown is the
/// one a terminal transcript shows ([`tool_target`]).
fn tool_line(part: &serde_json::Value) -> Option<String> {
    let name = part.get("name").and_then(serde_json::Value::as_str)?;
    Some(match target_in(name, tool_args(part)) {
        Some(said) => format!("{name} · {}", clamp(&said)),
        None => name.to_string(),
    })
}

/// What a call of the tool `name` is about, by its arguments: the file, the
/// command, the words sought.
#[must_use]
pub fn target_in(name: &str, input: Option<&serde_json::Value>) -> Option<String> {
    tool_input(input).and_then(|input| tool_target(name, &input))
}

/// The call's arguments as an object. Claude Code writes them as one; zo's
/// session store writes the JSON as a STRING — read either, and refuse
/// anything that is not an object. Read as an object only, every zo helper's
/// page showed the verb alone ("읽기", "찾기") with nothing it read or sought.
fn tool_input(
    input: Option<&serde_json::Value>,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    match input? {
        serde_json::Value::Object(map) => Some(map.clone()),
        serde_json::Value::String(text) => match serde_json::from_str(text).ok()? {
            serde_json::Value::Object(map) => Some(map),
            _ => None,
        },
        _ => None,
    }
}

/// The keys a tool names its subject under, most telling first, for a tool
/// that is neither a read nor a search.
const TARGET_KEYS: [&str; 13] = [
    "file_path",
    "path",
    "Path",
    "TargetFile",
    "command",
    "CommandLine",
    "cmd",
    "pattern",
    "query",
    "Query",
    "url",
    "description",
    "prompt",
];

/// The one argument worth showing, the way codex's and Claude Code's own
/// transcripts show it: a read names its file and, when it read a window of
/// it, the lines (`path:12-61`); a search names its pattern and where it
/// looked; a command its command line; anything else the first thing that
/// reads as a name.
fn tool_target(name: &str, input: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    let text = |key: &str| {
        input
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(|value| unquote_arg(value.trim()))
            .filter(|value| !value.is_empty())
    };
    let line_num = |keys: &[&str]| {
        keys.iter().find_map(|key| {
            input.get(*key).and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
            })
        })
    };
    let flat = name.to_ascii_lowercase();
    if (flat.contains("read") || flat.contains("view"))
        && let Some(path) = text("file_path")
            .or_else(|| text("path"))
            .or_else(|| text("Path"))
            .or_else(|| text("TargetFile"))
    {
        let offset = line_num(&["offset", "StartLine"]);
        let limit = line_num(&["limit"]).filter(|count| *count > 0);
        let end_line = line_num(&["EndLine"]);
        return Some(match (offset, limit, end_line) {
            (Some(start), _, Some(end)) if end >= start => format!("{path}:{start}-{end}"),
            (Some(start), Some(count), _) => {
                format!(
                    "{path}:{start}-{}",
                    start.saturating_add(count).saturating_sub(1)
                )
            }
            (Some(start), None, _) => format!("{path}:{start}-"),
            (None, Some(count), _) => format!("{path}:1-{count}"),
            (None, None, _) => path.to_string(),
        });
    }
    if (flat.contains("grep") || flat.contains("search") || flat.contains("glob"))
        && let Some(pattern) = text("pattern")
            .or_else(|| text("query"))
            .or_else(|| text("Query"))
    {
        return Some(
            match text("path")
                .or_else(|| text("file_path"))
                .or_else(|| text("SearchDirectory"))
                .or_else(|| text("Path"))
            {
                Some(path) => format!("{pattern} in {path}"),
                None => pattern.to_string(),
            },
        );
    }
    TARGET_KEYS
        .iter()
        .find_map(|key| text(key))
        .or_else(|| {
            input
                .values()
                .find_map(serde_json::Value::as_str)
                .map(|value| unquote_arg(value.trim()))
                .filter(|value| !value.is_empty())
        })
        .map(str::to_string)
}

pub(crate) fn tool_call_turn(
    part: &serde_json::Value,
    at_ms: Option<i64>,
    detail: Detail,
) -> Option<TranscriptTurn> {
    let text = tool_line(part)?;
    Some(TranscriptTurn {
        role: "tool".into(),
        text,
        at_ms,
        tool: Some(transcript_tool(part, false, detail)),
        images: Vec::new(),
        api_error: None,
    })
}

/// What a zo tool answered, out of the envelope its session keeps it in: a
/// JSON string, `{"stdout": …, "stderr": …}` for a command and `{"file":
/// {"content": …}}` for a read. Drawn as it is kept, a file is one line with
/// its line ends as `\n`.
///
/// Read before [`Detail::kept`] cuts: half an envelope is no JSON. Only zo's
/// own part is read — `tool_name` beside `output` — so another agent's command
/// that prints such an object stands as printed, and only these tools' own
/// shapes: `None` for any other, whose text stands as it is. An edit's or a
/// write's envelope says the call's own change again and is not drawn. What zo
/// added for a reader — how a failed command ended, a note, what it wrote after
/// the envelope — follows on lines of its own.
fn zo_answer(part: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
        value.get(key)?.as_str()
    }
    let kept = text(part, "output")?;
    let mut values = serde_json::Deserializer::from_str(kept).into_iter::<Value>();
    let envelope = values.next()?.ok()?;
    let after = kept.get(values.byte_offset()..)?.trim();
    let redirected;
    let mut words = match text(part, "tool_name")? {
        "bash" => {
            envelope.get("interrupted")?;
            let printed = text(&envelope, "stdout")?;
            redirected = zo_redirected(printed);
            vec![
                redirected.as_deref().unwrap_or(printed),
                text(&envelope, "stderr")?,
            ]
        }
        "read_file" => {
            let file = envelope.get("file")?;
            text(file, "filePath")?;
            vec![text(file, "content")?]
        }
        "grep_search" => {
            envelope.get("numFiles")?;
            let names = envelope
                .get("filenames")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            text(&envelope, "content").map_or(names, |found| vec![found])
        }
        "edit_file" | "write_file" => {
            text(&envelope, "filePath")?;
            envelope.get("structuredPatch")?;
            Vec::new()
        }
        _ => return None,
    };
    words.extend(
        ["returnCodeInterpretation", "recoveryNotice", "toolFeedback"]
            .iter()
            .filter_map(|key| text(&envelope, key)),
    );
    words.push(after);
    let mut said = String::new();
    for line in words.into_iter().filter(|line| !line.is_empty()) {
        if !said.is_empty() && !said.ends_with('\n') {
            said.push('\n');
        }
        said.push_str(line);
    }
    Some(said)
}

/// A shell read zo ran as its own tool: its note, one line (`[zo] `sed -n
/// 1,40p a.rs` ran as Read — …`), then that tool's envelope.
fn zo_redirected(printed: &str) -> Option<String> {
    let (note, kept) = printed.split_once('\n')?;
    note.strip_prefix("[zo] `")?;
    let said = ["read_file", "grep_search"]
        .iter()
        .find_map(|tool| zo_answer(&serde_json::json!({ "tool_name": tool, "output": kept })))?;
    Some(format!("{note}\n{said}"))
}

/// Whether zo's record of a command says it did not end well. Zo keeps
/// `is_error` for a call that was refused or broke, and says how a command
/// ended in a word of its own: `returnCodeInterpretation` in the envelope, or
/// `exit: …` on the first line of a result it cut. A command that returned
/// zero carries neither.
fn zo_command_failed(part: &serde_json::Value) -> bool {
    #[derive(serde::Deserialize)]
    struct Ending {
        #[serde(rename = "returnCodeInterpretation")]
        word: Option<String>,
    }
    let text = |key: &str| part.get(key).and_then(serde_json::Value::as_str);
    let (Some("bash"), Some(kept)) = (text("tool_name"), text("output")) else {
        return false;
    };
    if let Some(cut) = kept.strip_prefix("[bash] ") {
        let notes = cut.lines().next().unwrap_or_default();
        return notes.split(" · ").any(|note| note.starts_with("exit: "));
    }
    serde_json::Deserializer::from_str(kept)
        .into_iter::<Ending>()
        .next()
        .is_some_and(|ending| ending.is_ok_and(|ending| ending.word.is_some()))
}

pub(crate) fn tool_result_turn(
    part: &serde_json::Value,
    at_ms: Option<i64>,
    detail: Detail,
) -> TranscriptTurn {
    let output = part.get("content").or_else(|| part.get("output"));
    let text = match output {
        Some(serde_json::Value::String(text)) => zo_answer(part).unwrap_or_else(|| text.clone()),
        Some(serde_json::Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(value @ serde_json::Value::Object(_)) => {
            serde_json::to_string_pretty(value).unwrap_or_default()
        }
        _ => String::new(),
    };
    let mut tool = transcript_tool(part, true, detail);
    tool.is_error |= zo_command_failed(part);
    TranscriptTurn {
        role: "tool_result".into(),
        text: detail.kept(&text),
        at_ms,
        tool: Some(tool),
        images: images_in(output),
        api_error: None,
    }
}

/// One session document as the conversation reader reads it
/// ([`crate::vault::Format::written_whole`]): the turns of each step, in the
/// document's order — a step that says nothing to a person keeps its place
/// with none, because a step's place is the reader's cursor — and the model
/// and context its newest answer names.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DocumentRead {
    pub steps: Vec<Vec<TranscriptTurn>>,
    /// How many of the steps, from the first, are settled: every one but a
    /// last agent step holding a call whose result is not written yet. Its
    /// CLI writes the result into that same step, so a reader that took the
    /// step now would never read the result; it is held back and read again,
    /// and a step after it settles it.
    pub settled: usize,
    pub model: Option<String>,
    pub usage: Option<TranscriptUsage>,
}

/// An ATIF document ([`crate::vault::Format::AtifDocument`]) read into the
/// window's turns. A `user` step is the person's words. An `agent` step is
/// its thought (`reasoning_content`), its words (`message`), each call it
/// made (`tool_calls`) and what each brought back (`observation.results`),
/// in that order — the parts renamed into the shape the one tool reader
/// reads (`transcript_tool`, `tool_line`, `tool_result_turn`), so a call's
/// kind, edits and file are read where every transcript's are. A
/// `system` step — the prompt and the context the CLI hands its model — is
/// no one's speech and stands with no turns.
///
/// The model is the newest agent step's `model_name`, or the document's
/// `agent.model_name`. The context is the newest agent step's
/// `metrics.prompt_tokens`, cached tokens inside it: ATIF's session total is
/// "the sum of all prompt tokens across all steps, including cached tokens"
/// (NeMo Flow's ATIF types, which follow RFC 0001), and the measured Devin
/// step that wrote both had more prompt than cached tokens. `None` when the
/// text is not such a document — one read while its CLI was writing it, or
/// another shape.
#[must_use]
pub fn document_read(text: &str, detail: Detail) -> Option<DocumentRead> {
    let document: serde_json::Value = serde_json::from_str(text).ok()?;
    let steps = document.get("steps")?.as_array()?;
    let agent_steps = || {
        steps
            .iter()
            .rev()
            .filter(|step| step_source(step) == Some("agent"))
    };
    let named = |value: Option<&serde_json::Value>| {
        value
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    };
    let waiting = steps.last().is_some_and(|step| {
        step_source(step) == Some("agent")
            && step_calls(step)
                .iter()
                .enumerate()
                .any(|(idx, call)| call_result(step, call, idx).is_none())
    });
    Some(DocumentRead {
        steps: steps.iter().map(|step| step_turns(step, detail)).collect(),
        settled: steps.len() - usize::from(waiting),
        model: agent_steps()
            .find_map(|step| named(step.get("model_name").or_else(|| step.get("model"))))
            .or_else(|| named(document.pointer("/agent/model_name"))),
        usage: agent_steps().find_map(|step| {
            let prompt = step
                .pointer("/metrics/prompt_tokens")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let cached = step
                .pointer("/metrics/cached_tokens")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let tokens = prompt.max(cached);
            (tokens > 0).then_some(TranscriptUsage { tokens, window: 0 })
        }),
    })
}

/// Who wrote an ATIF step: `system`, `user` or `agent`.
fn step_source(step: &serde_json::Value) -> Option<&str> {
    step.get("source").and_then(serde_json::Value::as_str)
}

/// The calls an ATIF agent step made.
fn step_calls(step: &serde_json::Value) -> &[serde_json::Value] {
    step.get("tool_calls")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The observation results in an ATIF step.
fn step_results(step: &serde_json::Value) -> &[serde_json::Value] {
    step.pointer("/observation/results")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// What a call brought back, written in its step's `observation`.
fn call_result<'a>(
    step: &'a serde_json::Value,
    call: &serde_json::Value,
    call_index: usize,
) -> Option<&'a serde_json::Value> {
    let results = step_results(step);
    let id = call
        .get("tool_call_id")
        .or_else(|| call.get("call_id"))
        .or_else(|| call.get("id"));
    if let Some(id) = id
        && let Some(found) = results
            .iter()
            .find(|result| result.get("source_call_id") == Some(id))
    {
        return Some(found);
    }
    if step_calls(step).len() == 1
        && results.len() == 1
        && results[0].get("source_call_id").is_none()
    {
        return results.get(call_index);
    }
    None
}

/// The turns of one ATIF step ([`document_read`]).
fn step_turns(step: &serde_json::Value, detail: Detail) -> Vec<TranscriptTurn> {
    let at_ms = moment_of(step);
    let said = |role: &str, text: String| TranscriptTurn {
        role: role.into(),
        text,
        at_ms,
        tool: None,
        images: Vec::new(),
        api_error: None,
    };
    let mut turns = Vec::new();
    match step_source(step) {
        Some("user") => {
            if let Some(raw) = message_text(step.get("message").or_else(|| step.get("content"))) {
                let text = past_the_envelopes(&raw).trim();
                if !text.is_empty() {
                    turns.push(said("user", text.to_string()));
                }
            }
        }
        Some("agent") => {
            turns.extend(
                message_text(step.get("reasoning_content")).map(|text| said("thinking", text)),
            );
            turns.extend(message_text(step.get("message")).map(|text| said("assistant", text)));
            let calls = step_calls(step);
            let mut matched_results = Vec::new();
            for call in calls {
                let call_id = call
                    .get("tool_call_id")
                    .or_else(|| call.get("call_id"))
                    .or_else(|| call.get("id"));
                let name = call.get("function_name").or_else(|| call.get("name"));
                let part = serde_json::json!({
                    "name": name,
                    "arguments": call.get("arguments").or_else(|| call.get("input")).or_else(|| call.get("args")),
                    "call_id": call_id,
                });
                if let Some(turn) = tool_call_turn(&part, at_ms, detail) {
                    turns.push(turn);
                }
            }
            let results = step_results(step);
            for (idx, call) in calls.iter().enumerate() {
                if let Some(result) = call_result(step, call, idx) {
                    matched_results.push(result as *const serde_json::Value);
                    let call_id = call
                        .get("tool_call_id")
                        .or_else(|| call.get("call_id"))
                        .or_else(|| call.get("id"));
                    let name = call.get("function_name").or_else(|| call.get("name"));
                    let part = serde_json::json!({
                        "tool_name": name,
                        "call_id": call_id,
                        "content": result.get("content").or_else(|| result.get("output")),
                        "is_error": result.get("is_error"),
                    });
                    turns.push(tool_result_turn(&part, at_ms, detail));
                }
            }
            for result in results {
                if matched_results.contains(&(result as *const serde_json::Value)) {
                    continue;
                }
                let part = serde_json::json!({
                    "tool_name": result.get("tool_name"),
                    "call_id": result.get("source_call_id"),
                    "content": result.get("content").or_else(|| result.get("output")),
                    "is_error": result.get("is_error"),
                });
                turns.push(tool_result_turn(&part, at_ms, detail));
            }
        }
        _ => {}
    }
    turns
}

/// The model a transcript says wrote it — its newest word, or `None`.
///
/// The window learns a pane's model from a hook payload carrying `model`, and
/// most events carry none: a pane adopted after the fact, or one whose window
/// restarted after the event that said so, wore its mark with no model beside
/// it for the rest of its life. The transcript the conversation already reads
/// says which model wrote every assistant message, and both vendors write it
/// in the same place — inside `message`, under `assistant` for Claude Code and
/// under `message` for zo.
///
/// `<synthetic>` is skipped. Claude Code writes it on the messages it composes
/// itself — an interrupt notice, an API error — and it names nothing a person
/// could have chosen or could switch away from.
#[must_use]
pub fn model_in(chunk: &str) -> Option<String> {
    chunk.lines().rev().find_map(|line| {
        let row: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        model_of(&row)
    })
}

/// The model the newest record written at or after `since_ms` says wrote it
/// — [`model_in`] for what a conversation ran since a moment, such as the
/// one its resumed process started at (t-46882). A record with no time of
/// its own cannot say it is since, and is passed over.
#[must_use]
pub fn model_written_since(chunk: &str, since_ms: i64) -> Option<String> {
    chunk.lines().rev().find_map(|line| {
        let row: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        moment_of(&row)
            .filter(|at| *at >= since_ms)
            .and_then(|_| model_of(&row))
    })
}

/// Whether a row is an Antigravity `PLANNER_RESPONSE` written by the model.
fn is_antigravity_planner(row: &serde_json::Value) -> bool {
    row.get("type").and_then(serde_json::Value::as_str) == Some("PLANNER_RESPONSE")
        && row.get("source").and_then(serde_json::Value::as_str) == Some("MODEL")
}

/// The model one record names, where the vendors write it.
fn model_of(row: &serde_json::Value) -> Option<String> {
    let model = row
        .get("message")
        .and_then(|message| message.get("model"))
        // Codex writes it once per turn, on the turn's own context record.
        .or_else(|| turn_context(row)?.get("model"))
        // Antigravity stamps `model` at the top level of PLANNER_RESPONSE records.
        .or_else(|| {
            is_antigravity_planner(row)
                .then(|| row.get("model"))
                .flatten()
        })?
        .as_str()?
        .trim();
    (!model.is_empty() && !model.starts_with('<')).then(|| model.to_string())
}

/// The spellings of the fields [`usage_in`] looks for, used as a byte filter
/// before any line is parsed.
const USAGE_FIELD: &str = "\"usage\"";
const INPUT_TOKENS_FIELD: &str = "\"input_tokens\"";
const CACHE_READ_TOKENS_FIELD: &str = "\"cache_read_tokens\"";
const OUTPUT_TOKENS_FIELD: &str = "\"output_tokens\"";

/// The context a transcript's last answer stood on — the tokens, and the
/// window they stand in.
///
/// A transcript records what was SPENT, never what the model can hold, so
/// `window` is always 0 here and the page draws the count rather than a
/// ring. The shape is the wire's (`WireUsage`) and zo's channel's on
/// purpose: one chip reads all three roads without branching on which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct TranscriptUsage {
    pub tokens: u64,
    pub window: u64,
}

/// The context one transcript record carried, when the vendor stamped usage.
fn usage_of(row: &serde_json::Value) -> Option<TranscriptUsage> {
    if let Some(usage) = row.get("message").and_then(|message| message.get("usage")) {
        let count = |name: &str| {
            usage
                .get(name)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
        };
        let tokens = count("input_tokens")
            + count("cache_creation_input_tokens")
            + count("cache_read_input_tokens");
        return (tokens > 0).then_some(TranscriptUsage { tokens, window: 0 });
    }
    if is_antigravity_planner(row) {
        let count = |name: &str| {
            row.get(name)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
        };
        let input = count("input_tokens") + count("cache_read_tokens");
        let tokens = if input > 0 {
            input
        } else {
            count("output_tokens")
        };
        return (tokens > 0).then_some(TranscriptUsage { tokens, window: 0 });
    }
    None
}

/// The context the LAST answer in this chunk carried — `input_tokens` plus
/// both cache counts, the same three the wire adds.
///
/// Claude Code and zo stamp it in the same place (`message.usage`, measured
/// against both fixtures) and only on an answer, while Antigravity stamps
/// `input_tokens` / `cache_read_tokens` / `output_tokens` directly on its
/// `PLANNER_RESPONSE` record. A chunk with no such line answers `None` and
/// nothing is drawn.
///
/// The chunk is a quarter of a megabyte and this runs on every read, so the
/// lines that cannot hold the field are turned away by a byte scan before
/// any of them is parsed: parsing all of them a second time (`turns_in`
/// already parsed them once) put a measured third onto the shell suite's
/// wall clock. A line whose prose merely says `"usage"` costs one parse and
/// the walk goes on, so the answer is the same either way.
#[must_use]
pub fn usage_in(chunk: &str) -> Option<TranscriptUsage> {
    chunk
        .lines()
        .rev()
        .filter(|line| {
            line.contains(USAGE_FIELD)
                || line.contains(INPUT_TOKENS_FIELD)
                || line.contains(CACHE_READ_TOKENS_FIELD)
                || line.contains(OUTPUT_TOKENS_FIELD)
        })
        .find_map(|line| {
            let row: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
            usage_of(&row)
        })
}

/// A Codex rollout's `turn_context` payload, for a row that is one.
fn turn_context(row: &serde_json::Value) -> Option<&serde_json::Value> {
    (row.get("type").and_then(serde_json::Value::as_str) == Some("turn_context"))
        .then(|| row.get("payload"))
        .flatten()
}

/// The effort a transcript says its newest turn ran at — its newest word, or
/// `None` where the vendor has not said (t-5637).
///
/// Both vendors write it, in their own places: Claude Code stamps `effort`
/// on every assistant record (and the turn's own `perTurnEffort` beside it,
/// which is the one to read — measured 2026-09-21 on 2.1.278, an `/effort
/// low` typed between two turns put `"effort":"low","perTurnEffort":"low"`
/// on the next record); Codex writes `effort` in each turn's `turn_context`
/// (`gpt-6-astra` / `xhigh` in this machine's rollouts). This is the witness
/// the step-effort seat reads a move's landing off: the CLI's own record of
/// what the request went out at, never the word the window typed.
#[must_use]
pub fn effort_in(chunk: &str) -> Option<String> {
    effort_record_in(chunk).map(|(_, effort)| effort)
}

/// [`effort_in`], with the record that said it: the line itself, which a
/// reader holds to tell a turn that ran since from the same record read
/// twice, whatever word the newer one says (t-81532).
#[must_use]
pub fn effort_record_in(chunk: &str) -> Option<(&str, String)> {
    chunk.lines().rev().find_map(|line| {
        let row: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        let effort = if row.get("type").and_then(serde_json::Value::as_str) == Some("assistant") {
            row.get("perTurnEffort").or_else(|| row.get("effort"))?
        } else {
            turn_context(&row)?.get("effort")?
        };
        let effort = effort.as_str()?.trim();
        (!effort.is_empty()).then(|| (line, effort.to_string()))
    })
}

/// The permission mode a Claude Code transcript says its session is in —
/// its newest word, or `None` where it has not said (t-7538).
///
/// Claude Code writes it in two places, both named `permissionMode`: a
/// `permission-mode` record it re-appends with the session's other
/// metadata, and every user record (measured 2026-09-25 on this machine's
/// 2.1.28x transcripts: one session held 84 `permission-mode` records and
/// 92 user records carrying it). A Shift+Tab inside the pane moves both, so
/// the newest word is the session's mode now — the one an account switch
/// has to start the resumed pane in, or not move the pane at all.
#[must_use]
pub fn permission_mode_in(chunk: &str) -> Option<String> {
    chunk
        .lines()
        .rev()
        .filter(|line| line.contains("\"permissionMode\""))
        .find_map(|line| {
            let row: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
            let mode = row.get("permissionMode")?.as_str()?.trim();
            (!mode.is_empty()).then(|| mode.to_string())
        })
}

/// The effort a Claude Code SESSION stands at — the `effort` its newest
/// assistant record carries, and never the turn's own `perTurnEffort`
/// (t-7538).
///
/// [`effort_in`] reads what the newest turn RAN at, which is the step-effort
/// seat's question; a relaunch asks what the session is SET to. The two part
/// on a turn a keyword raised for itself (`perTurnEffort: "ultracode"` over
/// `effort: "xhigh"`, the fixture below): that word is not a level the CLI's
/// `--effort` takes, and a resumed session started on it would not be the
/// session the person left.
#[must_use]
pub fn session_effort_in(chunk: &str) -> Option<String> {
    chunk
        .lines()
        .rev()
        .filter(|line| line.contains("\"effort\""))
        .find_map(|line| {
            let row: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
            if row.get("type").and_then(serde_json::Value::as_str) != Some("assistant") {
                return None;
            }
            let effort = row.get("effort")?.as_str()?.trim();
            (!effort.is_empty()).then(|| effort.to_string())
        })
}

/// The turns in a stretch of transcript, in the order they were written.
///
/// Complete lines only — the caller reads by byte and stops at the last
/// newline, because a half-written line is not yet a fact. Lines that are not
/// conversation (summaries and meta records) contribute nothing. Tool results
/// carry the vendor's call ID separately from prose; they never impersonate a
/// user message and are expanded only inside their tool cell, whose detail
/// is [`Detail::Clipped`].
#[must_use]
pub fn turns_in(chunk: &str) -> Vec<TranscriptTurn> {
    turns_in_with(chunk, Detail::Clipped)
}

/// [`turns_in`], with a tool's input and result kept as `detail` says — the
/// one reader, for a reader that must mask the whole text before it cuts
/// ([`Detail::Whole`]).
#[must_use]
pub fn turns_in_with(chunk: &str, detail: Detail) -> Vec<TranscriptTurn> {
    turns_of(chunk, detail, Meta::PictureNotes)
}

/// [`turns_in`] with no `isMeta` user line left out, as every reader read a
/// transcript before the conversation view hid a picture's size note: a step's
/// effort judgment counts these lines as the user turns it always counted.
#[must_use]
pub fn turns_in_with_every_meta_line(chunk: &str) -> Vec<TranscriptTurn> {
    turns_of(chunk, Detail::Clipped, Meta::Kept)
}

/// Which `isMeta` user lines a read leaves out.
#[derive(Clone, Copy)]
enum Meta {
    /// Only the size note of a picture a tool returned — its picture rides the
    /// tool result that returned it. Every other meta line stays as it was
    /// written, named for what it is ([`speaker`]): none is the person's speech.
    PictureNotes,
    /// None: every `isMeta` line stays.
    Kept,
}

/// A user line the CLI wrote only to tell the model a returned picture's size
/// or source. Marked `isMeta` and `turnCompanion` (it rides the turn of the
/// result) and carries no queue marker (a scheduled prompt does). A skill's
/// body and a usage notice share those marks, so the last test is that every
/// text part opens with `[Image`.
fn is_picture_note(row: &serde_json::Value, message: &serde_json::Value) -> bool {
    let flag = |key: &str| row.get(key).and_then(serde_json::Value::as_bool) == Some(true);
    if !flag("isMeta")
        || !flag("turnCompanion")
        || row.get("queuePriority").is_some()
        || row.get("queueSkipAttachments").is_some()
    {
        return false;
    }
    let opens_a_picture_note = |text: &str| text.starts_with("[Image");
    match message.get("content") {
        Some(serde_json::Value::String(text)) => opens_a_picture_note(text),
        Some(serde_json::Value::Array(parts)) => {
            !parts.is_empty()
                && parts.iter().all(|part| {
                    part.get("text")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(opens_a_picture_note)
                })
        }
        _ => false,
    }
}

/// How Claude Code opens the body of a skill it hands the model: the line
/// names the skill's folder (shape from this machine's transcripts, 2.1.3xx).
const SKILL_BODY_OPENS: &str = "Base directory for this skill:";

/// What the first line of a hook's feedback to the model says after the hook's
/// event — `Stop hook feedback:` (the same transcripts).
const HOOK_FEEDBACK: &str = "hook feedback";

/// Who a line speaks as, for the turn it makes. A compaction's summary is the
/// CLI handing itself what came before (`isCompactSummary`), written as the
/// person's line; a read that leaves the meta lines out names it `summary`,
/// so the conversation draws one quiet line rather than the person's bubble
/// (2026-11-06 — on the person's page, none of six bubbles was theirs).
///
/// The other lines the CLI writes for the model (`isMeta`) are nobody's speech
/// either, and the same read names each by what it is (2026-11-10 — a skill's
/// whole body stood on the person's page as their own bubble): a skill's body
/// `skill_note`, a hook's feedback `hook_note`, anything else — another
/// session's message, a usage notice, a scheduled prompt's text — `cli_note`.
/// `text` is the line's words as the turn will carry them. A read that keeps
/// every meta line counts each where it always did.
fn speaker<'kind>(kind: &'kind str, row: &serde_json::Value, text: &str, meta: Meta) -> &'kind str {
    let flag = |key: &str| row.get(key).and_then(serde_json::Value::as_bool) == Some(true);
    match meta {
        Meta::PictureNotes if kind == "user" && flag("isCompactSummary") => "summary",
        Meta::PictureNotes if kind == "user" && flag("isMeta") => {
            if text.starts_with(SKILL_BODY_OPENS) {
                "skill_note"
            } else if text
                .lines()
                .next()
                .is_some_and(|line| line.contains(HOOK_FEEDBACK))
            {
                "hook_note"
            } else {
                "cli_note"
            }
        }
        _ => kind,
    }
}

fn is_antigravity_tool_output(kind: &str, row: &serde_json::Value) -> bool {
    let has_body = row.get("content").or_else(|| row.get("output")).is_some();
    if !has_body {
        return false;
    }
    kind == "GENERIC"
        || (row.get("step_index").is_some()
            && !kind.is_empty()
            && kind.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
}

fn antigravity_tool_result_turn(
    kind: &str,
    row: &serde_json::Value,
    at_ms: Option<i64>,
    detail: Detail,
) -> TranscriptTurn {
    let status_err = matches!(
        row.get("status").and_then(serde_json::Value::as_str),
        Some("ERROR" | "FAILED")
    );
    let mut turn = tool_result_turn(row, at_ms, detail);
    if let Some(tool) = turn.tool.as_mut() {
        if tool.name.is_empty() && kind != "GENERIC" {
            tool.name = kind.to_string();
            tool.kind = tool_kind(kind, None);
        }
        if status_err {
            tool.is_error = true;
        }
    }
    turn
}

fn pty_block_call_id(
    command: &str,
    output: &str,
    exit_code: Option<i32>,
    at_ms: Option<i64>,
) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    };
    mix(command.as_bytes());
    mix(output.as_bytes());
    mix(&exit_code.unwrap_or(-1).to_le_bytes());
    mix(&at_ms.unwrap_or(-1).to_le_bytes());
    format!("pty-{hash:016x}")
}

/// Converts a terminal/SSH/CLI command + output block into canonical
/// [`TranscriptTurn`]s (`"tool"` for the command when non-empty, followed by
/// `"tool_result"` for the output/exit status), sharing a deterministic `call_id`
/// with zero schema duplication.
#[must_use]
pub fn pty_block_turns(
    command: &str,
    output: &str,
    exit_code: Option<i32>,
    at_ms: Option<i64>,
) -> Vec<TranscriptTurn> {
    pty_block_turns_with(command, output, exit_code, at_ms, Detail::Clipped)
}

/// [`pty_block_turns`], keeping command input and output according to `detail`.
#[must_use]
pub fn pty_block_turns_with(
    command: &str,
    output: &str,
    exit_code: Option<i32>,
    at_ms: Option<i64>,
    detail: Detail,
) -> Vec<TranscriptTurn> {
    let cmd = command.trim();
    let is_error = exit_code.is_some_and(|code| code != 0);
    let has_output = !output.trim().is_empty();
    if cmd.is_empty() && !has_output && !is_error {
        return Vec::new();
    }
    let call_id = pty_block_call_id(cmd, output, exit_code, at_ms);
    let mut turns = Vec::with_capacity(2);
    if !cmd.is_empty() {
        turns.push(TranscriptTurn {
            role: "tool".into(),
            text: format!("Bash · {}", clamp(cmd)),
            at_ms,
            tool: Some(TranscriptTool {
                call_id: call_id.clone(),
                name: "Bash".into(),
                kind: "bash".into(),
                input: detail.kept(cmd),
                is_error,
                edits: Vec::new(),
                file: None,
                facts: None,
            }),
            images: Vec::new(),
            api_error: None,
        });
    }
    if has_output || exit_code.is_some() {
        let result_text = if has_output {
            detail.kept(output)
        } else if let Some(code) = exit_code.filter(|code| *code != 0) {
            format!("Exit code {code}")
        } else {
            String::new()
        };
        turns.push(TranscriptTurn {
            role: "tool_result".into(),
            text: result_text,
            at_ms,
            tool: Some(TranscriptTool {
                call_id,
                name: "Bash".into(),
                kind: "bash".into(),
                input: String::new(),
                is_error,
                edits: Vec::new(),
                file: None,
                facts: None,
            }),
            images: Vec::new(),
            api_error: None,
        });
    }
    turns
}

fn turns_of(chunk: &str, detail: Detail, meta: Meta) -> Vec<TranscriptTurn> {
    let mut turns = Vec::new();
    for line in chunk.lines() {
        let Ok(row) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match row.get("type").and_then(serde_json::Value::as_str) {
            Some("USER_INPUT") => {
                let at_ms = moment_of(&row);
                if let Some(raw) = message_text(row.get("content")) {
                    let text = past_the_envelopes(user_request_in(&raw)).trim();
                    if !text.is_empty() {
                        turns.push(TranscriptTurn {
                            role: "user".into(),
                            text: text.to_string(),
                            at_ms,
                            tool: None,
                            images: Vec::new(),
                            api_error: None,
                        });
                    }
                }
                continue;
            }
            Some("PLANNER_RESPONSE") => {
                if row.get("source").and_then(serde_json::Value::as_str) == Some("MODEL") {
                    let at_ms = moment_of(&row);
                    if let Some(thought) = row
                        .get("thinking")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|thought| !thought.is_empty())
                    {
                        turns.push(TranscriptTurn {
                            role: "thinking".into(),
                            text: thought.to_string(),
                            at_ms,
                            tool: None,
                            images: Vec::new(),
                            api_error: None,
                        });
                    }
                    if let Some(text) = message_text(row.get("content")) {
                        turns.push(TranscriptTurn {
                            role: "assistant".into(),
                            text,
                            at_ms,
                            tool: None,
                            images: Vec::new(),
                            api_error: None,
                        });
                    }
                    if let Some(calls) = row.get("tool_calls").and_then(serde_json::Value::as_array)
                    {
                        for call in calls {
                            if let Some(turn) = tool_call_turn(call, at_ms, detail) {
                                turns.push(turn);
                            }
                        }
                    }
                }
                continue;
            }
            Some("SYSTEM_MESSAGE") => continue,
            Some(kind) if is_antigravity_tool_output(kind, &row) => {
                let at_ms = moment_of(&row);
                turns.push(antigravity_tool_result_turn(kind, &row, at_ms, detail));
                continue;
            }
            _ => {}
        }
        let response = (row.get("type").and_then(serde_json::Value::as_str)
            == Some("response_item"))
        .then(|| row.get("payload"))
        .flatten();
        if let Some(payload) = response {
            let at_ms = moment_of(&row);
            match payload.get("type").and_then(serde_json::Value::as_str) {
                Some("function_call" | "custom_tool_call") => {
                    if let Some(text) = tool_line(payload) {
                        turns.push(TranscriptTurn {
                            role: "tool".into(),
                            text,
                            at_ms,
                            tool: Some(transcript_tool(payload, false, detail)),
                            images: Vec::new(),
                            api_error: None,
                        });
                    }
                    continue;
                }
                Some("function_call_output" | "custom_tool_call_output") => {
                    turns.push(tool_result_turn(payload, at_ms, detail));
                    continue;
                }
                Some("reasoning") => {
                    // Only the provider's displayed summaries, never its
                    // encrypted reasoning or internal metadata.
                    if let Some(summary) = message_text(payload.get("summary")) {
                        turns.push(TranscriptTurn {
                            role: "thinking".into(),
                            text: summary,
                            at_ms,
                            tool: None,
                            images: Vec::new(),
                            api_error: None,
                        });
                    }
                    continue;
                }
                Some("message") => {}
                _ => continue,
            }
        }
        let message = response.unwrap_or_else(|| row.get("message").unwrap_or(&row));
        // Who is speaking. Claude Code stamps the speaker on the line itself
        // (`type: user|assistant`); zo's session store stamps every
        // conversation line `message` and keeps the speaker on the message
        // (`role`), with tool results as a `tool` role of their own and
        // harness reminders as `system` — neither is somebody speaking.
        let kind = match row
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
        {
            kind @ ("user" | "assistant") => kind,
            "message" | "vault" | "response_item" => message
                .get("role")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default(),
            _ => continue,
        };
        if kind != "user" && kind != "assistant" && kind != "tool" {
            continue;
        }
        // zo's native mail reminder opens a system turn. Its stored user
        // envelope is transport, not a person's contribution, just like the
        // harness's system messages omitted above.
        if kind == "user" && row.get("origin").and_then(serde_json::Value::as_str) == Some("notice")
        {
            continue;
        }
        // The size note of a picture a tool returned is written for the model, not
        // by the person; its picture rides the tool result that returned it.
        if kind == "user"
            && match meta {
                Meta::PictureNotes => is_picture_note(&row, message),
                Meta::Kept => false,
            }
        {
            continue;
        }
        // The parts of the message: `content` for Claude Code, `blocks` for zo.
        let content = message.get("content").or_else(|| message.get("blocks"));
        let at_ms = moment_of(&row);
        // What the line recorded of its result ([`ToolFacts`]) is the line's,
        // not one part's: it is read for a line that carries one result, as
        // Claude Code writes them, and for no other.
        let results = content
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter(|part| {
                part.get("type").and_then(serde_json::Value::as_str) == Some("tool_result")
            })
            .count();
        let facts = if results == 1 {
            facts_in(
                row.get("toolUseResult")
                    .or_else(|| row.get("tool_use_result")),
            )
        } else {
            None
        };
        // Reasoning first — it precedes the answer it led to — as its own
        // turns; the answer's text is read from the parts that are not it.
        let mut spoken = Vec::new();
        for part in content
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            if part.get("type").and_then(serde_json::Value::as_str) == Some("tool_result") {
                let mut turn = tool_result_turn(part, at_ms, detail);
                if let Some(tool) = turn.tool.as_mut() {
                    tool.facts.clone_from(&facts);
                }
                turns.push(turn);
                continue;
            }
            match reasoning_text(part) {
                Some(thought) if kind == "assistant" => turns.push(TranscriptTurn {
                    role: "thinking".to_string(),
                    text: thought,
                    at_ms,
                    tool: None,
                    images: Vec::new(),
                    api_error: None,
                }),
                // A steer zo stored is the person's words behind a line for
                // the model: the words stay, the line goes.
                _ if kind == "user" => match part
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .and_then(steered_words)
                {
                    Some(words) if words.is_empty() => {}
                    Some(words) => {
                        let mut kept = part.clone();
                        kept["text"] = serde_json::Value::String(words);
                        spoken.push(kept);
                    }
                    None => spoken.push(part.clone()),
                },
                _ => spoken.push(part.clone()),
            }
        }
        let said = match content {
            Some(serde_json::Value::Array(_)) => Some(serde_json::Value::Array(spoken)),
            other => other.cloned(),
        };
        let images = if kind == "user" {
            images_in(content)
        } else {
            Vec::new()
        };
        if let Some(text) =
            message_text(said.as_ref()).or_else(|| (!images.is_empty()).then(String::new))
        {
            // A person's turn may be the CLI's own plumbing replayed rather
            // than anything they said: a slash command reaches the transcript
            // as its caveat, its name, its message, its args and its stdout,
            // each as a turn of its own. The hook's `prompt` road has stripped
            // these since it was written (`prompt_in_parsed`); the transcript
            // the conversation page reads never did, so every one of them
            // stood in the conversation wearing the person's voice.
            let text = if kind == "user" {
                past_the_envelopes(&text)
            } else {
                text.as_str()
            };
            let text = text.trim();
            if !text.is_empty() || !images.is_empty() {
                turns.push(TranscriptTurn {
                    role: speaker(kind, &row, text, meta).to_string(),
                    text: text.to_string(),
                    at_ms,
                    tool: None,
                    images,
                    api_error: api_error_in(&row),
                });
            }
        }
        for part in content
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            if part.get("type").and_then(serde_json::Value::as_str) != Some("tool_use") {
                continue;
            }
            if let Some(said) = tool_line(part) {
                turns.push(TranscriptTurn {
                    role: "tool".to_string(),
                    text: said,
                    at_ms,
                    tool: Some(transcript_tool(part, false, detail)),
                    images: Vec::new(),
                    api_error: None,
                });
            }
        }
    }
    turns
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(edit: &TranscriptEdit) -> Vec<(&str, &str, Option<u32>, Option<u32>)> {
        edit.lines
            .iter()
            .map(|line| (line.kind.as_ref(), line.text.as_str(), line.old, line.new))
            .collect()
    }

    #[test]
    fn an_error_where_the_answer_goes_says_which_error_it_is() {
        let line = |marks: &str| {
            format!(
                r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"text","text":"You've hit your session limit"}}]}}{marks}}}"#
            )
        };
        let kind = |marks: &str| turns_in(&line(marks))[0].api_error.clone();
        assert_eq!(
            kind(r#","error":"rate_limit","isApiErrorMessage":true"#).as_deref(),
            Some("rate_limit")
        );
        // The stream spells the mark its own way.
        assert_eq!(
            kind(r#","error":"authentication_failed","is_api_error_message":true"#).as_deref(),
            Some("authentication_failed")
        );
        assert_eq!(
            kind(r#","isApiErrorMessage":true"#).as_deref(),
            Some("unknown")
        );
        // The same words said by the model are an answer.
        assert_eq!(kind(""), None);
        assert_eq!(kind(r#","error":"rate_limit""#), None);
    }

    /// A line's inline payloads step aside (t-6323 A8): each base64 run under
    /// `data` or `base64` becomes a place in the file — `"<offset>:<len>"`
    /// counted from where the bytes began — and the line around it is still
    /// the JSON it was. A short run, a quote escaped inside a string and a
    /// line with nothing to set aside are left as they are.
    #[test]
    fn a_lines_payloads_step_aside_and_leave_their_place_in_the_file() {
        let payload = "iVBORw0KGgo".repeat(40);
        let line = format!(
            "{{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{{\"content\":[{{\"tool_use_id\":\"t1\",\"type\":\"tool_result\",\"content\":[{{\"type\":\"image\",\"source\":{{\"type\":\"base64\",\"media_type\":\"image/png\",\"data\":\"{payload}\"}}}}]}}]}},\"toolUseResult\":{{\"type\":\"image\",\"file\":{{\"base64\":\"{payload}\",\"type\":\"image/png\"}}}}}}\n"
        );
        let base: u64 = 1000;
        let read = elide_payloads(line.as_bytes(), base);
        let read = std::str::from_utf8(&read).unwrap();
        assert!(
            read.len() < 400,
            "both copies stepped aside: {} bytes left",
            read.len()
        );
        let row: serde_json::Value = serde_json::from_str(read.trim()).expect("still JSON");
        let at = row["message"]["content"][0]["content"][0]["source"][PAYLOAD_AT_KEY]
            .as_str()
            .unwrap();
        let (offset, len) = at.split_once(':').unwrap();
        let (offset, len): (usize, usize) = (offset.parse().unwrap(), len.parse().unwrap());
        let base = usize::try_from(base).unwrap();
        assert_eq!(
            &line[offset - base..offset - base + len],
            payload,
            "the place is the payload's"
        );
        assert!(is_payload(payload.as_bytes()) && !is_payload(b"a\"b"));
        // The turn says its image by that place.
        let turns = turns_in(read);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].role, "tool_result");
        assert_eq!(
            turns[0].images,
            vec![TranscriptImage {
                media_type: "image/png".into(),
                at: at.to_string()
            }]
        );
        // Left alone: a short run, a digest a person reads, an escaped quote,
        // a plain line.
        let short = r#"{"source":{"data":"QUJD"}}"#;
        assert!(matches!(
            elide_payloads(short.as_bytes(), 0),
            std::borrow::Cow::Borrowed(_)
        ));
        let digest = format!(r#"{{"data":"{}"}}"#, "9f86d081".repeat(8));
        assert!(matches!(
            elide_payloads(digest.as_bytes(), 0),
            std::borrow::Cow::Borrowed(_)
        ));
        let quoted = format!(r#"{{"text":"say \"data\":\"{payload}\" here"}}"#);
        assert_eq!(&*elide_payloads(quoted.as_bytes(), 0), quoted.as_bytes());
    }

    #[test]
    fn non_image_data_survives_payload_elision_even_beside_an_image() {
        let payload = "iVBORw0KGgo".repeat(40);
        for key in ["data", "base64"] {
            let line = serde_json::json!({
                "type": "assistant",
                "message": {"content": [
                    {"type": "tool_use", "name": "Write", "id": "t1", "input": {key: payload}},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": payload}}
                ]}
            }).to_string();
            let elided = elide_payloads(line.as_bytes(), 0);
            let row: serde_json::Value = serde_json::from_slice(&elided).expect("JSON");
            assert_eq!(row["message"]["content"][0]["input"][key], payload);
            assert_eq!(row["message"]["content"][1]["source"]["data"], "");
        }
        let ordinary = serde_json::json!({"data": "a".repeat(PAYLOAD_ELIDE_MIN * 2)}).to_string();
        assert_eq!(
            &*elide_payloads(ordinary.as_bytes(), 0),
            ordinary.as_bytes()
        );
    }

    /// A person's pasted image is on their turn, and a message that is only
    /// an image is still their turn — with no words.
    #[test]
    fn a_persons_image_is_on_their_turn_even_with_no_words() {
        let payload = "R0lGODlh".repeat(40);
        let both = format!(
            "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"[Image #1] 이거 봐\"}},{{\"type\":\"image\",\"source\":{{\"type\":\"base64\",\"media_type\":\"image/gif\",\"data\":\"{payload}\"}}}}]}}}}\n"
        );
        let only = format!(
            "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"image\",\"source\":{{\"type\":\"base64\",\"media_type\":\"image/jpeg\",\"data\":\"{payload}\"}}}}]}}}}\n"
        );
        let text = format!("{both}{only}");
        let read = elide_payloads(text.as_bytes(), 0);
        let turns = turns_in(std::str::from_utf8(&read).unwrap());
        assert_eq!(turns.len(), 2);
        assert_eq!(
            (turns[0].role.as_str(), turns[0].text.as_str()),
            ("user", "[Image #1] 이거 봐")
        );
        assert_eq!(turns[0].images[0].media_type, "image/gif");
        assert_eq!((turns[1].text.as_str(), turns[1].images.len()), ("", 1));
        // An image nobody set aside has no place to be fetched from.
        assert!(turns_in(&both).iter().all(|turn| turn.images.is_empty()));
    }

    #[test]
    fn a_claude_edit_is_a_snippet_diff_with_blank_gutters() {
        let edits = edits_in(
            "Edit",
            Some(&serde_json::json!({
                "file_path": "/repo/a.rs",
                "old_string": "fn a() {}\nfn b() {}",
                "new_string": "fn a() {}\nfn c() {}"
            })),
        );
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].path, "/repo/a.rs");
        assert_eq!(
            rows(&edits[0]),
            vec![
                ("ctx", "fn a() {}", None, None),
                ("del", "fn b() {}", None, None),
                ("add", "fn c() {}", None, None),
            ]
        );
        assert_eq!(edits[0].truncated, 0);
    }

    #[test]
    fn a_write_is_every_line_added_and_numbered_from_the_top() {
        let edits = edits_in(
            "Write",
            Some(&serde_json::json!({"file_path": "/repo/new.rs", "content": "one\ntwo\nthree"})),
        );
        assert_eq!(
            rows(&edits[0]),
            vec![
                ("add", "one", None, Some(1)),
                ("add", "two", None, Some(2)),
                ("add", "three", None, Some(3)),
            ]
        );
    }

    #[test]
    fn a_multi_edit_is_one_diff_per_edit_and_a_notebook_edit_is_its_new_source() {
        let edits = edits_in(
            "MultiEdit",
            Some(&serde_json::json!({
                "file_path": "/repo/a.rs",
                "edits": [
                    {"old_string": "x", "new_string": "y"},
                    {"old_string": "p", "new_string": "q"},
                    {"old_string": "same", "new_string": "same"}
                ]
            })),
        );
        assert_eq!(edits.len(), 2, "an edit that changes nothing draws nothing");
        assert_eq!(
            rows(&edits[1]),
            vec![("del", "p", None, None), ("add", "q", None, None)]
        );
        let notebook = edits_in(
            "NotebookEdit",
            Some(&serde_json::json!({"notebook_path": "/repo/n.ipynb", "new_source": "print(1)"})),
        );
        assert_eq!(notebook[0].path, "/repo/n.ipynb");
        assert_eq!(rows(&notebook[0]), vec![("add", "print(1)", None, Some(1))]);
    }

    #[test]
    fn zo_and_gemini_edit_shapes_read_the_same_way() {
        // zo's session store writes the arguments as a STRING, under `path`,
        // camelCase accepted.
        let zo = edits_in(
            "edit_file",
            Some(&serde_json::json!(
                "{\"path\":\"src/main.rs\",\"oldString\":\"a\",\"newString\":\"b\"}"
            )),
        );
        assert_eq!(zo[0].path, "src/main.rs");
        assert_eq!(
            rows(&zo[0]),
            vec![("del", "a", None, None), ("add", "b", None, None)]
        );
        let gemini = edits_in(
            "replace",
            Some(&serde_json::json!({"file_path": "lib.ts", "old_string": "a", "new_string": "b"})),
        );
        assert_eq!(gemini[0].path, "lib.ts");
        let written = edits_in(
            "write_file",
            Some(&serde_json::json!({"path": "notes.md", "content": "# hi"})),
        );
        assert_eq!(rows(&written[0]), vec![("add", "# hi", None, Some(1))]);
    }

    #[test]
    fn a_codex_patch_reads_update_add_move_and_delete() {
        let patch = "*** Begin Patch\n*** Update File: src/a.rs\n*** Move to: src/b.rs\n@@ fn main\n ctx\n-old\n+new\n*** Add File: src/c.rs\n+line one\n+line two\n*** Delete File: src/d.rs\n*** End Patch\n";
        let edits = edits_in("apply_patch", Some(&serde_json::json!(patch)));
        assert_eq!(
            edits
                .iter()
                .map(|edit| edit.path.as_str())
                .collect::<Vec<_>>(),
            vec!["src/a.rs", "src/c.rs", "src/d.rs"]
        );
        assert_eq!(
            rows(&edits[0]),
            vec![
                ("meta", "*** Move to: src/b.rs", None, None),
                ("hunk", "@@ fn main", None, None),
                ("ctx", "ctx", None, None),
                ("del", "old", None, None),
                ("add", "new", None, None),
            ]
        );
        assert_eq!(
            rows(&edits[1]),
            vec![
                ("add", "line one", None, Some(1)),
                ("add", "line two", None, Some(2))
            ]
        );
        assert_eq!(
            rows(&edits[2]),
            vec![("meta", "*** Delete File: src/d.rs", None, None)]
        );
        // The same patch as a function call's argument object, and as a
        // shell argv — the two other ways Codex writes it.
        let as_arguments = edits_in("apply_patch", Some(&serde_json::json!({"input": patch})));
        assert_eq!(as_arguments.len(), 3);
        let as_shell = edits_in(
            "shell",
            Some(&serde_json::json!({"command": ["apply_patch", patch]})),
        );
        assert_eq!(as_shell.len(), 3);
    }

    #[test]
    fn a_codex_exec_script_carries_its_patch_as_a_string_literal() {
        let script = "const r = await Promise.all([\n  text(await tools.apply_patch(\"*** Begin Patch\\n*** Update File: a.rs\\n-x \\\"q\\\"\\n+y\\n*** End Patch\")),\n  tools.exec_command({cmd: \"ls\"})\n]);";
        let edits = edits_in("exec", Some(&serde_json::json!(script)));
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].path, "a.rs");
        assert_eq!(
            rows(&edits[0]),
            vec![("del", "x \"q\"", None, None), ("add", "y", None, None)]
        );
    }

    #[test]
    fn a_long_write_is_clipped_and_says_how_much_was_left_out() {
        let content: String = (1..=EDIT_DIFF_LINES + 25)
            .map(|n| format!("l{n}\n"))
            .collect();
        let edits = edits_in(
            "Write",
            Some(&serde_json::json!({"file_path": "big", "content": content})),
        );
        assert_eq!(edits[0].lines.len(), EDIT_DIFF_LINES);
        assert_eq!(edits[0].truncated, 25);
    }

    #[test]
    fn reads_searches_and_commands_carry_no_edit() {
        assert!(edits_in("Read", Some(&serde_json::json!({"file_path": "a"}))).is_empty());
        assert!(edits_in("Grep", Some(&serde_json::json!({"pattern": "x"}))).is_empty());
        assert!(edits_in("Bash", Some(&serde_json::json!({"command": "cargo test"}))).is_empty());
        assert!(edits_in("Edit", None).is_empty());
    }

    #[test]
    fn a_transcript_tool_turn_rides_its_edits() {
        let chunk = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"e1","name":"Edit","input":{"file_path":"/repo/a.rs","old_string":"a","new_string":"b"}}]}}"#;
        let turns = turns_in(chunk);
        let tool = turns[0].tool.as_ref().expect("a tool turn");
        assert_eq!(tool.edits.len(), 1);
        assert_eq!(tool.edits[0].path, "/repo/a.rs");
        let json = serde_json::to_value(&turns[0]).expect("serializes");
        assert_eq!(json["tool"]["edits"][0]["lines"][0]["kind"], "del");
        assert!(
            json["tool"]["edits"][0].get("truncated").is_none(),
            "zero is left off the wire"
        );
    }

    /// What a result recorded of itself rides its turn (t-22100): a page
    /// fetched carries the HTTP status and size Claude Code wrote beside it —
    /// `toolUseResult` in a session file, `tool_use_result` on its stream —
    /// and the page says 「200 · 256 KB」 from them, not from the words the
    /// model wrote about the page. A result that recorded no such numbers,
    /// a status no HTTP code, and a line of two results carry none.
    #[test]
    fn a_result_carries_the_facts_its_line_recorded() {
        use serde_json::json;
        let result = |record: serde_json::Value, key: &str| {
            let mut line = json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "f1", "content": "24 products."}
            ]}});
            line[key] = record;
            turns_in(&format!("{line}\n"))
                .remove(0)
                .tool
                .expect("a result turn")
        };
        let fetched = json!({
            "bytes": 262_144, "code": 200, "codeText": "OK", "result": "…",
            "durationMs": 3912, "url": "https://example.com/products"
        });
        let want = Some(ToolFacts {
            status: Some(200),
            bytes: Some(262_144),
        });
        assert_eq!(result(fetched.clone(), "toolUseResult").facts, want);
        assert_eq!(result(fetched, "tool_use_result").facts, want);
        // A shell's record names no status and no size.
        let shell = json!({"stdout": "", "stderr": "", "interrupted": false});
        assert_eq!(result(shell, "toolUseResult").facts, None);
        // A code no HTTP status is none; the size still stands.
        let odd = json!({"code": 1, "bytes": 10});
        let sized = Some(ToolFacts {
            status: None,
            bytes: Some(10),
        });
        assert_eq!(result(odd, "toolUseResult").facts, sized);
        // Two results on one line: the line's record is not one of theirs.
        let two = json!({"type": "user", "toolUseResult": {"code": 200, "bytes": 5},
        "message": {"content": [
            {"type": "tool_result", "tool_use_id": "a", "content": "one"},
            {"type": "tool_result", "tool_use_id": "b", "content": "two"}
        ]}});
        let both = turns_in(&format!("{two}\n"));
        assert_eq!(both.len(), 2);
        for turn in &both {
            assert_eq!(
                turn.tool.as_ref().map(|tool| tool.facts.clone()),
                Some(None)
            );
        }
        // And it rides the wire as the page reads it — left off when there is none.
        let gone = result(json!({"code": 404, "bytes": 2048}), "toolUseResult");
        let wire = serde_json::to_value(gone).expect("serializes");
        assert_eq!(wire["facts"], json!({"status": 404, "bytes": 2048}));
        let quiet = result(json!({"stdout": ""}), "toolUseResult");
        let bare = serde_json::to_value(quiet).expect("serializes");
        assert!(bare.get("facts").is_none());
    }

    /// The word a step is drawn by comes with the call, from the one table
    /// (t-15682): the page reads `tool.kind` and holds no list of vendor names,
    /// so a name only this side knows (`ViewFile`) is a read there too, a search
    /// of the web is not a fetch, and zo's deferred tools — handed through one
    /// wrapper — are the tool the wrapper names.
    #[test]
    fn a_call_carries_the_kind_its_tool_reduces_to() {
        use serde_json::json;
        let turn_of = |name: &str, input: serde_json::Value| {
            let call = json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": "k1", "name": name, "input": input}
            ]}});
            turns_in(&format!("{call}\n")).remove(0)
        };
        let kind_of = |name: &str, input: serde_json::Value| {
            turn_of(name, input).tool.expect("a tool turn").kind
        };
        assert_eq!(kind_of("Read", json!({"file_path": "/w/a.rs"})), "read");
        assert_eq!(kind_of("read_file", json!({"path": "src/e.rs"})), "read");
        assert_eq!(kind_of("ViewFile", json!({"path": "src/e.rs"})), "read");
        assert_eq!(kind_of("Bash", json!({"command": "ls"})), "bash");
        assert_eq!(
            kind_of("WebSearch", json!({"query": "list keys"})),
            "websearch"
        );
        assert_eq!(
            kind_of("WebFetch", json!({"url": "https://example.com"})),
            "web"
        );
        // A tool the table has no word for travels as its own.
        assert_eq!(
            kind_of("mcp__linear__create_issue", json!({})),
            "mcp__linear__create_issue"
        );
        // zo hands its deferred tools through one wrapper; the call is the
        // tool it names, as the page already read it.
        assert_eq!(
            kind_of(
                "CapabilityInvoke",
                json!({"name": "WebSearch", "input": {"query": "x"}})
            ),
            "websearch"
        );
        // And it rides the wire, where the page reads it.
        let wire = serde_json::to_value(turn_of("Read", json!({"file_path": "/w/a.rs"})))
            .expect("serializes");
        assert_eq!(wire["tool"]["kind"], "read");
    }

    #[test]
    fn a_call_names_the_file_it_read_or_wrote_and_where_as_it_said_it() {
        use serde_json::json;
        // Claude Code's Read: the file and its window, in the CLI's own count.
        let read = file_in(
            "Read",
            Some(&json!({"file_path": "/w/a.rs", "offset": 10930, "limit": 480})),
        )
        .expect("a read names its file");
        assert_eq!(
            read,
            TranscriptFile {
                path: "/w/a.rs".into(),
                offset: Some(10930),
                limit: Some(480),
                search: None,
            }
        );
        // An edit is found by the text it wrote; a multi-edit by its first.
        let edit = file_in(
            "Edit",
            Some(&json!({"file_path": "/w/b.rs", "old_string": "a", "new_string": "let fixed = true;"})),
        )
        .expect("an edit names its file");
        assert_eq!(edit.search.as_deref(), Some("let fixed = true;"));
        assert_eq!((edit.offset, edit.limit), (None, None));
        let multi = file_in(
            "MultiEdit",
            Some(&json!({"file_path": "/w/c.rs", "edits": [{"old_string": "x", "new_string": "y = 1"}]})),
        )
        .expect("a multi-edit names its file");
        assert_eq!(multi.search.as_deref(), Some("y = 1"));
        // A write opens at the top; zo's read names its file `path`.
        let write = file_in(
            "Write",
            Some(&json!({"file_path": "/w/d.rs", "content": "x"})),
        )
        .expect("a write names its file");
        assert_eq!((write.search, write.offset), (None, None));
        let zo = file_in(
            "read_file",
            Some(&json!({"path": "src/e.rs", "offset": 0, "limit": 20})),
        )
        .expect("zo's read names its file");
        assert_eq!(
            (zo.path.as_str(), zo.offset, zo.limit),
            ("src/e.rs", Some(0), Some(20))
        );
        // A search names a directory and a command a line: no file.
        assert_eq!(
            file_in("Grep", Some(&json!({"pattern": "x", "path": "/w"}))),
            None
        );
        assert_eq!(
            file_in("Bash", Some(&json!({"command": "cat /w/a.rs"}))),
            None
        );
        // A patch's files are its diff's, not one path to open.
        assert_eq!(
            file_in("apply_patch", Some(&json!("*** Begin Patch"))),
            None
        );
        // A long new text is searched by its start.
        let long = "x".repeat(FILE_SEARCH_CHARS * 2);
        let searched = file_in(
            "Edit",
            Some(&json!({"file_path": "/w/f.rs", "new_string": long})),
        )
        .and_then(|file| file.search)
        .expect("an edit's text is searched");
        assert_eq!(searched.chars().count(), FILE_SEARCH_CHARS);
        // And the transcript's own turn carries it.
        let call = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "Read", "input": {"file_path": "/w/a.rs", "offset": 5}}
        ]}});
        let turns = turns_in(&format!("{call}\n"));
        assert_eq!(
            turns[0]
                .tool
                .as_ref()
                .and_then(|tool| tool.file.as_ref())
                .and_then(|file| file.offset),
            Some(5)
        );
    }

    #[test]
    fn tool_details_preserve_command_and_output_whitespace() {
        let input = "  printf 'value'\n";
        let output = "\n  indented output  \n";
        let call = serde_json::json!({"type":"assistant","message":{"content":[{
            "type":"tool_use","id":"exact","name":"Bash","input":{"command":input}
        }]}});
        let result = serde_json::json!({"type":"user","message":{"content":[{
            "type":"tool_result","tool_use_id":"exact","content":output
        }]}});
        let turns = turns_in(&format!("{call}\n{result}\n"));
        assert_eq!(turns[0].tool.as_ref().unwrap().input, input);
        assert_eq!(turns[1].text, output);
    }

    #[test]
    fn codex_response_items_share_the_tool_cell_contract_without_internal_metadata() {
        let source = [
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"go"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"custom_tool_call","id":"record-a","call_id":"call-a","name":"functions.exec","input":"text(1);\ntext(2);"}}"#,
            r#"{"type":"response_item","payload":{"type":"custom_tool_call_output","id":"record-b","call_id":"call-a","output":"1\n2"}}"#,
            r#"{"type":"response_item","payload":{"type":"reasoning","summary":[{"type":"summary_text","text":"Visible summary"}],"encrypted_content":"not-display-content"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}}"#,
        ].join("\n");
        let turns = turns_in(&source);
        assert_eq!(
            turns
                .iter()
                .map(|turn| turn.role.as_str())
                .collect::<Vec<_>>(),
            ["user", "tool", "tool_result", "thinking", "assistant"]
        );
        assert_eq!(turns[1].tool.as_ref().unwrap().call_id, "call-a");
        assert_eq!(turns[2].tool.as_ref().unwrap().call_id, "call-a");
        assert_eq!(turns[1].tool.as_ref().unwrap().input, "text(1);\ntext(2);");
        assert_eq!(turns[3].text, "Visible summary");
        assert!(
            !serde_json::to_string(&turns)
                .unwrap()
                .contains("not-display-content")
        );
    }

    #[test]
    fn a_meta_line_the_cli_writes_for_the_model_is_not_the_person_speaking() {
        // Claude Code writes the size note of a picture a tool returned as its own
        // user line marked `isMeta`; the person typed none of it.
        let input = [
            r#"{"type":"user","isMeta":true,"turnCompanion":true,"message":{"role":"user","content":"[Image: original 3696x2160, displayed at 2000x1169. Multiply coordinates by 1.85 to map to original image.]"}}"#,
            r#"{"type":"user","message":{"role":"user","content":"[Image #1] 이거 봐"}}"#,
        ]
        .join("\n");
        let turns = turns_in(&input);
        assert_eq!(
            turns
                .iter()
                .map(|turn| (turn.role.as_str(), turn.text.as_str()))
                .collect::<Vec<_>>(),
            [("user", "[Image #1] 이거 봐")]
        );
    }

    #[test]
    fn only_the_picture_size_note_is_left_out_of_a_read_other_meta_lines_stay() {
        // Shapes taken from this machine's transcripts: a picture note as a bare
        // string and as text parts, a scheduled `/loop` prompt (queue markers), a
        // skill's body and a Stop hook's feedback — all `isMeta`.
        let note = r#"{"type":"user","isMeta":true,"turnCompanion":true,"message":{"role":"user","content":"[Image: original 3696x2160, displayed at 2000x1169. Multiply coordinates by 1.85 to map to original image.]"}}"#;
        let source_note = r#"{"type":"user","isMeta":true,"turnCompanion":true,"message":{"role":"user","content":[{"type":"text","text":"[Image: source: /tmp/a.png]"}]}}"#;
        let scheduled = r##"{"type":"user","isMeta":true,"turnCompanion":true,"queuePriority":"later","queueSkipAttachments":true,"message":{"role":"user","content":[{"type":"text","text":"# /loop — schedule a recurring prompt"}]}}"##;
        let skill = r#"{"type":"user","isMeta":true,"turnCompanion":true,"message":{"role":"user","content":[{"type":"text","text":"Base directory for this skill: /x"}]}}"#;
        let hook = r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"Stop hook feedback: you have 1 message"}}"#;
        let typed = r#"{"type":"user","message":{"role":"user","content":"계속"}}"#;
        let input = [note, source_note, scheduled, skill, hook, typed].join("\n");
        let said: Vec<String> = turns_in(&input).into_iter().map(|turn| turn.text).collect();
        assert_eq!(
            said,
            [
                "# /loop — schedule a recurring prompt",
                "Base directory for this skill: /x",
                "Stop hook feedback: you have 1 message",
                "계속",
            ]
        );
    }

    #[test]
    fn a_line_the_cli_wrote_for_the_model_is_named_for_what_it_is_and_never_the_person() {
        // Shapes from this machine's transcripts: a skill's body (it rides the
        // Skill call that asked for it), a Stop hook's feedback, another
        // session's message, a scheduled prompt's text — all `isMeta`.
        let skill = r#"{"type":"user","isMeta":true,"turnCompanion":true,"sourceToolUseID":"toolu_1","message":{"role":"user","content":[{"type":"text","text":"Base directory for this skill: /Users/dev/.claude/skills/artifact-design\n\n# 완성물을 페이지로"}]}}"#;
        let hook = r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"Stop hook feedback:\nyou have 1 message"}}"#;
        let peer = r#"{"type":"user","isMeta":true,"origin":{"kind":"peer"},"queueSkipAttachments":true,"message":{"role":"user","content":"Another Claude session sent a message:\nrebase first"}}"#;
        let scheduled = r##"{"type":"user","isMeta":true,"turnCompanion":true,"queuePriority":"later","message":{"role":"user","content":[{"type":"text","text":"# /loop — schedule a recurring prompt"}]}}"##;
        // What the person typed, and words of theirs that only look like a skill's.
        let typed = r#"{"type":"user","message":{"role":"user","content":"계속"}}"#;
        let quoted = r#"{"type":"user","message":{"role":"user","content":"Base directory for this skill: 이 줄이 왜 보여?"}}"#;
        let input = [skill, hook, peer, scheduled, typed, quoted].join("\n");
        let roles = |turns: Vec<TranscriptTurn>| -> Vec<String> {
            turns.into_iter().map(|turn| turn.role).collect()
        };
        assert_eq!(
            roles(turns_in(&input)),
            [
                "skill_note",
                "hook_note",
                "cli_note",
                "cli_note",
                "user",
                "user"
            ],
            "only the line's own `isMeta` makes it the CLI's — never its words"
        );
        // The words are kept whole behind each name: the page opens them.
        let turns = turns_in(&input);
        assert!(turns[0].text.starts_with("Base directory for this skill: "));
        assert!(turns[0].text.contains("완성물을 페이지로"));
        assert_eq!(turns[1].text, "Stop hook feedback:\nyou have 1 message");
        assert_eq!(
            roles(turns_in_with_every_meta_line(&input)),
            ["user", "user", "user", "user", "user", "user"],
            "the read that counts prompts counts each as it always did"
        );
    }

    #[test]
    fn the_read_that_counts_prompts_keeps_every_meta_line_as_before() {
        let note = r#"{"type":"user","isMeta":true,"turnCompanion":true,"message":{"role":"user","content":"[Image: original 3696x2160, displayed at 2000x1169. Multiply coordinates by 1.85 to map to original image.]"}}"#;
        let scheduled = r##"{"type":"user","isMeta":true,"turnCompanion":true,"queuePriority":"later","message":{"role":"user","content":"# /loop"}}"##;
        let hook = r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"Stop hook feedback"}}"#;
        let typed = r#"{"type":"user","message":{"role":"user","content":"계속"}}"#;
        let input = [note, scheduled, hook, typed].join("\n");
        let said: Vec<String> = turns_in_with_every_meta_line(&input)
            .into_iter()
            .map(|turn| turn.text)
            .collect();
        assert_eq!(said.len(), 4, "main's turns_in counted all four user lines");
        assert_eq!(said[3], "계속");
    }

    #[test]
    fn a_compaction_summary_is_the_clis_line_not_the_persons_and_the_counting_read_keeps_it() {
        // Claude Code writes the summary it hands itself after a compaction as a
        // user line marked `isCompactSummary` (shape from this machine's
        // transcripts, words cut short).
        let summary = r#"{"type":"user","isCompactSummary":true,"message":{"role":"user","content":"This session is being continued from a previous conversation that ran out of context."}}"#;
        let typed = r#"{"type":"user","message":{"role":"user","content":"계속"}}"#;
        let input = [summary, typed].join("\n");
        let roles = |turns: Vec<TranscriptTurn>| -> Vec<String> {
            turns.into_iter().map(|turn| turn.role).collect()
        };
        assert_eq!(roles(turns_in(&input)), ["summary", "user"]);
        assert_eq!(
            roles(turns_in_with_every_meta_line(&input)),
            ["user", "user"],
            "the read that counts prompts counts it as it always did"
        );
    }

    #[test]
    fn tool_results_keep_the_call_identity_and_never_become_user_speech() {
        let input = [
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"call-a","name":"Bash","input":{"command":"printf first\\nprintf second"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call-a","is_error":true,"content":"first\nsecond\nexit code 1"}]}}"#,
            r#"{"type":"message","message":{"role":"tool","blocks":[{"type":"tool_result","tool_use_id":"call-b","tool_name":"bash","output":"another result","is_error":false}]}}"#,
        ].join("\n");
        let turns = turns_in(&input);
        assert_eq!(
            turns
                .iter()
                .map(|turn| turn.role.as_str())
                .collect::<Vec<_>>(),
            ["tool", "tool_result", "tool_result"]
        );
        let call = turns[0].tool.as_ref().expect("tool identity");
        assert_eq!(call.call_id, "call-a");
        assert!(call.input.contains("printf second"));
        let result = turns[1].tool.as_ref().expect("result identity");
        assert_eq!(result.call_id, call.call_id);
        assert!(result.is_error);
        assert_eq!(turns[1].text, "first\nsecond\nexit code 1");
        assert_eq!(turns[2].tool.as_ref().expect("zo result").call_id, "call-b");
    }

    /// zo writes `is_error: false` for a command that ran and failed. The page
    /// says 「✓ 테스트 성공」 by that word, so the ending is read where zo says it.
    #[test]
    fn a_zo_command_that_did_not_end_well_is_a_failed_step() {
        let failed = |tool: &str, output: &str| {
            let kept = serde_json::json!({"type":"message","message":{"role":"tool","blocks":[{
                "type":"tool_result","tool_use_id":"call-b","tool_name":tool,"output":output,"is_error":false
            }]}});
            turns_in(&kept.to_string())[0]
                .tool
                .as_ref()
                .unwrap()
                .is_error
        };
        let ended = |stdout: &str, word: Option<&str>| {
            serde_json::json!({"stdout":stdout,"stderr":"","interrupted":false,"returnCodeInterpretation":word})
                .to_string()
        };
        assert!(!failed("bash", &ended("all green", None)));
        for word in ["exit_code:101", "timeout", "signal", "cancelled"] {
            assert!(failed("bash", &ended("", Some(word))), "{word}");
        }
        assert!(failed(
            "bash",
            &format!("{}\n\nnote", ended("", Some("exit_code:1")))
        ));

        let log = "/tmp/whole.log";
        assert!(failed(
            "bash",
            &format!("[bash] exit: exit_code:101 · whole output: {log}\n1 failed")
        ));
        assert!(failed(
            "bash",
            &format!("[bash] whole output: {log} · exit: timeout\n")
        ));
        assert!(!failed(
            "bash",
            &format!("[bash] whole output: {log}\n[bash] exit: exit_code:1")
        ));

        // What a command printed is not how it ended, and another tool's words are its own.
        assert!(!failed(
            "bash",
            &ended(&ended("", Some("exit_code:1")), None)
        ));
        assert!(!failed("bash", "[Old tool result content cleared]"));
        assert!(!failed("read_file", &ended("", Some("exit_code:1"))));
    }

    /// zo keeps a result as the JSON its model reads. The page draws what the
    /// tool answered, nothing a person could read lost, and every other text as
    /// it stands.
    #[test]
    fn a_zo_result_is_what_its_tool_answered_and_not_the_envelope_it_is_kept_in() {
        let said = |tool: &str, output: &str| {
            let kept = serde_json::json!({"type":"message","message":{"role":"tool","blocks":[{
                "type":"tool_result","tool_use_id":"call-b","tool_name":tool,"output":output,"is_error":false
            }]}});
            turns_in(&kept.to_string())[0].text.clone()
        };
        let shell = |stdout: &str, stderr: &str| serde_json::json!({"stdout":stdout,"stderr":stderr,"interrupted":false});
        let read = |content: &str| {
            serde_json::json!({"type":"text","file":{"filePath":"/Users/dev/shop/Basket.cs","content":content}})
                .to_string()
        };

        let code = "class Basket\n{\n    string title = \"a\";\n}\n";
        assert_eq!(said("bash", &shell(code, "").to_string()), code);
        assert_eq!(said("read_file", &read(code)), code);
        assert_eq!(said("bash", &shell("", "").to_string()), "");

        // Both streams, how it ended, and what zo wrote after the envelope.
        let mut failed = shell("one\n", "warned");
        failed["returnCodeInterpretation"] = "exit_code:1".into();
        assert_eq!(
            said("bash", &failed.to_string()),
            "one\nwarned\nexit_code:1"
        );
        assert_eq!(
            said("read_file", &format!("{}\n\nnote", read("a"))),
            "a\nnote"
        );

        // A shell read zo ran as its own tool: its note, then the file.
        let note = "[zo] `sed -n 1,4p Basket.cs` ran as Read — call Read directly next time.";
        assert_eq!(
            said(
                "bash",
                &shell(&format!("{note}\n{}", read(code)), "").to_string()
            ),
            format!("{note}\n{code}")
        );

        // A search's lines, or the files it found; an edit's own words alone.
        let mut found = serde_json::json!({"mode":"content","numFiles":2,"filenames":["a.cs","b.cs"],"content":"3:one"});
        assert_eq!(said("grep_search", &found.to_string()), "3:one");
        found["content"] = serde_json::Value::Null;
        assert_eq!(said("grep_search", &found.to_string()), "a.cs\nb.cs");
        let edit = serde_json::json!({"filePath":"a.cs","oldString":"a","newString":"b","structuredPatch":[],"toolFeedback":"formatted"});
        assert_eq!(said("edit_file", &edit.to_string()), "formatted");

        // A long file is cut after it is read out of its envelope.
        let long = said("read_file", &read(&"가".repeat(TOOL_DETAIL_CHARS + 10)));
        assert_eq!(long.chars().count(), TOOL_DETAIL_CHARS + 1);
        assert!(long.starts_with('가') && long.ends_with('…'));

        // Every other text stands: plain words, a shape that is not the
        // tool's, half an envelope, a tool that is none of them.
        let whole = shell("one", "").to_string();
        for (tool, output) in [
            ("bash", "plain words"),
            ("bash", r#"{"stdout":"one"}"#),
            ("bash", &whole[..12]),
            ("read_file", r#"{"bytes":3,"media_type":"image/png"}"#),
            ("Skill", &whole),
        ] {
            assert_eq!(said(tool, output), output, "{tool}");
        }
        // And another agent's command that printed one.
        let claude = serde_json::json!({"type":"user","message":{"content":[{
            "type":"tool_result","tool_use_id":"call-a","content":whole
        }]}});
        assert_eq!(turns_in(&claude.to_string())[0].text, whole);
    }

    #[test]
    fn an_expanded_tool_result_is_bounded_without_splitting_unicode() {
        let source = serde_json::json!({"type":"user","message":{"content":[{
            "type":"tool_result","tool_use_id":"big","content":"가".repeat(TOOL_DETAIL_CHARS + 10)
        }]}})
        .to_string();
        let turns = turns_in(&source);
        assert_eq!(turns[0].text.chars().count(), TOOL_DETAIL_CHARS + 1);
        assert!(turns[0].text.ends_with('…'));

        // Whole, for a reader that masks before it cuts (t-6742): the same
        // record, every character of it, the call's input too.
        let whole = turns_in_with(&source, Detail::Whole);
        assert_eq!(whole[0].text.chars().count(), TOOL_DETAIL_CHARS + 10);
        assert!(!whole[0].text.ends_with('…'));
        let called = serde_json::json!({"type":"assistant","message":{"content":[{
            "type":"tool_use","id":"big","name":"Bash","input":{"command":"나".repeat(TOOL_DETAIL_CHARS + 3)}
        }]}})
        .to_string();
        let tool = |detail| {
            turns_in_with(&called, detail)[0]
                .tool
                .as_ref()
                .map(|tool| tool.input.chars().count())
        };
        assert_eq!(tool(Detail::Clipped), Some(TOOL_DETAIL_CHARS + 1));
        assert_eq!(tool(Detail::Whole), Some(TOOL_DETAIL_CHARS + 3));
    }

    #[test]
    fn oversized_or_split_utf8_records_cannot_stall_the_following_turns() {
        let first = complete_transcript_chunk(b"{\"large\":\"abcdef", false, true);
        assert!(first.bytes.is_empty() && first.skipped);
        assert_eq!(first.consumed, b"{\"large\":\"abcdef".len());
        let next = b"tail\"}\n{\"type\":\"user\",\"message\":{\"content\":\"next\"}}\n\xe3\x81";
        let complete = complete_transcript_chunk(next, true, true);
        assert_eq!(complete.consumed, next.len() - 2);
        assert_eq!(
            turns_in(std::str::from_utf8(complete.bytes).unwrap())[0].text,
            "next"
        );
        let unfinished = complete_transcript_chunk(b"{\"not-yet-complete", false, false);
        assert_eq!(unfinished.consumed, 0);
        assert!(!unfinished.skipped);
    }

    /// A turn nobody typed does not name an agent.
    ///
    /// Reported from the sidebar: a row whose title was
    /// `<task-notification> <task-id>…`. The harness resumed the agent, the
    /// CLI passed that envelope as the turn's prompt, and the row printed this
    /// window's own plumbing back at the person reading it.
    #[test]
    fn a_machine_envelope_is_not_a_prompt() {
        let payload = |prompt: &str| serde_json::json!({ "prompt": prompt }).to_string();

        // Nothing but machinery: no prompt at all, and the row falls back to
        // its state word.
        let notification = "<task-notification>\n<task-id>b0fvr1uba</task-id>\n             <status>completed</status>\n</task-notification>";
        assert_eq!(prompt_in_payload(&payload(notification)), None);

        // Scaffolding with a person's sentence after it: the sentence.
        let commanded = "<command-name>/loop</command-name>\n             <command-message>loop</command-message>\n             <command-args>사용량 화면 확인</command-args>\n사용량 화면 확인";
        assert_eq!(
            prompt_in_payload(&payload(commanded)).as_deref(),
            Some("사용량 화면 확인")
        );

        // A reminder wrapped around a real question.
        let reminded =
            "<system-reminder>context follows</system-reminder>\nwhy is the chart empty?";
        assert_eq!(
            prompt_in_payload(&payload(reminded)).as_deref(),
            Some("why is the chart empty?")
        );

        // An unclosed envelope has no sentence to find after it.
        assert_eq!(
            prompt_in_payload(&payload("<task-notification>partial")),
            None
        );

        // A local command's own output, replayed with the caveat that
        // introduces it and the sentence the person typed underneath — seen
        // verbatim after `/model` in a live session.
        let printed = "<local-command-caveat>Caveat: The messages below were generated by the user while running local commands.</local-command-caveat>\n<command-name>/model</command-name>\n<command-args></command-args>\n<local-command-stdout>Set model to Opus 5</local-command-stdout>\n계속";
        assert_eq!(
            prompt_in_payload(&payload(printed)).as_deref(),
            Some("계속")
        );

        // And a person pasting markup meant to paste markup.
        assert_eq!(
            prompt_in_payload(&payload("<div>keep me</div>")).as_deref(),
            Some("<div>keep me</div>")
        );
    }

    /// A prompt that only says go on names nothing, in any of the five
    /// languages, however it is spelled — and neither does the window's own
    /// mail pointer (t-11540). A sentence that asks for something does.
    #[test]
    fn a_prompt_that_only_says_go_on_names_nothing() {
        for bare in [
            "계속",
            " 계속. ",
            "계속해줘!",
            "ㄱㄱ",
            "ㄱㄱㄱ",
            "r",
            "응",
            "ㅇㅇ",
            "네",
            "continue",
            "Go on!",
            "go-on",
            "CONTINUE",
            "yes",
            "ok",
            "OK.",
            "Keep going",
            "続けて。",
            "はい",
            "继续",
            "好的",
            "sigue",
            "Sí",
            "vale",
            "...",
            "",
            "  ",
        ] {
            assert!(!names_the_turn(bare), "{bare:?} names nothing");
        }
        assert!(!names_the_turn(&crate::orchestration::pointer_text(1)));
        assert!(!names_the_turn(&crate::orchestration::pointer_text(12)));
        for asked in [
            "계속 진행하되 시험부터",
            "사이드바 이름 고치기",
            "fix the sidebar",
            "continue the release notes",
            "ok so why does the board say that",
            "You have 3 orchestration messages. Run it later",
        ] {
            assert!(names_the_turn(asked), "{asked:?} names its turn");
        }
    }

    /// A conversation stored under a go-on word is named by the newest
    /// prompt in its transcript that names a turn — past go-on words, the
    /// mail pointer, a tool's result and the CLI's own records, for the three
    /// shapes a prompt is written in; none, when there is none (t-11540).
    #[test]
    fn the_newest_naming_prompt_is_read_past_go_on_words_and_the_window_s_own_lines() {
        let dir = tempfile::tempdir().expect("tempdir");
        let write = |name: &str, lines: &[serde_json::Value]| {
            let path = dir.path().join(name);
            let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
            std::fs::write(&path, text).expect("write");
            path
        };
        let user = |content: serde_json::Value| serde_json::json!({ "type": "user", "message": { "role": "user", "content": content } });
        let claude = write(
            "claude.jsonl",
            &[
                user("release the board fix".into()),
                user("rename the stale panes, then land it".into()),
                serde_json::json!({ "type": "assistant", "message": { "role": "assistant", "content": [{ "type": "text", "text": "on it" }] } }),
                user(serde_json::json!([{ "type": "tool_result", "content": "cargo test: ok" }])),
                user("계속".into()),
                user(crate::orchestration::pointer_text(1).into()),
                serde_json::json!({ "type": "user", "isMeta": true, "message": { "role": "user", "content": "Caveat: the CLI's own words" } }),
                serde_json::json!({ "type": "user", "isCompactSummary": true, "message": { "role": "user", "content": "This session is being continued" } }),
                user("<command-name>/effort</command-name>".into()),
                user(serde_json::json!([{ "type": "text", "text": "ㄱㄱ" }])),
            ],
        );
        assert_eq!(
            last_naming_prompt(&claude).as_deref(),
            Some("rename the stale panes, then land it")
        );
        let codex = write(
            "codex.jsonl",
            &[
                serde_json::json!({ "type": "event_msg", "payload": { "type": "user_message", "message": "split the parser" } }),
                serde_json::json!({ "type": "response_item", "payload": { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "<environment_context>" }] } }),
                serde_json::json!({ "type": "event_msg", "payload": { "type": "user_message", "message": "continue" } }),
            ],
        );
        assert_eq!(
            last_naming_prompt(&codex).as_deref(),
            Some("split the parser")
        );
        let flat = write(
            "flat.jsonl",
            &[
                serde_json::json!({ "role": "user", "content": "draw the map" }),
                serde_json::json!({ "role": "user", "content": "응" }),
            ],
        );
        assert_eq!(last_naming_prompt(&flat).as_deref(), Some("draw the map"));
        let bare = write("bare.jsonl", &[user("계속".into()), user("r".into())]);
        assert_eq!(last_naming_prompt(&bare), None);
        assert_eq!(last_naming_prompt(&dir.path().join("absent.jsonl")), None);
    }

    /// A copy Claude Code made because the login changed is called what the
    /// conversation it carries on is called, however many logins ago that was
    /// — and it carries every one of them on. A copy a person asked for keeps
    /// its login and stands for nothing but itself: it goes by the name they
    /// gave it, and borrows the original's when they gave none.
    #[test]
    fn a_copy_is_called_and_counted_as_the_conversation_it_carries_on() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = |id: &str| dir.path().join(format!("{id}.jsonl"));
        let write = |id: &str,
                     login: &str,
                     from: Option<&str>,
                     title: Option<serde_json::Value>| {
            let mut lines = vec![serde_json::json!({
                "type": "session-owner", "accountUuid": login, "organizationUuid": "o", "sessionId": id
            })];
            let mut said = serde_json::json!({
                "type": "user", "message": { "role": "user", "content": "look at \"forkedFrom\" and \"ai-title\"" }
            });
            if let Some(from) = from {
                said["forkedFrom"] = serde_json::json!({ "sessionId": from, "messageUuid": "m" });
            }
            lines.push(said);
            lines.extend(title);
            let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
            std::fs::write(file(id), text).expect("write");
        };
        let titled =
            |title: &str| Some(serde_json::json!({ "type": "custom-title", "customTitle": title }));
        let mark = |nth: &str| titled(&format!("Branched session (Branch{nth})"));
        write(
            "first",
            "a",
            None,
            Some(serde_json::json!({ "type": "ai-title", "aiTitle": "Slow folder picker" })),
        );
        write("second", "b", Some("first"), mark(""));
        write("third", "c", Some("second"), mark(" 12"));
        write("asked-for", "a", Some("first"), mark(" 2"));
        write("unnamed", "a", None, None);
        write("unnamed-copy", "b", Some("unnamed"), mark(" 3"));
        write("orphan", "b", Some("gone"), mark(" 4"));
        write("itself", "a", Some("itself"), mark(" 5"));
        write("elsewhere", "b", Some("../first"), mark(" 6"));
        write(
            "carried",
            "b",
            Some("first"),
            titled("Look at this (Branch 7)"),
        );
        write(
            "first-words",
            "a",
            Some("first"),
            titled("look at \"forkedFrom\" (Branch)"),
        );
        write("branch", "a", Some("first"), titled("try-b (Branch)"));
        write(
            "branch-carried",
            "b",
            Some("branch"),
            titled("Look at this (Branch 8)"),
        );
        write(
            "alone",
            "b",
            Some("gone"),
            titled("Look at this (Branch 9)"),
        );

        for id in [
            "first",
            "second",
            "third",
            "asked-for",
            "carried",
            "first-words",
        ] {
            assert_eq!(
                conversation_title(&file(id)).as_deref(),
                Some("Slow folder picker"),
                "{id}"
            );
        }
        for (id, own) in [
            ("branch", "try-b (Branch)"),
            ("branch-carried", "try-b (Branch)"),
            ("alone", "Look at this (Branch 9)"),
        ] {
            assert_eq!(conversation_title(&file(id)).as_deref(), Some(own), "{id}");
        }
        for id in [
            "unnamed",
            "unnamed-copy",
            "orphan",
            "itself",
            "elsewhere",
            "absent",
        ] {
            assert_eq!(conversation_title(&file(id)), None, "{id}");
        }
        assert_eq!(carried_on_from(&file("third")), ["second", "first"]);
        for id in [
            "first",
            "asked-for",
            "orphan",
            "itself",
            "elsewhere",
            "absent",
        ] {
            assert!(carried_on_from(&file(id)).is_empty(), "{id}");
        }
        assert_eq!(copy_name("Merge (Branch protection)"), None);
    }

    /// The prompt whole, for a caller that tells one long prompt from
    /// another: two launch briefings agree on their first lines and part
    /// past the card's cut, and only the whole prompt keeps that part
    /// (t-78356). The card's reading of the same record stays clamped.
    #[test]
    fn a_naming_prompt_is_also_read_whole() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("briefing.jsonl");
        let briefing = format!(
            "{} carrying task t-2",
            "the same window preamble ".repeat(20)
        );
        let record = serde_json::json!({ "type": "user", "message": { "role": "user", "content": briefing } });
        std::fs::write(&path, format!("{record}\n")).expect("write");
        assert_eq!(
            last_naming_prompt_words(&path).as_deref(),
            Some(briefing.trim())
        );
        assert_eq!(last_naming_prompt(&path), Some(clamp(&briefing)));
        assert_eq!(
            last_naming_prompt_words(&dir.path().join("absent.jsonl")),
            None
        );
    }

    /// Further back than a card's tail window, still inside the search's:
    /// a coordinator's last request sits under a quarter megabyte of tool
    /// traffic, and is found there (t-11540).
    #[test]
    fn a_naming_prompt_under_more_than_a_cards_tail_is_found() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("long.jsonl");
        let user = |content: &str| {
            serde_json::json!({ "type": "user", "message": { "role": "user", "content": content } })
                .to_string()
        };
        let traffic = serde_json::json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "tool_result", "content": "x".repeat(1024) }] } }).to_string();
        let mut text = format!("{}\n", user("cut the release"));
        while (text.len() as u64) < MAX_TAIL_BYTES * 2 {
            text.push_str(&traffic);
            text.push('\n');
        }
        text.push_str(&format!("{}\n", user("계속")));
        std::fs::write(&path, text).expect("write");
        assert_eq!(
            last_naming_prompt(&path).as_deref(),
            Some("cut the release")
        );
    }

    /// A prompt is a person's only when its own record says so: the record
    /// the CLI numbered with the hook's `prompt_id`, written after the hook
    /// fired — a check the agent scheduled on itself and a background task's
    /// notice are the CLI's own words, what was typed or queued is the
    /// person's; not yet written is not known (t-11540).
    #[test]
    fn a_prompt_is_a_persons_only_when_its_own_record_says_so() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("session.jsonl");
        let said = |id: &str, source: &str, origin: &str, meta: bool, content: &str| {
            let mut record = serde_json::json!({
                "type": "user", "promptId": id, "promptSource": source, "turnOrigin": origin,
                "message": { "role": "user", "content": content },
            });
            if meta {
                record["isMeta"] = true.into();
            }
            format!("{record}\n")
        };
        let result = |id: &str| {
            format!(
                "{}\n",
                serde_json::json!({ "type": "user", "promptId": id, "message": { "role": "user", "content": [{ "type": "tool_result", "content": "ok" }] } })
            )
        };
        let mut text = said("p-1", "typed", "human", false, "draw the map");
        text.push_str(&result("p-1"));
        text.push_str(&format!("{}\n", serde_json::json!({ "type": "queue-operation", "operation": "enqueue", "content": "read the mail every ten minutes" })));
        text.push_str(&said(
            "p-2",
            "system",
            "scheduled",
            true,
            "read the mail every ten minutes",
        ));
        text.push_str(&result("p-2"));
        text.push_str(&said("p-3", "typed", "human", false, "fix the board name"));
        text.push_str(&result("p-3"));
        text.push_str(&said(
            "p-4",
            "system",
            "task_notification",
            false,
            "the background build finished",
        ));
        text.push_str(&said("p-5", "queued", "human", false, "then land it"));
        text.push_str(r#"{"type":"user","promptId":"p-6","promptSource":"typed""#);
        std::fs::write(&path, text).expect("write");

        assert_eq!(prompt_typed_by_a_person(&path, "p-1"), Some(true));
        assert_eq!(prompt_typed_by_a_person(&path, "p-2"), Some(false));
        assert_eq!(prompt_typed_by_a_person(&path, "p-3"), Some(true));
        assert_eq!(prompt_typed_by_a_person(&path, "p-4"), Some(false));
        assert_eq!(prompt_typed_by_a_person(&path, "p-5"), Some(true));
        // Half written, never written, no file: not known yet.
        assert_eq!(prompt_typed_by_a_person(&path, "p-6"), None);
        assert_eq!(prompt_typed_by_a_person(&path, "p-9"), None);
        assert_eq!(
            prompt_typed_by_a_person(&dir.path().join("absent.jsonl"), "p-3"),
            None
        );
    }

    /// The CLI's own prompt names nothing, even when it is not marked meta:
    /// a background task's notice rides a plain `user` record whose source
    /// is the CLI (t-11540).
    #[test]
    fn a_prompt_the_cli_sent_itself_is_not_a_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("session.jsonl");
        let text = [
            serde_json::json!({ "type": "user", "promptSource": "typed", "turnOrigin": "human", "message": { "role": "user", "content": "fix the board name" } }),
            serde_json::json!({ "type": "user", "promptSource": "system", "turnOrigin": "task_notification", "message": { "role": "user", "content": "the background build finished" } }),
        ]
        .iter()
        .map(|line| format!("{line}\n"))
        .collect::<String>();
        std::fs::write(&path, text).expect("write");
        assert_eq!(
            last_naming_prompt(&path).as_deref(),
            Some("fix the board name")
        );
    }

    /// The frame a CLI writes around a pasted block is not a title (t-10993).
    ///
    /// Reported from the sidebar on 2026-09-27: a finished worker's row read
    /// `<pasted_content id="8a76"> You are a worke…`. The brief was pasted,
    /// the CLI framed it, and the row printed the frame. What was pasted
    /// stays — only the frame goes, open and close alike, on the prompt road
    /// and over a line a card already clamped to one.
    #[test]
    fn a_pasted_frame_is_not_part_of_the_prompt() {
        let payload = |prompt: &str| serde_json::json!({ "prompt": prompt }).to_string();
        let pasted = "<pasted_content id=\"8a76\">\nYou are a worker in this window.\n</pasted_content id=\"8a76\">\n\nNow do this: fix the sidebar";
        assert_eq!(
            prompt_in_payload(&payload(pasted)).as_deref(),
            Some("You are a worker in this window. Now do this: fix the sidebar")
        );
        assert_eq!(
            without_pasted_frames("<pasted_content id=\"8a76\"> You are a worke…").trim(),
            "You are a worke…"
        );
        // Nothing framed, nothing copied.
        assert!(matches!(
            without_pasted_frames("<div>keep me</div>"),
            std::borrow::Cow::Borrowed("<div>keep me</div>")
        ));
        // A frame that never closes has nothing after it to keep.
        assert_eq!(
            without_pasted_frames("kept <pasted_content id=\"x"),
            "kept "
        );
    }

    /// A letter from another session is nobody's question. It is known by the
    /// frame the CLI closes around it and by nothing the CLI says beside it:
    /// those sentences change with the CLI, and it hands the letter over bare
    /// as well. A person who writes the tag's name closed nothing around
    /// anything, and still asks with every word.
    #[test]
    fn a_letter_from_another_session_is_not_searched_with() {
        let letter = "<cross-session-message from=\"uds:/tmp/cc-socks/0000.sock\" \
                      from-name=\"zerocode-00\" from-mode=\"bypass\">\n\
                      레인이 초록으로 끝났고 창 시험이 모두 통과했다.\n\
                      </cross-session-message>";
        for said in [
            letter.to_string(),
            format!(
                "Another Claude session sent a message:\n{letter}\n\n\
                 This came from another Claude session."
            ),
            format!("다른 세션이 보낸 편지:\n{letter}\n받는 쪽 권한 안에서 처리한다."),
        ] {
            assert_eq!(searchable_words(&said), None, "{said:?}");
        }
        for said in [
            "<cross-session-message> 태그가 붙은 프롬프트는 누가 보낸 거야",
            "편지는 <cross-session-message from= 으로 시작한다는데 맞아?",
            "</cross-session-message> 로 끝나는 글은 어떻게 걸러",
        ] {
            assert_eq!(searchable_words(said).as_deref(), Some(said), "{said:?}");
        }
    }

    /// How full a pane's context is, recovered from the file it already
    /// reads. A pane with neither a wire nor a channel has no other source:
    /// hooks carry no token counts, so without this the composer's meter
    /// would be blank for exactly the panes that run longest.
    #[test]
    fn a_transcript_names_the_context_its_last_answer_stood_on() {
        let answered = |input: u64, write: u64, read: u64| {
            serde_json::json!({"type": "assistant", "message": {"role": "assistant", "usage": {
                "input_tokens": input, "cache_creation_input_tokens": write,
                "cache_read_input_tokens": read, "output_tokens": 40}}})
            .to_string()
        };
        // The three input counts are the prompt; the output is not context yet.
        assert_eq!(
            usage_in(&answered(2, 17628, 9000)),
            Some(TranscriptUsage {
                tokens: 26630,
                window: 0
            })
        );
        // The LAST answer is the one that says where the session stands now.
        let asked =
            serde_json::json!({"type": "user", "message": {"role": "user", "content": "go"}})
                .to_string();
        assert_eq!(
            usage_in(&[answered(1, 100, 0), asked, answered(1, 0, 900)].join("\n"))
                .map(|held| held.tokens),
            Some(901)
        );
        // zo stamps it in the same place under its own line kind.
        assert_eq!(
            usage_in(
                &serde_json::json!({"type": "message", "message": {"role": "assistant", "usage": {
                    "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0, "input_tokens": 2,
                    "output_tokens": 14}}})
                    .to_string()
            )
            .map(|held| held.tokens),
            Some(2)
        );
        // Nothing spent, nothing said — and a file with no such line at all.
        assert_eq!(usage_in(&answered(0, 0, 0)), None);
        assert_eq!(usage_in(&asked_only()), None);
        assert_eq!(usage_in(""), None);
        assert_eq!(usage_in("not json at all"), None);
    }

    fn asked_only() -> String {
        serde_json::json!({"type": "user", "message": {"role": "user", "content": "go"}})
            .to_string()
    }

    /// The model a pane is on, recovered from the transcript it already
    /// reads. The window learns a model only from a hook payload that carries
    /// one (`ui/shell.js`), and most events carry none — so a pane adopted
    /// after the fact, or one whose window restarted, wore `✻ Claude ▾` with
    /// no model beside it for the rest of its life. Every assistant message
    /// says which model wrote it.
    #[test]
    fn a_transcript_names_the_model_that_wrote_it() {
        let wrote = |model: &str| {
            serde_json::json!({"type": "assistant", "message": {"role": "assistant", "model": model, "content": "hi"}})
                .to_string()
        };
        assert_eq!(
            model_in(&wrote("claude-opus-5")),
            Some("claude-opus-5".to_string())
        );
        // zo writes the same field under `type: "message"`.
        assert_eq!(
            model_in(
                &serde_json::json!({"type": "message", "message": {"role": "assistant", "model": "gpt-5.6-sol", "blocks": []}})
                    .to_string()
            ),
            Some("gpt-5.6-sol".to_string())
        );
        // The newest word wins: a session whose model was switched mid-way is
        // on the one it is on now.
        assert_eq!(
            model_in(&[wrote("claude-opus-5"), wrote("claude-fable-5")].join("\n")),
            Some("claude-fable-5".to_string())
        );
        // `<synthetic>` is what Claude Code writes on the messages it makes up
        // itself — an interrupt notice, an error. Naming it on the chip would
        // put a word there that no person can choose.
        assert_eq!(
            model_in(&[wrote("claude-opus-5"), wrote("<synthetic>")].join("\n")),
            Some("claude-opus-5".to_string())
        );
        assert_eq!(model_in(""), None);
        assert_eq!(model_in("not json at all"), None);
    }

    /// t-46882: what a conversation ran since its resumed process started —
    /// the newest record stamped at or after that moment, in each vendor's
    /// own stamp (Claude Code's and Codex's ISO `timestamp`, zo's
    /// `updated_at_ms`). Records from before, and records with no stamp,
    /// say nothing about since.
    #[test]
    fn a_transcript_says_which_model_wrote_since_a_moment() {
        let at = |ms: i64| crate::civil::iso_utc_of(ms);
        let chunk = [
            serde_json::json!({"type": "assistant", "timestamp": at(1_000), "message": {"role": "assistant", "model": "claude-fable-5", "content": "a"}}),
            serde_json::json!({"type": "assistant", "message": {"role": "assistant", "model": "claude-opus-5", "content": "unstamped"}}),
        ]
        .map(|row| row.to_string())
        .join("\n");
        assert_eq!(model_written_since(&chunk, 2_000), None, "nothing since");
        assert_eq!(
            model_written_since(&chunk, 1_000).as_deref(),
            Some("claude-fable-5"),
            "the unstamped record says nothing about since"
        );
        let later = format!(
            "{chunk}\n{}",
            serde_json::json!({"type": "assistant", "timestamp": at(3_000), "message": {"role": "assistant", "model": "claude-fable-5-1", "content": "b"}})
        );
        assert_eq!(
            model_written_since(&later, 2_000).as_deref(),
            Some("claude-fable-5-1")
        );
        let zo = serde_json::json!({"type": "message", "updated_at_ms": 5_000, "message": {"role": "assistant", "model": "gpt-6.1-sol", "blocks": []}}).to_string();
        assert_eq!(
            model_written_since(&zo, 4_000).as_deref(),
            Some("gpt-6.1-sol")
        );
        let codex = serde_json::json!({"type": "turn_context", "timestamp": at(7_000), "payload": {"model": "gpt-6-sol"}}).to_string();
        assert_eq!(
            model_written_since(&codex, 7_000).as_deref(),
            Some("gpt-6-sol")
        );
        assert_eq!(model_written_since(&codex, 7_001), None);
    }

    /// A slash command's replay is the CLI's own plumbing, not a person
    /// speaking. `/effort` reaches the transcript as four turns — a caveat,
    /// the command's name, its message, its args — and then the local
    /// command's stdout as a fifth. Every one of them was standing in the
    /// conversation as a bubble with the person's own voice, because the
    /// envelope stripper was only ever wired to the hook's `prompt` field
    /// (`prompt_in_parsed`) and never to the transcript the page reads.
    /// Each vendor's own word for the effort a turn ran at, newest first —
    /// Claude Code's per-turn stamp and Codex's turn context — and nothing
    /// for a record that carries none.
    #[test]
    fn effort_in_reads_each_vendors_own_stamp() {
        let claude = |effort: &str, per_turn: Option<&str>| {
            let mut row = serde_json::json!({
                "type": "assistant", "effort": effort,
                "message": {"role": "assistant", "model": "claude-fable-5-1", "content": []}
            });
            if let Some(per_turn) = per_turn {
                row["perTurnEffort"] = serde_json::json!(per_turn);
            }
            row.to_string()
        };
        let codex = |model: &str, effort: &str| {
            serde_json::json!({
                "type": "turn_context",
                "payload": {"turn_id": "t", "model": model, "effort": effort, "summary": "none"}
            })
            .to_string()
        };
        assert_eq!(
            effort_in(&[claude("medium", Some("medium")), claude("low", Some("low"))].join("\n")),
            Some("low".to_string())
        );
        // The turn's own word outranks the session's when the two differ.
        assert_eq!(
            effort_in(&claude("xhigh", Some("ultracode"))),
            Some("ultracode".to_string())
        );
        assert_eq!(effort_in(&claude("high", None)), Some("high".to_string()));
        assert_eq!(
            effort_in(&[codex("gpt-6-astra", "xhigh"), codex("gpt-6-astra", "low")].join("\n")),
            Some("low".to_string())
        );
        assert_eq!(
            model_in(&codex("gpt-6-astra", "xhigh")),
            Some("gpt-6-astra".to_string())
        );
        assert_eq!(
            effort_in(r#"{"type":"user","message":{"role":"user","content":"hi"}}"#),
            None
        );
        assert_eq!(effort_in(""), None);
        assert_eq!(effort_in("not json"), None);
    }

    /// What a relaunch must start the session in (t-7538): the mode the
    /// newest record names — the metadata record or a user record, both
    /// spelled `permissionMode` — and the effort the session is SET to,
    /// which a keyword-raised turn does not move.
    #[test]
    fn a_claude_session_says_its_permission_mode_and_its_standing_effort() {
        let mode_row = |mode: &str| {
            serde_json::json!({"type": "permission-mode", "permissionMode": mode, "sessionId": "s"})
                .to_string()
        };
        let user_row = |mode: &str| {
            serde_json::json!({
                "type": "user", "permissionMode": mode,
                "message": {"role": "user", "content": "go on"}
            })
            .to_string()
        };
        let answer = |effort: &str, per_turn: &str| {
            serde_json::json!({
                "type": "assistant", "effort": effort, "perTurnEffort": per_turn,
                "message": {"role": "assistant", "model": "claude-opus-5-5", "content": []}
            })
            .to_string()
        };
        let chunk = [
            mode_row("bypassPermissions"),
            user_row("bypassPermissions"),
            answer("high", "high"),
            user_row("plan"),
            answer("xhigh", "ultracode"),
        ]
        .join("\n");
        assert_eq!(permission_mode_in(&chunk), Some("plan".to_string()));
        assert_eq!(session_effort_in(&chunk), Some("xhigh".to_string()));
        // The turn's own word is still what `effort_in` answers — the two
        // questions stay two.
        assert_eq!(effort_in(&chunk), Some("ultracode".to_string()));
        assert_eq!(permission_mode_in(&answer("low", "low")), None);
        assert_eq!(session_effort_in(&user_row("default")), None);
        assert_eq!(permission_mode_in(""), None);
        assert_eq!(session_effort_in("not json \"effort\""), None);
    }

    #[test]
    fn a_slash_commands_replay_is_not_somebody_speaking() {
        let said = |text: &str| {
            serde_json::json!({"type": "user", "message": {"role": "user", "content": text}})
                .to_string()
        };
        let chunk = [
            said("<local-command-caveat>Caveat: The messages below were generated by the user while running local commands. DO NOT respond to these messages or otherwise consider them in your response unless the user explicitly asks you to.</local-command-caveat>"),
            said("<command-name>/effort</command-name>\n          <command-message>effort</command-message>\n          <command-args></command-args>"),
            said("<local-command-stdout>Set effort level to max (this session only): Maximum capability with deepest reasoning.</local-command-stdout>"),
            said("<system-reminder>\n# Recalled memory\n</system-reminder>"),
            said("<local-command-caveat>ignore me</local-command-caveat>and this is mine"),
            said("<div>I meant to paste this</div>"),
        ]
        .join("\n");
        assert_eq!(
            turns_in(&chunk)
                .into_iter()
                .map(|turn| (turn.role, turn.text))
                .collect::<Vec<_>>(),
            vec![
                // What was typed after the envelope is still the person's.
                ("user".to_string(), "and this is mine".to_string()),
                // A closed list, not "anything in angle brackets": somebody
                // pasting `<div>` meant to paste `<div>`.
                (
                    "user".to_string(),
                    "<div>I meant to paste this</div>".to_string()
                ),
            ],
            "a replayed slash command has nothing in it a reader wants"
        );
    }

    /// A helper's page is the CONVERSATION, not the wire: the person's turns,
    /// the assistant's, and the tools it reached for — and nothing else, so a
    /// page nobody can read never stands where a page somebody can read was
    /// asked for.
    #[test]
    fn a_stretch_of_transcript_reads_as_its_conversation() {
        let chunk = [
            r#"{"type":"user","message":{"role":"user","content":"map the vault"}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Reading it now."},{"type":"tool_use","name":"Read","input":{"file_path":"/repo/vault.rs"}}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"…file…"}]}}"#,
            r#"{"type":"summary","summary":"nothing a reader wants"}"#,
            "not json at all",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","name":"Bash"}]}}"#,
        ]
        .join("\n");
        let turns: Vec<_> = turns_in(&chunk)
            .into_iter()
            .filter(|turn| turn.role != "tool_result")
            .map(|mut turn| {
                turn.tool = None;
                turn
            })
            .collect();
        assert_eq!(
            turns,
            vec![
                TranscriptTurn {
                    role: "user".into(),
                    text: "map the vault".into(),
                    at_ms: None,
                    tool: None,
                    images: Vec::new(),
                    api_error: None,
                },
                TranscriptTurn {
                    role: "assistant".into(),
                    text: "Reading it now.".into(),
                    at_ms: None,
                    tool: None,
                    images: Vec::new(),
                    api_error: None,
                },
                TranscriptTurn {
                    role: "tool".into(),
                    text: "Read · /repo/vault.rs".into(),
                    at_ms: None,
                    tool: None,
                    images: Vec::new(),
                    api_error: None,
                },
                TranscriptTurn {
                    role: "tool".into(),
                    text: "Bash".into(),
                    at_ms: None,
                    tool: None,
                    images: Vec::new(),
                    api_error: None,
                },
            ],
            "the conversation came back with the wire in it, or short of a turn"
        );
        // A half-written last line is not yet a fact — the caller stops at the
        // last newline, and what it hands over parses whole.
        assert!(turns_in(r#"{"type":"user","message":{"content":"cut o"#).is_empty());
    }

    /// A turn carries the moment it was written, so a page can say how long
    /// a run of tool calls took ("8m 45s 동안 작업") instead of the moment it
    /// happened to read them. Claude Code stamps every line `timestamp` (ISO
    /// 8601); zo's session store stamps a message record `updated_at_ms`
    /// (epoch ms). A line with neither has no moment, and the page falls back
    /// to its own clock rather than this file guessing one.
    #[test]
    fn a_turn_carries_the_moment_it_was_written() {
        let chunk = [
            r#"{"type":"user","timestamp":"2026-09-07T02:10:11.500Z","message":{"role":"user","content":"go"}}"#,
            r#"{"type":"assistant","timestamp":"2026-09-07T02:10:20Z","message":{"role":"assistant","content":[{"type":"text","text":"Reading."},{"type":"tool_use","name":"Read","input":{"file_path":"/repo/a.rs"}}]}}"#,
            r#"{"message":{"blocks":[{"text":"done","type":"text"}],"role":"assistant"},"turn_index":2,"updated_at_ms":1788747100000,"type":"message"}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"unstamped"}]}}"#,
        ]
        .join("\n");
        let moments: Vec<Option<i64>> = turns_in(&chunk).iter().map(|turn| turn.at_ms).collect();
        assert_eq!(
            moments,
            vec![
                Some(1_788_747_011_500),
                Some(1_788_747_020_000),
                // The tool call is stamped with the message that made it.
                Some(1_788_747_020_000),
                Some(1_788_747_100_000),
                None,
            ],
            "a turn's moment is read from the line that carries it, or is absent"
        );
    }

    /// zo's session store writes a call's arguments as a JSON string, and a
    /// transcript shows the argument the terminal would: the file with its
    /// window of lines, the pattern with where it looked, the command line.
    #[test]
    fn a_tool_names_what_a_terminal_transcript_would_whatever_shape_its_input_took() {
        let line = |name: &str, input: serde_json::Value| {
            tool_line(&serde_json::json!({ "type": "tool_use", "name": name, "input": input }))
                .expect("a named call")
        };
        // The arguments as a string, the way zo writes them.
        assert_eq!(
            line(
                "read_file",
                serde_json::json!("{\"path\": \"/repo/ui/tokens.css\", \"limit\": 200}")
            ),
            "read_file · /repo/ui/tokens.css:1-200"
        );
        assert_eq!(
            line(
                "read_file",
                serde_json::json!({ "path": "/repo/a.rs", "offset": 6620, "limit": 50 })
            ),
            "read_file · /repo/a.rs:6620-6669"
        );
        assert_eq!(
            line(
                "grep_search",
                serde_json::json!(
                    "{\"path\": \"/repo/ui\", \"pattern\": \"makeTermView\", \"head_limit\": 20}"
                )
            ),
            "grep_search · makeTermView in /repo/ui"
        );
        assert_eq!(
            line("glob_search", serde_json::json!({ "pattern": "**/*.css" })),
            "glob_search · **/*.css"
        );
        // A command line, and a spawn's description — the key wins over the
        // order the arguments happened to be written in.
        assert_eq!(
            line(
                "bash",
                serde_json::json!({ "timeout": "30", "command": "cargo test" })
            ),
            "bash · cargo test"
        );
        assert_eq!(
            line(
                "Agent",
                serde_json::json!({ "subagent_type": "Explore", "description": "map the vault", "prompt": "…" })
            ),
            "Agent · map the vault"
        );
        // Not an object at all: the verb alone, as before.
        assert_eq!(line("bash", serde_json::json!("not json")), "bash");
        assert_eq!(line("bash", serde_json::json!(7)), "bash");
    }

    /// zo keeps a helper's transcript in its own session store: every
    /// conversation line is `type: message` with the speaker on the message,
    /// text in `blocks`, tool results as a `tool` role and harness reminders
    /// as `system`. The page reads the same conversation out of that shape —
    /// the person's prompt first, so a helper's row answers "what was it sent".
    #[test]
    fn a_zo_session_store_reads_as_the_same_conversation() {
        let chunk = [
            r#"{"created_at_ms":1,"session_id":"session-1","type":"session_meta","version":1}"#,
            r#"{"message":{"blocks":[{"text":"조사하되 코드는 수정하지 마라","type":"text"}],"role":"user"},"turn_index":0,"type":"message"}"#,
            r#"{"message":{"blocks":[{"text":"I'll start by exploring.","type":"text"},{"id":"toolu_1","input":{"command":"ls -la"},"name":"bash","type":"tool_use"}],"role":"assistant"},"turn_index":1,"type":"message"}"#,
            r#"{"message":{"blocks":[{"is_error":false,"output":"…listing…","tool_name":"bash","tool_use_id":"toolu_1","type":"tool_result"}],"role":"tool"},"turn_index":1,"type":"message"}"#,
            r#"{"message":{"blocks":[{"text":"<system-reminder>todo</system-reminder>","type":"text"}],"role":"system"},"turn_index":1,"type":"message"}"#,
        ]
        .join("\n");
        assert_eq!(
            turns_in(&chunk)
                .into_iter()
                .filter(|turn| turn.role != "tool_result")
                .map(|mut turn| {
                    turn.tool = None;
                    turn
                })
                .collect::<Vec<_>>(),
            vec![
                TranscriptTurn {
                    role: "user".into(),
                    text: "조사하되 코드는 수정하지 마라".into(),
                    at_ms: None,
                    tool: None,
                    images: Vec::new(),
                    api_error: None,
                },
                TranscriptTurn {
                    role: "assistant".into(),
                    text: "I'll start by exploring.".into(),
                    at_ms: None,
                    tool: None,
                    images: Vec::new(),
                    api_error: None,
                },
                TranscriptTurn {
                    role: "tool".into(),
                    text: "bash · ls -la".into(),
                    at_ms: None,
                    tool: None,
                    images: Vec::new(),
                    api_error: None,
                },
            ],
            "zo's store came back with its wire in it, or short of a turn"
        );
    }

    #[test]
    fn a_notice_record_never_uses_the_persons_voice() {
        let notice = serde_json::json!({"type":"message","origin":"notice",
            "message":{"role":"user","blocks":[{"type":"text","text":"a fixed mail notice"}]}});
        let mut content_notice = notice.clone();
        content_notice["message"]["content"] = serde_json::json!("a fixed mail notice");
        assert!(
            typed_prompt(&content_notice.to_string()).is_none(),
            "a notice became the person's naming prompt"
        );
        assert!(
            turns_in(&notice.to_string()).is_empty(),
            "a notice appeared in the conversation as the person"
        );
        let mut typed = notice;
        typed.as_object_mut().unwrap().remove("origin");
        assert_eq!(turns_in(&typed.to_string())[0].role, "user");
    }
    /// Reasoning is a turn of its own, never prose. zo writes the model's
    /// thought as a `thinking` block and carries an earlier turn's thought
    /// into the next as a text block wearing `[earlier reasoning]` — the
    /// page printed that label and the bold summary as the agent's answer.
    #[test]
    fn reasoning_blocks_and_the_passport_are_thinking_turns_not_prose() {
        let chunk = [
            r#"{"message":{"blocks":[{"text":"go","type":"text"}],"role":"user"},"turn_index":0,"type":"message"}"#,
            concat!(
                r#"{"message":{"blocks":["#,
                r#"{"signature":"","thinking":"**Checking the flow**\n\nThe flag gates the call.","type":"thinking"},"#,
                r#"{"text":"[earlier reasoning]\n**Locating the source**\n\nThe strings match.","type":"text"},"#,
                r#"{"text":"Reading the procedure now.","type":"text"}"#,
                r#"],"role":"assistant"},"turn_index":1,"type":"message"}"#
            ),
        ]
        .join("\n");
        let roles: Vec<(String, String)> = turns_in(&chunk)
            .into_iter()
            .map(|turn| (turn.role, turn.text))
            .collect();
        assert_eq!(
            roles,
            vec![
                ("user".to_string(), "go".to_string()),
                (
                    "thinking".to_string(),
                    "**Checking the flow**\n\nThe flag gates the call.".to_string()
                ),
                (
                    "thinking".to_string(),
                    "**Locating the source**\n\nThe strings match.".to_string()
                ),
                (
                    "assistant".to_string(),
                    "Reading the procedure now.".to_string()
                ),
            ],
            "a thought or a passport leaked into the prose, or lost its words"
        );
        // A person's text block that happens to start with the label is not
        // reasoning: only the assistant reasons.
        let person = r#"{"message":{"blocks":[{"text":"[earlier reasoning] is what it printed","type":"text"}],"role":"user"},"turn_index":0,"type":"message"}"#;
        assert_eq!(turns_in(person)[0].role, "user");
    }

    /// A steer zo stored is the person's words behind a line for the model
    /// (`STEERING_PREAMBLE`): the person's turn says the words and never the
    /// line — one steer beside the words that started the turn, several in one
    /// block joined by a blank line, a steer stored under an older wording of
    /// the line. A block that only opens like one, with no closing `]` on its
    /// line, is the person's own words; the assistant's text is never read so.
    #[test]
    fn a_person_turn_says_the_steered_words_and_never_the_steering_line() {
        let row = |role: &str, blocks: &[&str]| {
            serde_json::json!({
                "message": {
                    "blocks": blocks.iter().map(|text| serde_json::json!({"text": text, "type": "text"})).collect::<Vec<_>>(),
                    "role": role,
                },
                "turn_index": 0,
                "type": "message",
            })
            .to_string()
        };
        let line = "[User steering — sent mid-turn; it outranks conflicting earlier guidance. Answer it in words first.]";
        let older = "[User steering — the person sent this while you were working; it outranks earlier guidance.]";
        let said = |chunk: &str| -> Vec<(String, String)> {
            turns_in(chunk)
                .into_iter()
                .map(|turn| (turn.role, turn.text))
                .collect()
        };
        let person = |text: &str| vec![("user".to_string(), text.to_string())];
        assert_eq!(
            said(&row(
                "user",
                &[
                    "더 고칠 것은 없나요?",
                    &format!("{line}\n도구를 더 강하게 하는 방법")
                ]
            )),
            person("더 고칠 것은 없나요? 도구를 더 강하게 하는 방법"),
            "the steering line stood in the person's turn"
        );
        assert_eq!(
            said(&row("user", &[&format!("{line}\n하나\n\n{older}\n둘")])),
            person("하나\n\n둘"),
            "a block of several steers kept a line, or lost a steer"
        );
        assert!(
            said(&row("user", &[line])).is_empty(),
            "a block of nothing but the line became the person's turn"
        );
        assert_eq!(
            said(&row(
                "user",
                &["[User steering — is how the log names it\nand more"]
            )),
            person("[User steering — is how the log names it\nand more"),
            "the person's own words that only open like a steer were cut"
        );
        assert_eq!(
            said(&row("assistant", &[&format!("{line}\n답")])),
            vec![("assistant".to_string(), format!("{line}\n답"))],
            "the assistant's text was read as a steer"
        );
    }

    /// What this reader takes off is zo's own words: its steering line opens
    /// with [`STEERING_FRAME_HEAD`] and its passport is
    /// [`REASONING_PASSPORT_LABEL`]. Reworded on zo's side alone, the line
    /// would stand in the person's bubble again, or the passport as an answer.
    #[test]
    fn the_frames_this_reader_takes_off_are_zos_own_words() {
        let conversation = include_str!("../../../zo-ide/crates/runtime/src/conversation/mod.rs");
        // the label is spelled where the passport is written: the `api` crate, which
        // the Chat wire and the lowering both take it from
        let passport = include_str!("../../../zo-ide/crates/api/src/providers/mod.rs");
        let opening = "const STEERING_PREAMBLE: &str = \"";
        let preamble = &conversation[conversation
            .find(opening)
            .expect("zo's `STEERING_PREAMBLE` is gone")
            + opening.len()..];
        assert!(
            preamble.starts_with(STEERING_FRAME_HEAD),
            "zo's steering line no longer opens with {STEERING_FRAME_HEAD:?}"
        );
        assert!(
            passport.contains(&format!(
                "pub const REASONING_PASSPORT_LABEL: &str = \"{REASONING_PASSPORT_LABEL}\";"
            )),
            "zo's passport label is no longer {REASONING_PASSPORT_LABEL:?}"
        );
    }
    use std::io::Write as _;

    /// A record written once per turn is found past the bounded tail: a
    /// Codex rollout's `turn_context` 2 MiB back under a long turn's output
    /// (2026-11-08: the effort chip read nothing there and said 「기본」), the
    /// newest of two, nothing past the cap, and a line longer than one read
    /// read whole.
    #[test]
    fn the_newest_line_holding_a_record_is_found_past_the_tail() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("rollout.jsonl");
        let older = r#"{"type":"turn_context","payload":{"model":"gpt-6.1-sol","effort":"low"}}"#;
        let opening =
            r#"{"type":"turn_context","payload":{"model":"gpt-6.1-sol","effort":"xhigh"}}"#;
        let output = format!(
            r#"{{"type":"response_item","payload":{{"output":"{}"}}}}"#,
            "x".repeat(1_000)
        );
        let mut text = format!("{older}\n{opening}\n");
        for _ in 0..2_000 {
            text.push_str(&output);
            text.push('\n');
        }
        std::fs::write(&file, &text).expect("write");
        let tail = tail_lines(&file).expect("tail").join("\n");
        assert_eq!(
            effort_in(&tail),
            None,
            "the turn's effort stands past the tail"
        );
        let found = newest_line_holding(&file, "\"turn_context\"", LOOK_BACK_BYTES)
            .expect("the turn's opening is found past the tail");
        assert_eq!(found, opening, "the newest opening, not an older one");
        assert_eq!(
            effort_in(&format!("{found}\n{tail}")).as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            newest_line_holding(&file, "\"turn_context\"", 64 * 1024),
            None,
            "a line past the cap was read"
        );
        let long = format!(
            r#"{{"type":"turn_context","payload":{{"effort":"max","note":"{}"}}}}"#,
            "y".repeat(600 * 1024)
        );
        let spanning = dir.path().join("long.jsonl");
        std::fs::write(&spanning, format!("{long}\n{output}\n")).expect("write");
        assert_eq!(
            newest_line_holding(&spanning, "\"turn_context\"", LOOK_BACK_BYTES).as_deref(),
            Some(long.as_str()),
            "a line longer than one read came back cut"
        );
    }

    /// The two real shapes, from real files: claude's nested message and a
    /// flat `role`/`content` line; tool-result and user lines answer nothing.
    #[test]
    fn the_tail_finds_the_last_assistant_turn_and_skips_what_is_not_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("session.jsonl");
        std::fs::write(
            &file,
            concat!(
                r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"an older answer"}]}}"#, "\n",
                r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","name":"Bash"}]}}"#, "\n",
                r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"the last answer"}]}}"#, "\n",
                r#"{"type":"user","message":{"role":"user","content":"a question after it"}}"#, "\n",
                "not json at all\n",
            ),
        )
        .expect("write");
        assert_eq!(
            last_assistant_message(&file).as_deref(),
            Some("the last answer"),
            "the user turn and the junk line after it must not stop the scan"
        );

        let flat = dir.path().join("flat.jsonl");
        std::fs::write(
            &flat,
            "{\"role\":\"assistant\",\"content\":\"flat words\"}\n",
        )
        .expect("write");
        assert_eq!(last_assistant_message(&flat).as_deref(), Some("flat words"));
    }

    /// A tail that starts mid-file drops its first, partial line rather than
    /// parsing somebody's half — and the read never exceeds its bound.
    #[test]
    fn a_long_file_is_read_from_its_tail_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("long.jsonl");
        let mut writing = std::fs::File::create(&file).expect("create");
        // Far more than the bound, so the answer near the start is out of
        // reach and the one near the end is what the tail holds.
        writeln!(
            writing,
            r#"{{"role":"assistant","content":"buried beyond the bound"}}"#
        )
        .expect("head");
        let filler = format!(r#"{{"type":"filler","pad":"{}"}}"#, "x".repeat(1024));
        for _ in 0..((MAX_TAIL_BYTES / 1024) + 32) {
            writeln!(writing, "{filler}").expect("fill");
        }
        writeln!(
            writing,
            r#"{{"role":"assistant","content":"near the end"}}"#
        )
        .expect("tail");
        drop(writing);
        assert_eq!(
            last_assistant_message(&file).as_deref(),
            Some("near the end")
        );

        // Nothing but filler in the tail: the honest answer is nothing, not a
        // deeper dig past the bound.
        let quiet = dir.path().join("quiet.jsonl");
        let mut writing = std::fs::File::create(&quiet).expect("create");
        writeln!(
            writing,
            r#"{{"role":"assistant","content":"only at the very start"}}"#
        )
        .expect("head");
        for _ in 0..((MAX_TAIL_BYTES / 1024) + 32) {
            writeln!(writing, "{filler}").expect("fill");
        }
        drop(writing);
        assert_eq!(last_assistant_message(&quiet), None);
    }

    /// Orca's three answers in order: the explicit field wins, the named
    /// transcript is the fallback, and neither is a clear — spelled `None`.
    #[test]
    fn a_stop_payload_answers_directly_or_through_its_transcript_or_not_at_all() {
        assert_eq!(
            said_in_payload(r#"{"last_assistant_message":"done, tests pass"}"#).as_deref(),
            Some("done, tests pass")
        );
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("t.jsonl");
        std::fs::write(
            &file,
            "{\"role\":\"assistant\",\"content\":\"from the file\"}\n",
        )
        .expect("write");
        let payload = format!(
            r#"{{"hook_event_name":"Stop","transcript_path":{}}}"#,
            serde_json::json!(file.to_string_lossy())
        );
        assert_eq!(said_in_payload(&payload).as_deref(), Some("from the file"));
        assert_eq!(
            said_in_payload(r#"{"hook_event_name":"Stop"}"#),
            None,
            "no field and no path is a clear, not a keep"
        );
    }

    /// The tool-result shapes, each on its own row (`extractToolResponseText`,
    /// out/main/index.js:9067): the bare string, the object's telling fields
    /// in their order, the first `content[]` part with text — and the failure
    /// spelling's fallback through `error` and `message`.
    #[test]
    fn a_tool_result_updates_the_answer_line_in_orcas_shapes() {
        assert_eq!(
            tool_said_in_payload(r#"{"tool_response":"3 files changed"}"#).as_deref(),
            Some("3 files changed")
        );
        assert_eq!(
            tool_said_in_payload(
                r#"{"tool_response":{"text_result_for_llm":"the telling field","text":"not this"}}"#
            )
            .as_deref(),
            Some("the telling field")
        );
        assert_eq!(
            tool_said_in_payload(
                r#"{"tool_response":{"content":[{"type":"image"},{"type":"text","text":"from content"}]}}"#
            )
            .as_deref(),
            Some("from content")
        );
        assert_eq!(
            tool_said_in_payload(r#"{"tool_response":{"ok":true}}"#),
            None
        );
        assert_eq!(tool_said_in_payload(r#"{"tool_response":""}"#), None);
        assert_eq!(
            tool_failure_in_payload(r#"{"tool_response":{},"error":"exit 1: no such file"}"#)
                .as_deref(),
            Some("exit 1: no such file")
        );
        assert_eq!(
            tool_failure_in_payload(r#"{"message":"the tool timed out"}"#).as_deref(),
            Some("the tool timed out")
        );
        assert_eq!(
            tool_failure_in_payload(r#"{"hook_event_name":"PostToolUseFailure"}"#),
            None
        );
    }

    /// The three ask shapes, in the order the payload's own fields identify
    /// them — and the question tool wins over its own approval reading, or a
    /// card would say `AskUserQuestion` instead of the question.
    #[test]
    fn an_ask_names_the_question_the_approval_or_the_message() {
        let asked = ask_in_payload(
            r#"{"hook_event_name":"PreToolUse","tool_name":"AskUserQuestion",
                "tool_input":{"questions":[{"question":"어느 DB로 갈까요?"},{"question":"마이그레이션은 지금?"}]}}"#,
        );
        assert_eq!(
            asked.as_deref(),
            Some("어느 DB로 갈까요? 마이그레이션은 지금?")
        );

        let approval = ask_in_payload(
            r#"{"hook_event_name":"PermissionRequest","tool_name":"Bash",
                "tool_input":{"command":"rm -rf build"}}"#,
        );
        assert_eq!(approval.as_deref(), Some("Bash · rm -rf build"));
        // A tool with no identifying string is still named — the tool alone
        // beats a blank amber box.
        assert_eq!(
            ask_in_payload(r#"{"tool_name":"WebSearch","tool_input":{"query_count":3}}"#)
                .as_deref(),
            Some("WebSearch")
        );

        let told = ask_in_payload(
            r#"{"hook_event_name":"Notification","message":"Claude is waiting for your input"}"#,
        );
        assert_eq!(told.as_deref(), Some("Claude is waiting for your input"));

        assert_eq!(
            ask_in_payload(r#"{"hook_event_name":"Notification"}"#),
            None
        );
        assert_eq!(ask_in_payload("not json"), None);
    }

    /// The prompt needs no file: it rides the payload, and clamps like
    /// everything else that lands on a card.
    #[test]
    fn a_prompt_is_read_off_the_payload_and_clamped() {
        assert_eq!(
            prompt_in_payload(r#"{"prompt":"  fix the flaky test  "}"#).as_deref(),
            Some("fix the flaky test")
        );
        assert_eq!(prompt_in_payload(r#"{"prompt":"   "}"#), None);
        assert_eq!(prompt_in_payload("not json"), None);
        let long = format!(r#"{{"prompt":"{}"}}"#, "word ".repeat(200));
        let cut = prompt_in_payload(&long).expect("a long prompt still answers");
        assert!(cut.chars().count() <= SUMMARY_CHARS + 1, "{}", cut.len());
        assert!(cut.ends_with('…'));
    }

    /// Codex rollout lines, in the shapes the real files carry (measured
    /// against `codex-runtime-home/home/sessions/**/rollout-*.jsonl`).
    mod rollout {
        pub const META: &str = r#"{"timestamp":"2026-09-05T05:22:11.000Z","type":"session_meta","payload":{"id":"01a07004-65d6-7c32-adf7-577ce8419cff","cwd":"/wt","source":"cli"}}"#;
        pub const CONTEXT: &str = r#"{"timestamp":"2026-09-05T05:27:08.500Z","type":"turn_context","payload":{"cwd":"/wt","model":"gpt-6-astra"}}"#;
        pub const STARTED: &str = r#"{"timestamp":"2026-09-05T05:27:08.553Z","type":"event_msg","payload":{"type":"task_started","turn_id":"01a07008","model_context_window":258400}}"#;
        pub const CALL: &str = r#"{"timestamp":"2026-09-05T05:31:37.111Z","type":"response_item","payload":{"type":"custom_tool_call","status":"completed","call_id":"call_1","name":"exec","input":"cargo build"}}"#;
        pub const ITEM: &str = r#"{"timestamp":"2026-09-05T05:31:37.338Z","type":"event_msg","payload":{"type":"item_completed","turn_id":"01a07008","item":{"type":"CommandExecution","status":"completed"}}}"#;
        pub const OUTPUT: &str = r#"{"timestamp":"2026-09-05T05:31:37.375Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"call_1","output":"grep saw \"event_msg\" and \"task_complete\" in a file"}}"#;
        pub const TOKENS: &str = r#"{"timestamp":"2026-09-05T05:31:37.376Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1}}}}"#;
        pub const COMPLETE: &str = r#"{"timestamp":"2026-09-05T05:31:44.900Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"01a07008","last_agent_message":"done"}}"#;
        pub const SETTINGS: &str = r#"{"timestamp":"2026-09-05T05:31:45.000Z","type":"event_msg","payload":{"type":"thread_settings_applied","model":"gpt-6-astra"}}"#;
        pub const ABORTED: &str = r#"{"timestamp":"2026-09-05T05:31:44.900Z","type":"event_msg","payload":{"type":"turn_aborted","turn_id":"01a07008","reason":"interrupted","duration_ms":10406}}"#;
    }

    fn rollout_at(dir: &Path, name: &str, lines: &[&str]) -> std::path::PathBuf {
        let file = dir.join(name);
        let mut text = lines.join("\n");
        text.push('\n');
        std::fs::write(&file, text).expect("write a rollout");
        file
    }

    /// The t-2874 evidence: a Codex worker's hook said `idle` while its
    /// rollout went on recording a `CommandExecution` — the file, not the
    /// hook, knows the turn was cut. A turn closed by `task_complete` or by
    /// a person's Esc (`turn_aborted`) is not open, whatever follows it.
    #[test]
    fn a_codex_rollout_that_stops_inside_a_turn_is_open() {
        use rollout::*;
        let dir = tempfile::tempdir().expect("tempdir");
        let open = rollout_at(
            dir.path(),
            "open.jsonl",
            &[META, CONTEXT, STARTED, CALL, ITEM, OUTPUT, TOKENS],
        );
        assert_eq!(codex_turn_open(&open), Some(true));

        let closed = rollout_at(
            dir.path(),
            "closed.jsonl",
            &[META, CONTEXT, STARTED, CALL, ITEM, OUTPUT, TOKENS, COMPLETE],
        );
        assert_eq!(codex_turn_open(&closed), Some(false));

        // Codex writes its thread settings after the turn closes — a line
        // after the edge, not a new turn.
        let settled = rollout_at(
            dir.path(),
            "settled.jsonl",
            &[META, CONTEXT, STARTED, ITEM, COMPLETE, SETTINGS],
        );
        assert_eq!(codex_turn_open(&settled), Some(false));

        let aborted = rollout_at(
            dir.path(),
            "aborted.jsonl",
            &[META, CONTEXT, STARTED, CALL, ITEM, ABORTED],
        );
        assert_eq!(
            codex_turn_open(&aborted),
            Some(false),
            "a person's Esc ends the turn; a restart must not undo it"
        );

        // The newest edge decides: a second turn cut after a finished first.
        let again = rollout_at(
            dir.path(),
            "again.jsonl",
            &[
                META, CONTEXT, STARTED, ITEM, COMPLETE, CONTEXT, STARTED, CALL,
            ],
        );
        assert_eq!(codex_turn_open(&again), Some(true));

        // A session in which no turn ever began, and a file that is not a
        // rollout at all: nothing to continue.
        let fresh = rollout_at(dir.path(), "fresh.jsonl", &[META, CONTEXT]);
        assert_eq!(codex_turn_open(&fresh), Some(false));
        let claude = rollout_at(
            dir.path(),
            "claude.jsonl",
            &[r#"{"type":"assistant","message":{"role":"assistant","content":"hi"}}"#],
        );
        assert_eq!(codex_turn_open(&claude), Some(false));

        // No file, or an empty one: no witness, so the caller keeps its word.
        assert_eq!(codex_turn_open(&dir.path().join("missing.jsonl")), None);
        let empty = dir.path().join("empty.jsonl");
        std::fs::write(&empty, "").expect("write");
        assert_eq!(codex_turn_open(&empty), None);
    }

    /// A tool output quoting the edge words is an item, not an edge — the
    /// record's `type` fields decide, never the bytes.
    #[test]
    fn a_tool_output_that_quotes_the_edge_words_is_not_an_edge() {
        use rollout::*;
        let dir = tempfile::tempdir().expect("tempdir");
        let quoted = rollout_at(dir.path(), "quoted.jsonl", &[META, STARTED, OUTPUT]);
        assert_eq!(codex_turn_open(&quoted), Some(true));
        let spoofed = rollout_at(
            dir.path(),
            "spoofed.jsonl",
            &[
                META,
                STARTED,
                COMPLETE,
                r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}"}]}}"#,
            ],
        );
        assert_eq!(codex_turn_open(&spoofed), Some(false));
    }

    /// A turn longer than the tail window has no edge in view, and is still
    /// a turn: a finished one would have closed within a few KiB of its last
    /// words. Only a WHOLE file with no edge is a session that never began.
    #[test]
    fn a_turn_longer_than_the_tail_window_is_still_open() {
        use rollout::*;
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("long.jsonl");
        let mut writing = std::fs::File::create(&file).expect("create");
        writeln!(writing, "{META}\n{CONTEXT}\n{STARTED}").expect("head");
        let filler = format!(
            r#"{{"timestamp":"2026-09-05T05:30:00.000Z","type":"response_item","payload":{{"type":"reasoning","encrypted_content":"{}"}}}}"#,
            "x".repeat(1024)
        );
        for _ in 0..((MAX_TAIL_BYTES / 1024) + 32) {
            writeln!(writing, "{filler}").expect("fill");
        }
        writeln!(writing, "{ITEM}").expect("tail");
        drop(writing);
        assert_eq!(codex_turn_open(&file), Some(true));

        // The same stretch, closed at the end: the edge is in the window.
        let mut writing = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .expect("append");
        writeln!(writing, "{COMPLETE}\n{SETTINGS}").expect("close");
        drop(writing);
        assert_eq!(codex_turn_open(&file), Some(false));
    }

    /* ---- what a card shows and is named by (t-103659) ---- */

    /// What a card shows of a stored user turn is the words: no frame around
    /// what was pasted, no machine envelope before the words or after them.
    #[test]
    fn a_card_shows_the_words_without_the_frames_a_cli_wrote() {
        for (said, shown) in [
            (
                "<pasted_content id=\"8a76\">\nfix the sidebar\n</pasted_content id=\"8a76\">",
                "fix the sidebar",
            ),
            (
                "<command-name>/review</command-name>\n<command-args>the diff</command-args>\nand say why",
                "and say why",
            ),
            // A reminder the CLI tucked in after the words, and one between.
            (
                "fix it\n<system-reminder>\nremember the rules\n</system-reminder>",
                "fix it",
            ),
            (
                "before<task-notification>done</task-notification>after",
                "beforeafter",
            ),
            // An envelope's name a person wrote, never closed: their word.
            (
                "why does <system-reminder> show up in my prompt",
                "why does <system-reminder> show up in my prompt",
            ),
            // A tag no table knows stays in what is shown.
            ("<div>keep me</div>", "<div>keep me</div>"),
        ] {
            assert_eq!(shown_words(said).as_deref(), Some(shown), "{said:?}");
        }
    }

    /// A turn that was all machinery shows nothing: a slash command's
    /// records, a background task's notice, and what Codex writes about the
    /// turn's folder under the user's role.
    #[test]
    fn a_turn_that_was_all_machinery_shows_nothing() {
        for said in [
            "<local-command-caveat>Caveat: generated by the user</local-command-caveat>",
            "<command-name>/clear</command-name>\n<command-message>clear</command-message>",
            "<task-notification>\n<task-id>7</task-id>\n</task-notification>",
            "<environment_context>\n  <cwd>/Users/dev/acme</cwd>\n</environment_context>",
            "<recommended_plugins>\nnone\n</recommended_plugins>",
            "<system-reminder>never closed",
            "   ",
        ] {
            assert_eq!(shown_words(said), None, "{said:?}");
        }
    }

    /// A card's NAME is what the person said, never the wrapper a CLI put in
    /// front of it — and a message that is nothing but wrapper yields the
    /// words inside, or no name at all.
    #[test]
    fn a_name_sheds_the_tags_a_cli_dressed_the_words_in() {
        for (said, named) in [
            ("fix the tests", "fix the tests"),
            // A `<` inside the person's own sentence is the person's — untouched.
            (
                "compare a < b in Vec<String>",
                "compare a < b in Vec<String>",
            ),
            (
                "<teammate-message from=\"lead\"><attachment>1 # Orca 소스 지도",
                "1 # Orca 소스 지도",
            ),
            ("<div>keep me</div>", "keep me"),
        ] {
            assert_eq!(naming_words(said).as_deref(), Some(named), "{said:?}");
        }
        for nothing in [
            "  <a><b>  ",
            "<unclosed",
            "",
            "<local-command-caveat>Caveat: generated by the user</local-command-caveat>",
        ] {
            assert_eq!(naming_words(nothing), None, "{nothing:?}");
        }
    }

    /// Typed words are a string or `text` parts. A tool's result rides the
    /// user's role and is nothing a person typed.
    #[test]
    fn a_tools_result_is_nothing_a_person_typed() {
        let typed = serde_json::json!([
            {"type": "text", "text": "look at"},
            {"type": "text", "text": "this"},
        ]);
        let result = serde_json::json!([
            {"type": "tool_result", "tool_use_id": "t1", "content": "total 8"},
        ]);
        assert_eq!(
            [
                typed_words(&serde_json::json!("hello")),
                typed_words(&typed),
                typed_words(&result),
            ],
            [Some("hello".into()), Some("look at this".into()), None]
        );
    }

    /* ---- a letter from another session, shown and named (t-103659) ---- */

    const LETTER: &str = "<cross-session-message from=\"uds:/tmp/cc-socks/0000.sock\" \
                          from-name=\"zerocode-00\" from-mode=\"bypass\">\n\
                          레인이 초록으로 끝났다.\n창 시험이 모두 통과했다.\n\
                          </cross-session-message>";

    /// A letter is named by who sent it and the line it opens with, whatever
    /// a CLI stands beside its frame — on a card's line, in a pane's name
    /// and on a session card alike.
    #[test]
    fn a_letter_is_named_by_its_sender_and_its_first_line() {
        let named = "zerocode-00: 레인이 초록으로 끝났다.";
        for said in [
            LETTER.to_string(),
            format!(
                "Another Claude session sent a message:\n{LETTER}\n\n\
                 This came from another Claude session."
            ),
        ] {
            assert_eq!(
                [prompt_line(&said), naming_words(&said)],
                [Some(named.to_string()), Some(named.to_string())],
                "{said:?}"
            );
            let payload = serde_json::json!({ "prompt": said }).to_string();
            assert_eq!(prompt_in_payload(&payload).as_deref(), Some(named));
        }
    }

    /// A session card shows a letter as who sent it and what it says, the
    /// frame and the CLI's own sentences gone.
    #[test]
    fn a_card_shows_a_letter_as_its_sender_and_what_it_says() {
        let said = format!("Another Claude session sent a message:\n{LETTER}");
        assert_eq!(
            shown_words(&said).as_deref(),
            Some("zerocode-00: 레인이 초록으로 끝났다.\n창 시험이 모두 통과했다.")
        );
    }

    /// A frame that names no sender gives the letter alone, and one that says
    /// nothing gives no line at all.
    #[test]
    fn a_letter_with_no_sender_or_no_words_is_said_as_it_is() {
        let unsigned = "<cross-session-message>\n배포가 끝났다\n</cross-session-message>";
        let blank =
            "<cross-session-message from-name=\"zerocode-00\">\n \n</cross-session-message>";
        assert_eq!(
            [
                prompt_line(unsigned),
                prompt_line(blank),
                shown_words(blank)
            ],
            [Some("배포가 끝났다".to_string()), None, None]
        );
    }

    /// A person who writes the tag's name closed nothing around anything:
    /// the prompt is theirs, word for word.
    #[test]
    fn a_tag_a_person_wrote_is_not_a_letter() {
        for said in [
            "<cross-session-message> 태그가 붙은 프롬프트는 누가 보낸 거야",
            "편지는 <cross-session-message from= 으로 시작한다는데 맞아?",
        ] {
            assert_eq!(shown_words(said).as_deref(), Some(said), "{said:?}");
        }
        assert_eq!(
            prompt_line("편지는 <cross-session-message from= 으로 시작한다는데 맞아?").as_deref(),
            Some("편지는 <cross-session-message from= 으로 시작한다는데 맞아?")
        );
    }

    /// A compaction summary in Claude Code's shape: the preamble, nine
    /// numbered sections, and numbered lists of the summary's own inside them.
    fn compaction_line(summary: &str) -> String {
        serde_json::json!({
            "type": "user",
            "isCompactSummary": true,
            "message": { "role": "user", "content": summary },
        })
        .to_string()
    }

    const SUMMARY: &str = "This session is being continued from a previous conversation.\n\n\
        Summary:\n\
        1. Primary Request and Intent:\n   Add retries to the API client.\n\n\
        2. Key Technical Concepts:\n   - exponential backoff\n\n\
        3. Files and Code Sections:\n   - src/api/client.ts\n     ```ts\n     fn retry() {}\n     ```\n\n\
        4. Errors and fixes:\n   - fetchWithTimeout swallowed network errors; surfaced them.\n\n\
        5. Problem Solving:\n   Retrying POST was rejected: it is not idempotent.\n\n\
        6. All user messages:\n   - \"only GET/PUT/DELETE\"\n\n\
        7. Pending Tasks:\n\
        1. When the job finishes: read its log.\n\
        2. Then: hand the head over.\n\n\
        8. Current Work:\n   Writing the retry test, token sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789.\n\n\
        9. Optional Next Step:\n   Run the client tests.";

    /// A handover keeps what was asked, what broke, what was ruled out and
    /// what stands next — and leaves out the concepts, the files with their
    /// code and the person's messages. A numbered line of the summary's own
    /// (`1. When the job finishes: …`) does not end the section it sits in.
    #[test]
    fn a_compaction_summary_keeps_the_sections_a_handover_needs() {
        let kept = compact_summary_text(&compaction_line(SUMMARY)).expect("a summary");
        for keeps in [
            "1. Primary Request and Intent:",
            "4. Errors and fixes:",
            "Retrying POST was rejected",
            "7. Pending Tasks:",
            "2. Then: hand the head over.",
            "8. Current Work:",
            "9. Optional Next Step:",
        ] {
            assert!(kept.contains(keeps), "{keeps:?} missing from {kept}");
        }
        for drops in [
            "This session is being continued",
            "exponential backoff",
            "fn retry()",
            "only GET/PUT/DELETE",
        ] {
            assert!(!kept.contains(drops), "{drops:?} kept in {kept}");
        }
        assert!(
            !kept.contains("abcdefghijklmnopqrstuvwxyz0123456789"),
            "a credential value rode along: {kept}"
        );
    }

    /// A summary in a shape this does not know is kept whole up to the cap,
    /// and any summary stops at the cap; a line that is not a compaction
    /// summary — the person's own words, an assistant line — is none.
    #[test]
    fn an_unknown_summary_shape_is_kept_whole_and_every_summary_stops_at_its_cap() {
        let plain = compact_summary_text(&compaction_line("## Request\nFix the parser."))
            .expect("a summary");
        assert_eq!(plain, "## Request\nFix the parser.");
        let long = format!(
            "1. Current Work:\n{}",
            "가".repeat(COMPACT_SUMMARY_MAX_CHARS * 2)
        );
        let cut = compact_summary_text(&compaction_line(&long)).expect("a summary");
        assert_eq!(cut.chars().count(), COMPACT_SUMMARY_MAX_CHARS + 1);
        assert!(cut.ends_with('…'));
        let person = serde_json::json!({
            "type": "user",
            "message": { "role": "user", "content": SUMMARY },
        })
        .to_string();
        assert_eq!(compact_summary_text(&person), None);
        let assistant =
            compaction_line(SUMMARY).replace("\"type\":\"user\"", "\"type\":\"assistant\"");
        assert_eq!(compact_summary_text(&assistant), None);
    }

    /// The newest summary in the file is the one read, past the bounded tail;
    /// a transcript never compacted has none.
    #[test]
    fn the_latest_compaction_summary_is_read_past_the_tail() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("session.jsonl");
        let older = compaction_line("1. Current Work:\n   the older work");
        let newer = compaction_line("1. Current Work:\n   the newer work");
        let filler = format!(
            r#"{{"type":"assistant","message":{{"role":"assistant","content":"{}"}}}}"#,
            "x".repeat(1_000)
        );
        let mut text = format!("{older}\n{newer}\n");
        for _ in 0..2_000 {
            text.push_str(&filler);
            text.push('\n');
        }
        std::fs::write(&file, &text).expect("write");
        let found = latest_compact_summary(&file).expect("the newest summary");
        assert!(found.contains("the newer work"), "{found}");
        let never = dir.path().join("never.jsonl");
        std::fs::write(&never, format!("{filler}\n")).expect("write");
        assert_eq!(latest_compact_summary(&never), None);
    }

    /// A made-up ATIF session, in the shape Devin CLI 3000.14.30821 wrote
    /// one (2026-11-21, t-124593): system steps first, then the person's
    /// words, a step that thinks and runs a command and gets its output in
    /// the same step, and a step that answers. No words of a real session.
    fn atif_session(steps: &str) -> String {
        format!(
            r#"{{
  "schema_version": "ATIF-v1.7",
  "session_id": "example-session",
  "agent": {{ "name": "example-agent", "version": "1.0", "model_name": "example-default-model" }},
  "steps": [{steps}],
  "final_metrics": {{ "total_steps": 0 }}
}}"#
        )
    }

    const ATIF_SYSTEM: &str = r#"{ "step_id": 1, "timestamp": "2026-01-02T03:04:05.123456+09:00", "source": "system", "message": "You are an example agent." }"#;
    const ATIF_USER: &str = r#"{ "step_id": 2, "timestamp": "2026-01-02T03:04:06.000000+09:00", "source": "user", "message": "list the example folder" }"#;
    const ATIF_CALL: &str = r#"{
      "step_id": 3, "timestamp": "2026-01-02T03:04:07.123456789+09:00", "source": "agent",
      "model_name": "example-model", "message": "", "reasoning_content": "The folder is listed with ls.",
      "tool_calls": [ { "tool_call_id": "call-1", "function_name": "exec", "arguments": { "command": "ls example" } } ],
      "observation": { "results": [ { "source_call_id": "call-1", "content": "a.txt\nb.txt" } ] },
      "metrics": { "prompt_tokens": 1200, "completion_tokens": 30 }
    }"#;
    const ATIF_ANSWER: &str = r#"{
      "step_id": 4, "timestamp": "2026-01-02T03:04:08.5+09:00", "source": "agent",
      "model_name": "example-model", "message": "It holds a.txt and b.txt.",
      "metrics": { "prompt_tokens": 1500, "completion_tokens": 12, "cached_tokens": 1100 }
    }"#;

    #[test]
    fn an_atif_document_reads_as_the_turns_of_its_steps() {
        let text = atif_session(&[ATIF_SYSTEM, ATIF_USER, ATIF_CALL, ATIF_ANSWER].join(","));
        let read = document_read(&text, Detail::Clipped).expect("a document");
        assert_eq!(read.steps.len(), 4, "every step keeps its place");
        assert_eq!(read.settled, 4);
        assert!(read.steps[0].is_empty(), "a system step is no one's speech");
        let roles = |at: usize| {
            read.steps[at]
                .iter()
                .map(|turn| turn.role.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(roles(1), ["user"]);
        assert_eq!(read.steps[1][0].text, "list the example folder");
        assert_eq!(
            read.steps[1][0].at_ms,
            crate::civil::epoch_ms_of_iso("2026-01-01T18:04:06Z")
        );
        // The empty message says nothing; the thought, the call and its result do.
        assert_eq!(roles(2), ["thinking", "tool", "tool_result"]);
        let call = read.steps[2][1].tool.as_ref().expect("the call");
        assert_eq!(
            (
                call.call_id.as_str(),
                call.name.as_str(),
                call.input.as_str()
            ),
            ("call-1", "exec", "ls example")
        );
        let result = &read.steps[2][2];
        assert_eq!(result.text, "a.txt\nb.txt");
        let answered = result.tool.as_ref().expect("the result");
        assert_eq!(
            (answered.call_id.as_str(), answered.name.as_str()),
            ("call-1", "exec")
        );
        // Nine digits past the second, and a zone: read to the millisecond.
        assert_eq!(
            read.steps[2][0].at_ms,
            Some(crate::civil::epoch_ms_of_iso("2026-01-01T18:04:07.123Z").expect("a stamp"))
        );
        assert_eq!(roles(3), ["assistant"]);
        assert_eq!(read.steps[3][0].text, "It holds a.txt and b.txt.");
        assert_eq!(read.model.as_deref(), Some("example-model"));
        assert_eq!(
            read.usage,
            Some(TranscriptUsage {
                tokens: 1500,
                window: 0
            })
        );
    }

    /// A last step whose call has no result yet is held back — its CLI writes
    /// the result into that same step — and a step after it settles it.
    #[test]
    fn a_last_call_waiting_on_its_result_is_held_back() {
        let waiting = ATIF_CALL.replace(
            r#""observation": { "results": [ { "source_call_id": "call-1", "content": "a.txt\nb.txt" } ] },"#,
            "",
        );
        let read = document_read(
            &atif_session(&[ATIF_USER, &waiting].join(",")),
            Detail::Clipped,
        )
        .expect("a document");
        assert_eq!((read.steps.len(), read.settled), (2, 1));
        let read = document_read(
            &atif_session(&[ATIF_USER, &waiting, ATIF_ANSWER].join(",")),
            Detail::Clipped,
        )
        .expect("a document");
        assert_eq!((read.steps.len(), read.settled), (3, 3));
    }

    /// A document read while its CLI was writing it is no document yet; one
    /// with no agent step names the model its agent was started on.
    #[test]
    fn a_document_cut_mid_write_is_not_read_and_the_agent_names_the_model() {
        let text = atif_session(&[ATIF_SYSTEM, ATIF_USER].join(","));
        assert_eq!(
            document_read(&text[..text.len() / 2], Detail::Clipped),
            None
        );
        assert_eq!(document_read("[]", Detail::Clipped), None);
        let read = document_read(&text, Detail::Clipped).expect("a document");
        assert_eq!(read.model.as_deref(), Some("example-default-model"));
        assert_eq!(read.usage, None);
    }

    /// The session the person's pane stopped at its first turn on held six
    /// prompts in 61 steps when its file was read (2026-11-22): the reader
    /// reads every turn of such a document, in order, a prompt written as
    /// text parts as well as one written as a string — the page's first-turn
    /// stop was not the reader's (t-125261).
    #[test]
    fn a_six_turn_document_of_sixty_one_steps_reads_every_turn_in_order() {
        let mut steps: Vec<String> = vec![ATIF_SYSTEM.to_string()];
        for turn in 0..6 {
            let id = steps.len() + 1;
            let said = if turn == 2 {
                format!(r#"[{{"type":"text","text":"user turn {turn}"}}]"#)
            } else {
                format!(r#""user turn {turn}""#)
            };
            steps.push(format!(
                r#"{{"step_id":{id},"timestamp":"2026-01-02T03:04:{:02}Z","source":"user","message":{said}}}"#,
                turn * 10
            ));
            for call in 0..8 {
                let id = steps.len() + 1;
                steps.push(format!(
                    r#"{{"step_id":{id},"source":"agent","model_name":"example-model","message":"","tool_calls":[{{"tool_call_id":"t{turn}-c{call}","function_name":"exec","arguments":{{"command":"echo {turn}-{call}"}}}}],"observation":{{"results":[{{"source_call_id":"t{turn}-c{call}","content":"out {turn}-{call}"}}]}},"metrics":{{"prompt_tokens":{}}}}}"#,
                    20_000 + id * 100
                ));
            }
            let id = steps.len() + 1;
            steps.push(format!(
                r#"{{"step_id":{id},"source":"agent","model_name":"example-model","message":"answer turn {turn}","metrics":{{"prompt_tokens":{}}}}}"#,
                20_000 + id * 100
            ));
        }
        assert_eq!(steps.len(), 61);
        let read = document_read(&atif_session(&steps.join(",")), Detail::Clipped)
            .expect("a 61-step document");
        assert_eq!((read.steps.len(), read.settled), (61, 61));
        let said = |role: &str| -> Vec<String> {
            read.steps
                .iter()
                .flatten()
                .filter(|turn| turn.role == role)
                .map(|turn| turn.text.clone())
                .collect()
        };
        assert_eq!(
            said("user"),
            (0..6)
                .map(|turn| format!("user turn {turn}"))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            said("assistant"),
            (0..6)
                .map(|turn| format!("answer turn {turn}"))
                .collect::<Vec<_>>()
        );
        assert_eq!(said("tool").len(), 48);
        assert_eq!(said("tool_result").len(), 48);
        assert_eq!(read.model.as_deref(), Some("example-model"));
        assert_eq!(
            read.usage,
            Some(TranscriptUsage {
                tokens: 26_100,
                window: 0
            })
        );
    }

    #[test]
    fn antigravity_jsonl_reads_turns_model_usage_and_timestamps() {
        let lines = [
            serde_json::json!({
                "step_index": 0,
                "source": "SYSTEM",
                "type": "SYSTEM_MESSAGE",
                "status": "DONE",
                "created_at": "2026-01-01T00:00:00Z",
                "content": "internal system prompt"
            }),
            serde_json::json!({
                "step_index": 1,
                "source": "USER",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-01-01T00:00:01Z",
                "content": "<ADDITIONAL_METADATA>\ntime\n</ADDITIONAL_METADATA>\n<USER_REQUEST>\nfix the parser\n</USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nnone\n</USER_SETTINGS_CHANGE>"
            }),
            serde_json::json!({
                "step_index": 2,
                "source": "HUMAN",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-01-01T00:00:02Z",
                "content": "non-model planner line should be ignored"
            }),
            serde_json::json!({
                "step_index": 3,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-01-01T00:00:03Z",
                "model": "gemini-4-example",
                "input_tokens": 1200,
                "cache_read_tokens": 800,
                "output_tokens": 150,
                "thinking": "Let me read the file first.",
                "content": "Checking the parser now.",
                "tool_calls": [
                    {
                        "name": "read_file",
                        "args": {
                            "Path": "\"/Users/dev/repo/src/lib.rs\"",
                            "StartLine": "10",
                            "EndLine": "30"
                        }
                    }
                ]
            }),
            serde_json::json!({
                "step_index": 4,
                "source": "MODEL",
                "type": "GENERIC",
                "status": "DONE",
                "created_at": "2026-01-01T00:00:04Z",
                "content": "pub fn parse() {}"
            }),
        ]
        .map(|row| row.to_string())
        .join("\n");

        let turns = turns_in(&lines);
        let roles: Vec<&str> = turns.iter().map(|t| t.role.as_str()).collect();
        assert_eq!(
            roles,
            ["user", "thinking", "assistant", "tool", "tool_result"]
        );
        assert_eq!(turns[0].text, "fix the parser");
        assert_eq!(
            turns[0].at_ms,
            crate::civil::epoch_ms_of_iso("2026-01-01T00:00:01Z")
        );
        assert_eq!(turns[1].text, "Let me read the file first.");
        assert_eq!(turns[2].text, "Checking the parser now.");
        assert_eq!(
            turns[3].text,
            "read_file · /Users/dev/repo/src/lib.rs:10-30"
        );
        let tool = turns[3].tool.as_ref().expect("tool");
        assert_eq!(tool.kind, "read");
        assert_eq!(
            tool.file.as_ref().map(|f| f.path.as_str()),
            Some("/Users/dev/repo/src/lib.rs")
        );
        assert_eq!(turns[4].text, "pub fn parse() {}");
        assert_eq!(
            turns[4].at_ms,
            crate::civil::epoch_ms_of_iso("2026-01-01T00:00:04Z")
        );
        assert_eq!(model_in(&lines).as_deref(), Some("gemini-4-example"));
        assert_eq!(
            usage_in(&lines),
            Some(TranscriptUsage {
                tokens: 2000,
                window: 0
            })
        );
        assert_eq!(
            last_assistant_words(&std::path::PathBuf::from("/nonexistent")),
            None
        );
        assert_eq!(
            assistant_line_text(lines.lines().nth(3).unwrap()),
            Some("Checking the parser now.".to_string())
        );
    }

    #[test]
    fn atif_document_handles_unmatched_results_and_errors() {
        let step = serde_json::json!({
            "step_id": 1,
            "timestamp": "2026-01-02T03:04:05Z",
            "source": "agent",
            "model_name": "example-model",
            "reasoning_content": "checking files",
            "message": "running check",
            "tool_calls": [
                {"tool_call_id": "c1", "function_name": "exec", "arguments": {"command": "cargo test"}}
            ],
            "observation": {
                "results": [
                    {"source_call_id": "c1", "content": "failed", "is_error": true},
                    {"source_call_id": "orphan-1", "tool_name": "Bash", "content": "extra output"}
                ]
            },
            "metrics": {"prompt_tokens": 500}
        });
        let doc = atif_session(&step.to_string());
        let read = document_read(&doc, Detail::Clipped).expect("doc");
        assert_eq!(read.settled, 1);
        let roles: Vec<&str> = read.steps[0].iter().map(|t| t.role.as_str()).collect();
        assert_eq!(
            roles,
            [
                "thinking",
                "assistant",
                "tool",
                "tool_result",
                "tool_result"
            ]
        );
        assert!(read.steps[0][3].tool.as_ref().unwrap().is_error);
        assert_eq!(read.steps[0][4].text, "extra output");
        assert_eq!(read.steps[0][4].tool.as_ref().unwrap().call_id, "orphan-1");
    }

    #[test]
    fn pty_block_turns_builds_canonical_tool_and_result_pairs() {
        let ok = pty_block_turns("cargo test", "all passed", Some(0), Some(1_700_000_000_000));
        assert_eq!(ok.len(), 2);
        assert_eq!(ok[0].role, "tool");
        assert_eq!(ok[0].text, "Bash · cargo test");
        assert_eq!(ok[1].role, "tool_result");
        assert_eq!(ok[1].text, "all passed");
        let t0 = ok[0].tool.as_ref().unwrap();
        let t1 = ok[1].tool.as_ref().unwrap();
        assert_eq!(t0.call_id, t1.call_id);
        assert!(t0.call_id.starts_with("pty-"));
        assert!(!t0.is_error && !t1.is_error);
        assert_eq!((t0.name.as_str(), t0.kind.as_str()), ("Bash", "bash"));

        let failed_empty = pty_block_turns("false", "", Some(1), None);
        assert_eq!(failed_empty.len(), 2);
        assert!(failed_empty[0].tool.as_ref().unwrap().is_error);
        assert!(failed_empty[1].tool.as_ref().unwrap().is_error);
        assert_eq!(failed_empty[1].text, "Exit code 1");

        let running = pty_block_turns("sleep 5", "", None, Some(10));
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].role, "tool");

        let fallback = pty_block_turns("", "ssh output", None, Some(20));
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].role, "tool_result");
        assert_eq!(fallback[0].text, "ssh output");

        assert!(pty_block_turns("   ", "  ", None, None).is_empty());
    }
}
