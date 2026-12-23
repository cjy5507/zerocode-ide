//! Context compression: structural, model-facing compression of tool outputs.
//!
//! The dispatch pipeline serializes every tool result as *pretty JSON* before
//! it becomes a `tool_result` block — so the model pays for JSON escaping
//! (`\n`, `\"` are two chars each), indentation, and absolute paths repeated
//! on every grep match line. This module rewrites those envelopes into a
//! compact plain-text view *without dropping information*:
//!
//! - `read_file` / `bash`: unwrap the JSON envelope; file/stdout content is
//!   reproduced byte-identically (lossless — only the wrapper changes).
//! - `grep_search` (content mode): group match lines per file so the absolute
//!   path appears once per file instead of once per line.
//! - `grep_search` / `glob_search` file lists: render paths relative to the
//!   workspace root, stated once in the header (reconstructible — lossless).
//! - `bash` stdout/stderr additionally strip ANSI escapes and collapse runs of
//!   identical lines into `… ⟨repeated ×N⟩` markers (information-preserving).
//!
//! Guarantees:
//! - **Fail-open**: anything that does not parse as the expected envelope is
//!   returned untouched.
//! - **Never worse**: if the compressed view is not actually smaller, the
//!   original is returned untouched.
//! - **No model calls, no I/O**: pure string transformation, hot-path safe.
//!
//! This layer runs *before* `truncate_tool_output`, so when a large output is
//! compressed under the truncation limit, content that would have been cut
//! off survives instead — compression both saves tokens on small outputs and
//! recovers information on large ones. The session still keeps the original
//! output; only the provider-facing view is compressed.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use core_types::tool_names::{CoreTool, ADVISOR, APPLY_PATCH};

use crate::bash::BashCommandOutput;
use crate::live_output::strip_ansi;
use crate::file_ops::{GlobSearchOutput, GrepSearchOutput, ReadFileOutput};

/// Minimum chars a rewrite must save before we prefer it over the original.
/// Below this the churn (different shape for the model, artifact bookkeeping)
/// is not worth single-digit savings.
const MIN_SAVINGS_CHARS: usize = 24;

/// The file tool a notice tells the model to re-read a window with, under the
/// name the model calls it.
const READ: &str = CoreTool::Read.wire();

/// When the lossless unwrap of a `read_file` is still longer than this, the
/// head-only truncation cut in `truncate_tool_output` would discard the whole
/// tail of the file. At that point an *outline* view (structure kept, deep
/// bodies elided with explicit re-read instructions) shows the model the
/// entire file instead of its first ~27%. Mirrors
/// `TruncationConfig::default().default_max_chars`.
const OUTLINE_THRESHOLD_CHARS: usize = 30_000;

/// Indentation (spaces) at and below which a line counts as *structure* for
/// the outline view. rustfmt puts top-level items at 0 and impl/trait members
/// at 4; deeper lines are bodies.
const OUTLINE_KEEP_INDENT: usize = 4;

/// Elided runs shorter than this are kept verbatim — a 3-line body is cheaper
/// than its elision marker.
const OUTLINE_MIN_ELIDE_RUN: usize = 4;

/// Runs of identical lines longer than this are collapsed (bash output only).
const REPEAT_COLLAPSE_THRESHOLD: usize = 3;

/// The outcome of a compression pass over a single tool output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressionOutcome {
    /// Model-facing content: compressed view, or the original when no
    /// rewrite applied (`was_compressed == false`).
    pub content: String,
    /// Whether `content` differs from the input.
    pub was_compressed: bool,
    /// Unicode char count of the input.
    pub original_chars: usize,
    /// Unicode char count of `content`.
    pub compressed_chars: usize,
}

impl CompressionOutcome {
    fn unchanged(raw: &str) -> Self {
        let chars = raw.chars().count();
        Self {
            content: raw.to_string(),
            was_compressed: false,
            original_chars: chars,
            compressed_chars: chars,
        }
    }

    fn pick_smaller(raw: &str, candidate: String) -> Self {
        let original_chars = raw.chars().count();
        let compressed_chars = candidate.chars().count();
        if compressed_chars + MIN_SAVINGS_CHARS <= original_chars {
            Self {
                content: candidate,
                was_compressed: true,
                original_chars,
                compressed_chars,
            }
        } else {
            Self::unchanged(raw)
        }
    }
}

/// Kill switch for the wire-facing compression pass:
/// `ZO_DISABLE_CONTEXT_COMPRESSION=1` (or `true`) sends every tool result
/// to the model verbatim, exactly as before. Read once per process.
#[must_use]
pub fn compression_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        !matches!(
            std::env::var("ZO_DISABLE_CONTEXT_COMPRESSION").as_deref(),
            Ok("1" | "true")
        )
    })
}

/// How much of a tool result may be rewritten on the way to the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireRewrite {
    /// Structure-preserving rewrites only: envelope removal, grouping,
    /// deduplication. Nothing the caller asked for is elided.
    ///
    /// This is what the newest tool result in a request gets. The model called
    /// that tool *this turn*; handing back an outline of the file, or its first
    /// 120 lines and last 40, answers a question it did not ask — and it cannot
    /// tell that the rest existed without reading again.
    Lossless,
    /// Also permit the views that elide content for oversized results. Correct
    /// for history, where the full text has already served its purpose and the
    /// context budget matters more than re-reading it verbatim.
    Full,
}

/// Model-facing view of one tool result, for the provider wire conversion
/// (`convert_messages`). The session keeps the original output (so history,
/// TUI rendering, and reversibility are untouched); only what the model sees
/// is compressed. Error outputs and disabled compression pass through
/// verbatim. Deterministic, so the prompt-cache prefix stays stable across
/// turns.
#[must_use]
pub fn wire_tool_output(
    output: &str,
    tool_name: &str,
    is_error: bool,
    rewrite: WireRewrite,
) -> String {
    if is_error || !compression_enabled() {
        return output.to_string();
    }
    // Every request revisits all older results. Only reads (including
    // shell reads) can change when they move into history.
    let rewrite = match rewrite {
        WireRewrite::Lossless if !matches!(CoreTool::of(tool_name), Some(CoreTool::Read | CoreTool::Bash)) => WireRewrite::Full,
        other => other,
    };
    let key = wire_memo_key(tool_name, output, rewrite);
    if let Some(hit) = wire_memo_get(key) {
        return hit;
    }
    let computed = compress_wire_view(output, tool_name, rewrite);
    wire_memo_put(key, &computed);
    computed
}

/// The uncached wire transform: strip any recovery notice, compress the body,
/// then re-append the notice and what the conversation wrote after the result.
/// Only the wire compacts named envelopes; doing so at dispatch would store a
/// recovery artifact for mere indentation.
fn compress_wire_view(output: &str, tool_name: &str, rewrite: WireRewrite) -> String {
    let (envelope, after) = split_envelope(output);
    let (body, recovery_notice) = take_recovery_notice(envelope);
    let mut content = match CoreTool::of(tool_name) {
        Some(tool) => compress_core(&body, tool, None, rewrite),
        None => compress_named_envelope(&body, tool_name),
    }.content;
    if let Some(notice) = recovery_notice {
        content.push('\n');
        content.push_str(&notice);
    }
    content.push_str(after);
    content
}

/// A stored result as the JSON envelope its tool returned and whatever was
/// written after it: a hook's words, a repetition notice, a review's line, the
/// way back to a cut output. All of `output` and nothing when it does not open
/// with a whole JSON object.
pub(crate) fn split_envelope(output: &str) -> (&str, &str) {
    let mut values = serde_json::Deserializer::from_str(output).into_iter::<serde::de::IgnoredAny>();
    if output.starts_with('{') && matches!(values.next(), Some(Ok(_))) {
        output.split_at(values.byte_offset())
    } else {
        (output, "")
    }
}

/// Most bytes of views the wire-compression memo keeps.
///
/// A request walks its whole history in order, so the memo has to hold every
/// distinct result of the conversations a process is serving. One smaller
/// than that set lets go, on each request, of exactly the views the next
/// request asks for first, and from then on every request compresses every
/// result again. It used to keep 256 views. Measured on this machine's
/// sessions (2026-11-16): 11 of the 120 largest hold more distinct results
/// than that — up to 483, whose views come to 1.3 MB — and building one
/// request's views cost them as much as with no memo at all (8 to 12 ms in a
/// test build).
///
/// Four mebibytes is three times the largest of those sets, which leaves room
/// for the sub-agents of a fan-out. It is what a process that runs long ends
/// up holding, not only a ceiling: reads can have both a lossless and a
/// historical view. Only this budget lets a view go, not a compaction or the end of a
/// conversation. Once it is full the oldest views go first, in use or not,
/// and one in use is made again by the next request: a few views a request
/// while the views in use are well under the budget, every view again as
/// they near it.
const WIRE_MEMO_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Most views it keeps, whatever their size: the bound on the map itself when
/// the results are very many and very small.
const WIRE_MEMO_MAX_VIEWS: usize = 8_192;

/// The views kept, oldest first.
///
/// A view is kept as it was first made. A grep or glob view names the
/// directory the process is in at that moment as the root its paths are
/// relative to, and a read view shortens its neighbours against it, so a view
/// made before `EnterWorktree` moved the process keeps that root and those
/// paths: a result reads the same in every later request, which is what
/// keeps the prompt-cache prefix stable.
#[derive(Default)]
struct WireMemo {
    map: HashMap<(u64, u64), String>,
    order: VecDeque<(u64, u64)>,
    /// Bytes of the views in `map`.
    bytes: usize,
}

impl WireMemo {
    fn get(&self, key: (u64, u64)) -> Option<String> {
        self.map.get(&key).cloned()
    }

    /// Keep `view` under `key`, letting the oldest views go until it fits in
    /// `max_bytes` and `max_views`. A view larger than the whole budget is
    /// not kept: it would push everything else out and still not fit.
    fn put(&mut self, key: (u64, u64), view: &str, max_bytes: usize, max_views: usize) {
        if self.map.contains_key(&key) || view.len() > max_bytes || max_views == 0 {
            return;
        }
        while self.order.len() >= max_views || self.bytes + view.len() > max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(gone) = self.map.remove(&oldest) {
                self.bytes -= gone.len();
            }
        }
        self.bytes += view.len();
        self.map.insert(key, view.to_string());
        self.order.push_back(key);
    }
}

fn wire_memo() -> &'static Mutex<WireMemo> {
    static MEMO: OnceLock<Mutex<WireMemo>> = OnceLock::new();
    MEMO.get_or_init(Mutex::default)
}

/// The multiplier of 64-bit FNV-1a.
const WIRE_FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// 128-bit content key: two FNV-1a streams over `tool_name` + NUL + `output`
/// from distinct offset bases, so a hash collision returning a *wrong* cached
/// view is statistically impossible (the failure mode that would matter for
/// correctness).
///
/// Both streams are fed in one walk of the bytes: the key is made for every
/// result of every request, hit or miss, so a hit is one walk and one copy.
fn wire_memo_key(tool_name: &str, output: &str, rewrite: WireRewrite) -> (u64, u64) {
    // The permitted rewrite depth changes the view, so it seeds the hash rather
    // than being ignored — otherwise the lossless view of the newest result and
    // the elided view of the same bytes in history would share one cache slot.
    let (mut first, mut second): (u64, u64) = match rewrite {
        WireRewrite::Lossless => (0xcbf2_9ce4_8422_2325, 0x0102_0304_0506_0708),
        WireRewrite::Full => (0x9e37_79b9_7f4a_7c15, 0x8ebc_6af0_9c88_c6e3),
    };
    for bytes in [tool_name.as_bytes(), b"\0".as_slice(), output.as_bytes()] {
        for &byte in bytes {
            first = (first ^ u64::from(byte)).wrapping_mul(WIRE_FNV_PRIME);
            second = (second ^ u64::from(byte)).wrapping_mul(WIRE_FNV_PRIME);
        }
    }
    (first, second)
}

fn wire_memo_get(key: (u64, u64)) -> Option<String> {
    wire_memo().lock().ok()?.get(key)
}

fn wire_memo_put(key: (u64, u64), value: &str) {
    if let Ok(mut memo) = wire_memo().lock() {
        memo.put(key, value, WIRE_MEMO_MAX_BYTES, WIRE_MEMO_MAX_VIEWS);
    }
}

/// The recovery notice a cut result carries as a key of its envelope.
fn take_recovery_notice(output: &str) -> (Cow<'_, str>, Option<String>) {
    // Don't parse the entire result just to find out there is no notice.
    // A JSON key can also spell any of its letters with a Unicode escape.
    if !output.contains("\"recoveryNotice\"") && !output.contains("\\u") {
        return (Cow::Borrowed(output), None);
    }

    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(output) else {
        return (Cow::Borrowed(output), None);
    };
    let Some(object) = value.as_object_mut() else {
        return (Cow::Borrowed(output), None);
    };
    let Some(notice) = object
        .remove("recoveryNotice")
        .and_then(|value| value.as_str().map(ToOwned::to_owned))
    else {
        return (Cow::Borrowed(output), None);
    };
    let body = serde_json::to_string_pretty(&value).unwrap_or_else(|_| output.to_string());
    (Cow::Owned(body), Some(notice))
}

/// Compress one tool output for the model. `workspace_root` (when known)
/// shortens absolute paths to workspace-relative ones; the root is stated in
/// the header so nothing is lost.
#[must_use]
pub fn compress_tool_output(
    raw: &str,
    tool_name: &str,
    workspace_root: Option<&Path>,
) -> CompressionOutcome {
    compress_tool_output_with(raw, tool_name, workspace_root, WireRewrite::Full)
}

/// [`compress_tool_output`], bounded by how much rewriting is permitted.
#[must_use]
pub fn compress_tool_output_with(
    raw: &str,
    tool_name: &str,
    workspace_root: Option<&Path>,
    rewrite: WireRewrite,
) -> CompressionOutcome {
    // Every spelling a result arrives under — the handler's `read_file`, the
    // wire's `Read`, a short form — reaches one compressor through the one
    // name table (`core_types::tool_names`); a name outside it used to fall
    // through to `unchanged` and forfeit the compression.
    match CoreTool::of(tool_name) {
        Some(tool) => compress_core(raw, tool, workspace_root, rewrite),
        None => CompressionOutcome::unchanged(raw),
    }
}

fn compress_core(raw: &str, tool: CoreTool, workspace_root: Option<&Path>, rewrite: WireRewrite) -> CompressionOutcome {
    match tool {
        CoreTool::Read => compress_read_file(raw, rewrite, workspace_root),
        CoreTool::Bash => compress_bash(raw, rewrite),
        CoreTool::Grep => compress_grep(raw, workspace_root),
        CoreTool::Glob => compress_glob(raw, workspace_root),
        // `MultiEdit` returns the same envelope as `edit_file` (`filePath` +
        // `structuredPatch`, plus `editsApplied`); left out it shipped its
        // argument echo (r31 §4 proposal 1).
        CoreTool::Edit | CoreTool::MultiEdit => compress_edit_file(raw),
        CoreTool::Write => compress_write_file(raw),
    }
}

// ---------------------------------------------------------------------------
// skill bodies / ToolSearch — wire only
// ---------------------------------------------------------------------------

/// The tools whose whole result is one JSON document zo itself printed with
/// indentation, and whose every value the model may still need. On the wire
/// such a result keeps every key and value where it was and loses the
/// indentation alone ([`compress_json_whitespace`]).
///
/// The table is names, not a test of the text, on purpose. A result that
/// merely happens to be JSON — a file an MCP server read, a command's output —
/// is content, and its whitespace is the content's.
const INDENTED_ENVELOPES: &[&str] = &[
    "ToolSearch", "TodoWrite", "Agent", "AskUserQuestion", APPLY_PATCH, ADVISOR,
];

/// Envelopes outside the core table that reach the model as pretty JSON.
///
/// A skill arrives as its `SKILL.md` escaped into one JSON string beside a
/// second copy of its description, and `ToolSearch` indents every schema it
/// returns: seven days of one machine's conversations to 2026-11-10 held
/// 1.4M characters of the two.
///
/// `TodoWrite` keeps both of its lists. The one it held BEFORE the call
/// (`oldTodos`) is not always something the model still has — after a
/// compaction, or in a conversation taken up again — and what a conversation
/// is handed of a plan is a thing the end-to-end suite reads off the wire. A
/// view that dropped that list was taken back out on 2026-11-10 for exactly
/// that; only the indentation goes.
fn compress_named_envelope(raw: &str, tool_name: &str) -> CompressionOutcome {
    // A skill body comes from three tools — `Skill`, and `skill_search` and
    // `skill_load` behind `CapabilityInvoke` — so it is told by its shape, not
    // by a name. The two substring checks keep every other result (an MCP
    // answer of tens of kilobytes) from being parsed just to be turned away.
    if raw.starts_with('{') && raw.contains("\"prompt\"") && raw.contains("\"skill") {
        if let Some(view) = skill_envelope_view(raw) {
            return CompressionOutcome::pick_smaller(raw, view);
        }
    }
    if INDENTED_ENVELOPES.contains(&tool_name) {
        return compress_json_whitespace(raw);
    }
    CompressionOutcome::unchanged(raw)
}

/// A skill result as text: one header line a skill, then its `SKILL.md` as
/// the file is written.
///
/// Three envelopes carry skill bodies: `Skill` (one skill at the top level),
/// `skill_load` (`skills`, `unknown`) and `skill_search` (`skills`, `others`,
/// and how they were ranked). In all of them the body is a JSON string, so
/// every newline of a procedure the model is about to follow arrives as two
/// characters on one long line. The description is dropped when the body's
/// own frontmatter states it, which is the usual case; every other field is
/// kept. `None` when the shape is not one of these or a field is missing —
/// the caller then leaves the result as it is.
fn skill_envelope_view(raw: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let object = value.as_object()?;
    let mut view = String::with_capacity(raw.len());
    if let Some(skills) = object.get("skills").and_then(|v| v.as_array()) {
        only_keys(object, SKILL_LIST_KEYS)?;
        view.push_str("[skills]");
        if let Some(ranked_by) = object.get("rankedBy").and_then(|v| v.as_str()) {
            let _ = write!(view, " ranked by {ranked_by}");
        }
        if let Some(outcome) = object.get("outcome").and_then(|v| v.as_str()) {
            let _ = write!(view, " · judgment {outcome}");
        }
        if let Some(installed) = object.get("installed").and_then(serde_json::Value::as_u64) {
            let _ = write!(view, " · {installed} installed");
        }
        let _ = writeln!(view, " · {} loaded", skills.len());
        for skill in skills {
            push_skill(&mut view, skill.as_object()?)?;
        }
        // A search's lesser matches: a line each, name, reading and what the
        // skill is for (t-115139 Z4).
        if let Some(described) = object.get("described").and_then(|v| v.as_array()) {
            for skill in described {
                let name = skill.get("skill").and_then(|v| v.as_str())?;
                let _ = write!(view, "[skill, not loaded] {name}");
                if let Some(reading) = skill.get("reading").and_then(serde_json::Value::as_f64) {
                    let _ = write!(view, " · reading {reading:.2}");
                }
                if let Some(description) = skill.get("description").and_then(|v| v.as_str()) {
                    let _ = write!(view, " — {description}");
                }
                view.push('\n');
            }
        }
        if let Some(others) = object.get("others").and_then(|v| v.as_array()) {
            let names = others.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>();
            if !names.is_empty() {
                let _ = writeln!(view, "[others, not loaded] {}", names.join(", "));
            }
        }
        if let Some(unknown) = object.get("unknown").and_then(|v| v.as_array()) {
            for miss in unknown {
                let asked = miss.get("asked").and_then(|v| v.as_str())?;
                let suggestions = miss
                    .get("suggestions")
                    .and_then(|v| v.as_array())
                    .map(|names| names.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>())
                    .unwrap_or_default();
                let _ = writeln!(
                    view,
                    "[unknown] {asked} — closest: {}",
                    if suggestions.is_empty() { "none".to_string() } else { suggestions.join(", ") }
                );
            }
        }
        if let Some(note) = object.get("note").and_then(|v| v.as_str()) {
            let _ = writeln!(view, "[note] {note}");
        }
        return Some(view);
    }
    // `Skill`: the one skill is the envelope.
    push_skill(&mut view, object)?;
    Some(view)
}

/// Every key a skill list may carry (`SkillSearchOutput`, `SkillLoadOutput`).
const SKILL_LIST_KEYS: &[&str] = &[
    "rankedBy", "outcome", "installed", "skills", "described", "others", "unknown", "note",
];
/// Every key one skill may carry (`SkillOutput`, `LoadedSkill`).
pub(crate) const SKILL_KEYS: &[&str] = &[
    "skill", "path", "args", "description", "origin", "reading", "confidence", "prompt",
];

/// `Some` when the object holds no key outside `known`. The view is built
/// from named fields, so a field added to an envelope later would be dropped
/// without a word; an envelope with a key this module has not heard of is
/// left as JSON instead.
fn only_keys(object: &serde_json::Map<String, serde_json::Value>, known: &[&str]) -> Option<()> {
    object
        .keys()
        .all(|key| known.contains(&key.as_str()))
        .then_some(())
}

/// One skill: `[skill] name · path · origin`, the fields a search adds, the
/// arguments a `Skill` call passed, then the body verbatim.
fn push_skill(
    view: &mut String,
    skill: &serde_json::Map<String, serde_json::Value>,
) -> Option<()> {
    only_keys(skill, SKILL_KEYS)?;
    let name = skill.get("skill").and_then(|v| v.as_str())?;
    let prompt = skill.get("prompt").and_then(|v| v.as_str())?;
    let _ = write!(view, "[skill] {name}");
    for key in ["path", "origin"] {
        if let Some(text) = skill.get(key).and_then(|v| v.as_str()) {
            let _ = write!(view, " · {text}");
        }
    }
    for key in ["reading", "confidence"] {
        if let Some(number) = skill.get(key).and_then(serde_json::Value::as_f64) {
            let _ = write!(view, " · {key} {number:.2}");
        }
    }
    view.push('\n');
    if let Some(args) = skill.get("args").and_then(|v| v.as_str()) {
        let _ = writeln!(view, "[args] {args}");
    }
    if let Some(description) = skill.get("description").and_then(|v| v.as_str()) {
        if !prompt.contains(description) {
            let _ = writeln!(view, "[description] {description}");
        }
    }
    view.push_str(prompt);
    if !prompt.ends_with('\n') {
        view.push('\n');
    }
    Some(())
}

/// The same JSON without the indentation it was printed with: the whitespace
/// between tokens is dropped and every other byte is kept, in order, so the
/// result parses to the same value with its keys where they were. Text that
/// is not JSON is left alone.
fn compress_json_whitespace(raw: &str) -> CompressionOutcome {
    if serde_json::from_str::<serde::de::IgnoredAny>(raw).is_err() {
        return CompressionOutcome::unchanged(raw);
    }
    let mut compact = String::with_capacity(raw.len());
    let mut in_string = false;
    let mut escaped = false;
    for ch in raw.chars() {
        if in_string {
            compact.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
            compact.push(ch);
        } else if !matches!(ch, ' ' | '\n' | '\r' | '\t') {
            compact.push(ch);
        }
    }
    CompressionOutcome::pick_smaller(raw, compact)
}

// ---------------------------------------------------------------------------
// edit_file / write_file
// ---------------------------------------------------------------------------

/// `edit_file` returns the model's own arguments back (`oldString`,
/// `newString`) plus the applied diff (`structuredPatch`). The echo is pure
/// duplication — the model already holds its `tool_use` input in context —
/// and the patch carries the before/after lines anyway. The compact view is
/// the path header plus the patch as unified-diff text.
fn compress_edit_file(raw: &str) -> CompressionOutcome {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return CompressionOutcome::unchanged(raw);
    };
    let Some(obj) = value.as_object() else {
        return CompressionOutcome::unchanged(raw);
    };
    let Some(path) = obj.get("filePath").and_then(|v| v.as_str()) else {
        return CompressionOutcome::unchanged(raw);
    };
    let Some(hunks) = obj.get("structuredPatch").and_then(|v| v.as_array()) else {
        return CompressionOutcome::unchanged(raw);
    };

    let mut view = String::with_capacity(raw.len() / 3);
    let _ = write!(view, "[edit] {path} · applied");
    // `MultiEdit` reports how many edits landed in the one atomic write; the
    // count is the only fact its envelope adds over `edit_file`'s.
    if let Some(edits) = obj.get("editsApplied").and_then(serde_json::Value::as_u64) {
        let _ = write!(view, " · {edits} edits");
    }
    if obj.get("replaceAll").and_then(serde_json::Value::as_bool) == Some(true) {
        view.push_str(" · replace_all");
    }
    if obj.get("userModified").and_then(serde_json::Value::as_bool) == Some(true) {
        view.push_str(" · user_modified");
    }
    view.push('\n');
    render_patch_hunks(&mut view, hunks, edit_added_lines(obj, hunks));
    append_tool_feedback(&mut view, obj);
    CompressionOutcome::pick_smaller(raw, view)
}

/// Count added lines in `edit_file` only when one ordinary replacement emits a
/// single contiguous `+` run matching `newString` line-for-line and shorter as
/// `+⟨N lines as sent⟩`.
fn edit_added_lines(
    obj: &serde_json::Map<String, serde_json::Value>,
    hunks: &[serde_json::Value],
) -> AddedLines {
    let Some(new_string) = obj.get("newString").and_then(serde_json::Value::as_str) else {
        return AddedLines::Shown;
    };
    if obj.get("userModified").and_then(serde_json::Value::as_bool) != Some(false)
        || obj.get("replaceAll").and_then(serde_json::Value::as_bool) != Some(false)
        || obj.contains_key("editsApplied")
        || !matches!(
            obj.get("reformatted"),
            None | Some(serde_json::Value::Null | serde_json::Value::Bool(false))
        )
        || !matches!(
            obj.get("formatRestoreFailed"),
            None | Some(serde_json::Value::Null | serde_json::Value::Bool(false))
        )
        || match obj.get("toolFeedback") {
            None | Some(serde_json::Value::Null) => false,
            Some(serde_json::Value::String(feedback)) => !feedback.trim().is_empty(),
            Some(_) => true,
        }
    {
        return AddedLines::Shown;
    }

    let [hunk] = hunks else {
        return AddedLines::Shown;
    };
    let Some(lines) = hunk
        .as_object()
        .and_then(|map| map.get("lines"))
        .and_then(serde_json::Value::as_array)
    else {
        return AddedLines::Shown;
    };

    let mut expected = new_string.lines();
    let mut stage = 0_u8;
    let mut added_count = 0_usize;
    let mut added_chars = 0_usize;
    let mut added_bytes = 0_usize;

    for item in lines {
        let Some(text) = item.as_str() else {
            return AddedLines::Shown;
        };
        if let Some(body) = text.strip_prefix('+') {
            if stage > 2 {
                return AddedLines::Shown;
            }
            stage = 2;
            if expected.next() != Some(body) {
                return AddedLines::Shown;
            }
            added_count += 1;
            added_chars += text.chars().count() + 1;
            added_bytes += text.len() + 1;
        } else if text.starts_with('-') {
            if stage >= 2 {
                return AddedLines::Shown;
            }
            stage = 1;
        } else if text.starts_with(' ') {
            if matches!(stage, 1 | 2) {
                stage = 3;
            }
        } else {
            return AddedLines::Shown;
        }
    }

    if expected.next().is_some() || added_count == 0 {
        return AddedLines::Shown;
    }

    let mut marker_chars = if added_count == 1 { 18 } else { 19 };
    let mut remaining = added_count;
    while remaining >= 10 {
        remaining /= 10;
        marker_chars += 1;
    }
    let marker_bytes = marker_chars + 4;
    if marker_chars < added_chars && marker_bytes <= added_bytes {
        AddedLines::Counted
    } else {
        AddedLines::Shown
    }
}

/// `write_file` echoes the full written `content` back at the model — the
/// exact bytes it just sent as the tool input. Keep the header and the diff,
/// drop the echo.
///
/// A new file's diff is the echo again: every line of it added. Over 14 days
/// to 2026-11-05 this machine's conversations carried 588 of those, 2.69M
/// characters the model had just written itself. A created file keeps only
/// its header; an overwrite keeps what its diff took away and where, which
/// the model may not hold, and counts what it added, which is the content
/// just sent — a 17-line file rewritten to 137 lines came back as the whole
/// diff, about 270 lines (t-115139 Z3).
fn compress_write_file(raw: &str) -> CompressionOutcome {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return CompressionOutcome::unchanged(raw);
    };
    let Some(obj) = value.as_object() else {
        return CompressionOutcome::unchanged(raw);
    };
    let Some(path) = obj.get("filePath").and_then(|v| v.as_str()) else {
        return CompressionOutcome::unchanged(raw);
    };
    let lines_written = obj
        .get("content")
        .and_then(|v| v.as_str())
        .map(|content| content.lines().count());

    let created = obj.get("type").and_then(|v| v.as_str()) == Some("create");

    let mut view = String::with_capacity(512);
    let _ = write!(view, "[write] {path} · {}", if created { "created" } else { "written" });
    if let Some(lines) = lines_written {
        let _ = write!(view, " · {lines} lines");
    }
    view.push('\n');
    if !created {
        if let Some(patch) = obj.get("structuredPatch").and_then(|v| v.as_array()) {
            // The patch describes the write before any formatter changes.
            let added = if obj.get("formatRestoreFailed").and_then(serde_json::Value::as_bool) == Some(true) {
                AddedLines::CountedBeforeFormatTimeout
            } else if obj.get("reformatted").and_then(serde_json::Value::as_bool) == Some(true) {
                AddedLines::CountedBeforeTheFormatter
            } else {
                AddedLines::Counted
            };
            render_patch_hunks(&mut view, patch, added);
        }
    }
    append_tool_feedback(&mut view, obj);
    CompressionOutcome::pick_smaller(raw, view)
}

/// How a diff's added lines reach the wire.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AddedLines {
    /// Each as it is: an edit's.
    Shown,
    /// Each run as one line that counts it: a write's, whose added lines are
    /// the content the model just sent.
    Counted,
    /// [`Self::Counted`], for a write the formatter then changed on disk:
    /// the line says the lines are the sent ones, before the formatter.
    CountedBeforeTheFormatter,
    /// The original write before a timeout whose restore failed.
    CountedBeforeFormatTimeout,
}

/// Render `structuredPatch` hunks (whose `lines` already carry the
/// ` `/`-`/`+` prefixes) as unified-diff text.
fn render_patch_hunks(out: &mut String, hunks: &[serde_json::Value], added: AddedLines) {
    for hunk in hunks {
        let Some(obj) = hunk.as_object() else {
            continue;
        };
        let old_start = obj
            .get("oldStart")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let old_lines = obj
            .get("oldLines")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let new_start = obj
            .get("newStart")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let new_lines = obj
            .get("newLines")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let _ = writeln!(
            out,
            "@@ -{old_start},{old_lines} +{new_start},{new_lines} @@"
        );
        if let Some(lines) = obj.get("lines").and_then(|v| v.as_array()) {
            let mut run = 0_usize;
            for text in lines.iter().filter_map(serde_json::Value::as_str) {
                if added != AddedLines::Shown && text.starts_with('+') {
                    run += 1;
                    continue;
                }
                push_added_run(out, &mut run, added);
                out.push_str(text);
                out.push('\n');
            }
            push_added_run(out, &mut run, added);
        }
    }
}

/// One line for a run of added lines that are the content just sent — and,
/// when the formatter changed the file after, that they are the lines before
/// it, so a later edit is not made against them unread (t-115139 Z3 review).
fn push_added_run(out: &mut String, run: &mut usize, added: AddedLines) {
    let lines = std::mem::take(run);
    if lines == 0 {
        return;
    }
    let noun = if lines == 1 { "line" } else { "lines" };
    let _ = match added {
        AddedLines::CountedBeforeTheFormatter => {
            writeln!(out, "+⟨{lines} {noun} as sent, before the formatter changed the file⟩")
        }
        AddedLines::CountedBeforeFormatTimeout => {
            writeln!(out, "+⟨{lines} {noun} written before the formatter timed out⟩")
        }
        AddedLines::Counted | AddedLines::Shown => writeln!(out, "+⟨{lines} {noun} as sent⟩"),
    };
}

/// Preserve the enrichment feedback (`toolFeedback`: auto-format + LSP
/// diagnostics) that `fold_enrichment_into_output` folds into the envelope.
fn append_tool_feedback(out: &mut String, obj: &serde_json::Map<String, serde_json::Value>) {
    if let Some(feedback) = obj.get("toolFeedback").and_then(|v| v.as_str()) {
        if !feedback.trim().is_empty() {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(feedback.trim_end());
            out.push('\n');
        }
    }
}

// ---------------------------------------------------------------------------
// read_file
// ---------------------------------------------------------------------------

fn compress_read_file(
    raw: &str,
    rewrite: WireRewrite,
    workspace_root: Option<&Path>,
) -> CompressionOutcome {
    let Ok(parsed) = serde_json::from_str::<ReadFileOutput>(raw) else {
        return CompressionOutcome::unchanged(raw);
    };
    let file = &parsed.file;
    let end_line = file
        .start_line
        .saturating_add(file.num_lines.saturating_sub(1));
    let mut view = String::with_capacity(file.content.len() + 128);
    let _ = writeln!(
        view,
        "[file] {} · lines {}-{} of {}",
        file.file_path, file.start_line, end_line, file.total_lines
    );
    // Surface the default-cap note (set only when an unbounded read hit the line
    // cap) so the model sees the actionable "read more" hint on the wire, not
    // just in the raw envelope the wire pass discards.
    if let Some(notice) = &file.notice {
        let _ = writeln!(view, "[note] {notice}");
    }
    // What to read next, on the result that raises the question (r42): the
    // files this one imports, its module, its tests — so the batch that
    // follows can be wide instead of one file at a time.
    if !file.neighbours.is_empty() {
        let root = root_for_paths(workspace_root);
        let _ = writeln!(
            view,
            "[neighbours] {}",
            render_neighbours(&file.neighbours, root.as_deref())
        );
    }
    // The file content itself is reproduced byte-identically: this rewrite is
    // lossless, it only removes the JSON envelope (escaping + indentation).
    view.push_str(&file.content);

    // When even the lossless view exceeds the truncation ceiling, head-only
    // truncation would silently discard the file's tail. For code files an
    // outline (all structure, bodies elided with exact re-read instructions)
    // covers 100% of the file instead of its head — reversible by
    // construction, since every elision marker names the offset/limit that
    // restores the original lines.
    //
    // Both elided views still run when the truncation middleware has already
    // capped `content` — and they have to. The outline is a much tighter bound
    // than the cap (median 15,456 chars against 30,000 on this corpus), and the
    // history view is re-derived into the prefix of every later request, so
    // dropping it to "the body is already ≤ 30,000" would cost ~49,500 chars per
    // rolling request against the ~127 the cap saves at append time
    // (`docs/analysis/tool-caps-r27.md` §3). What changes on a capped body is
    // only what the markers may CLAIM: see [`elision_pointer`].
    if rewrite == WireRewrite::Full && view.chars().count() > OUTLINE_THRESHOLD_CHARS {
        if is_code_path(&file.file_path) {
            if let Some(outline) = outline_view(file) {
                return CompressionOutcome::pick_smaller(raw, outline);
            }
        } else if let Some(bounded) = bounded_text_view(file) {
            // Non-code files have no reliable outline structure, but the lossless
            // unwrap is unbounded — a large .log/.json would flood the wire. Keep
            // a bounded head+tail and name the exact re-read window so nothing is
            // lost (full bytes also stay recoverable via the artifact store).
            return CompressionOutcome::pick_smaller(raw, bounded);
        }
    }
    CompressionOutcome::pick_smaller(raw, view)
}

/// Bounded head+tail view for an oversized NON-code file. The outline view
/// relies on indentation structure that only holds for code; for prose/data we
/// keep the first [`BOUNDED_HEAD_LINES`] and last [`BOUNDED_TAIL_LINES`] lines
/// and elide the middle with a marker carrying the exact `read_file` window that
/// restores it. Returns `None` when the file is too short to bound usefully (it
/// then falls through to the lossless unwrap).
fn bounded_text_view(file: &crate::file_ops::TextFilePayload) -> Option<String> {
    const BOUNDED_HEAD_LINES: usize = 120;
    const BOUNDED_TAIL_LINES: usize = 40;
    let lines: Vec<&str> = file.content.lines().collect();
    if lines.len() <= BOUNDED_HEAD_LINES + BOUNDED_TAIL_LINES + 1 {
        return None;
    }
    let elided = lines.len() - BOUNDED_HEAD_LINES - BOUNDED_TAIL_LINES;
    let first_elided = file.start_line.saturating_add(BOUNDED_HEAD_LINES);
    let end_line = file
        .start_line
        .saturating_add(file.num_lines.saturating_sub(1));
    let mut view = String::with_capacity(OUTLINE_THRESHOLD_CHARS);
    let _ = writeln!(
        view,
        "[file] {} · lines {}-{} of {} · middle elided",
        file.file_path, file.start_line, end_line, file.total_lines
    );
    for line in &lines[..BOUNDED_HEAD_LINES] {
        view.push_str(line);
        view.push('\n');
    }
    let _ = writeln!(
        view,
        "… [{elided} lines elided — {}]",
        elision_pointer(file, first_elided, elided)
    );
    for line in &lines[lines.len() - BOUNDED_TAIL_LINES..] {
        view.push_str(line);
        view.push('\n');
    }
    Some(view)
}

/// What an elision marker may point the model at.
///
/// Both elided views name the exact `read_file offset=…/limit=…` that restores
/// what they cut, deriving the line numbers as `start_line + index-within-
/// content`. That mapping holds only while `content` is the verbatim window.
/// Once the truncation middleware has replaced the body's middle with a digest
/// marker (r27), every line after it sits at a different offset — and a marker
/// naming the WRONG window is worse than one naming none, because the model
/// re-reads and silently gets other lines. So a capped body gets the pointer
/// that is still true: the artifact holds the whole thing.
fn elision_pointer(
    file: &crate::file_ops::TextFilePayload,
    first_elided: usize,
    elided: usize,
) -> String {
    if file.content_truncated {
        return "body already shortened; call retrieve_tool_output for the full file".to_string();
    }
    format!(
        "re-read: {READ} {} offset={first_elided} limit={elided}, or call retrieve_tool_output",
        file.file_path
    )
}

/// File types where indentation reliably maps to structure (formatter-enforced
/// or syntactic), making the outline view meaningful.
use crate::file_neighbours::is_code_path;

/// Width of the leading whitespace in display columns (tab = 4).
fn indent_width(line: &str) -> usize {
    let mut width = 0;
    for c in line.chars() {
        match c {
            ' ' => width += 1,
            '\t' => width += 4,
            _ => break,
        }
    }
    width
}

/// Build the outline view: keep lines indented ≤ [`OUTLINE_KEEP_INDENT`]
/// (top-level items + impl/trait member signatures), elide deeper runs with a
/// marker carrying the exact `read_file` window that restores them. Returns
/// `None` when nothing would be elided.
fn outline_view(file: &crate::file_ops::TextFilePayload) -> Option<String> {
    let lines: Vec<&str> = file.content.lines().collect();
    if lines.is_empty() {
        return None;
    }

    // Classify: structure lines are kept; blank lines are neutral and join
    // whichever side absorbs them (a blank inside a body stays elided, a blank
    // between two kept items stays visible via the short-run promotion below).
    let mut keep: Vec<bool> = lines
        .iter()
        .map(|line| !line.trim().is_empty() && indent_width(line) <= OUTLINE_KEEP_INDENT)
        .collect();

    // Promote short elide runs: a marker line costs more than it saves.
    let mut index = 0;
    while index < lines.len() {
        if keep[index] {
            index += 1;
            continue;
        }
        let run_start = index;
        while index < lines.len() && !keep[index] {
            index += 1;
        }
        if index - run_start < OUTLINE_MIN_ELIDE_RUN {
            keep[run_start..index].fill(true);
        }
    }
    if keep.iter().all(|kept| *kept) {
        return None;
    }

    // `start_line` is 1-based, and so is the line `read_file`'s `offset` names.
    let first_line = file.start_line;
    let mut out = String::with_capacity(file.content.len() / 3);
    if file.content_truncated {
        let _ = writeln!(
            out,
            "[file:outline] {} · {} lines · body already shortened, then deep bodies elided — \
             call retrieve_tool_output for the full file, or re-read a narrower window with \
             {READ} offset/limit",
            file.file_path, file.total_lines
        );
    } else {
        let _ = writeln!(
            out,
            "[file:outline] {} · {} lines · deep bodies elided — each ⟨…⟩ marker names the \
             {READ} offset/limit that returns the elided lines verbatim",
            file.file_path, file.total_lines
        );
    }
    let mut idx = 0;
    while idx < lines.len() {
        if keep[idx] {
            out.push_str(lines[idx]);
            out.push('\n');
            idx += 1;
            continue;
        }
        let run_start = idx;
        while idx < lines.len() && !keep[idx] {
            idx += 1;
        }
        let from = first_line + run_start; // 1-based first elided line
        let to = first_line + idx - 1; // 1-based last elided line
        let count = idx - run_start;
        if file.content_truncated {
            // Line arithmetic is off once the body itself was cut, so the
            // marker states the size and points at the artifact instead of
            // naming a window that does not exist (see `elision_pointer`).
            let _ = writeln!(out, "    ⟨{count} lines elided · retrieve_tool_output⟩");
        } else {
            let _ = writeln!(
                out,
                "    ⟨lines {from}-{to} elided · {READ} offset={from} limit={count}⟩"
            );
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// bash
// ---------------------------------------------------------------------------

fn compress_bash(raw: &str, rewrite: WireRewrite) -> CompressionOutcome {
    let Ok(parsed) = serde_json::from_str::<BashCommandOutput>(raw) else {
        return CompressionOutcome::unchanged(raw);
    };
    // Structured/multimodal payloads carry data the plain-text view cannot
    // represent — leave those envelopes intact.
    if parsed.structured_content.is_some() || parsed.is_image == Some(true) {
        return CompressionOutcome::unchanged(raw);
    }
    if let Some(view) = dedicated_read_view(&parsed, rewrite) {
        return CompressionOutcome::pick_smaller(raw, view);
    }

    let mut header_notes: Vec<String> = Vec::new();
    if parsed.interrupted {
        header_notes.push("interrupted".to_string());
    }
    if let Some(id) = &parsed.background_task_id {
        header_notes.push(format!("background_task_id={id}"));
    }
    if parsed.backgrounded_by_user == Some(true) {
        header_notes.push("backgrounded_by_user".to_string());
    }
    if parsed.assistant_auto_backgrounded == Some(true) {
        header_notes.push("auto_backgrounded".to_string());
    }
    if let Some(interp) = &parsed.return_code_interpretation {
        header_notes.push(format!("exit: {interp}"));
    }
    if parsed.no_output_expected == Some(true) {
        header_notes.push("no_output_expected".to_string());
    }
    if let Some(path) = &parsed.persisted_output_path {
        let size = parsed
            .persisted_output_size
            .map(|s| format!(" ({s} bytes)"))
            .unwrap_or_default();
        header_notes.push(format!("full output: {path}{size}"));
    }
    if let Some(path) = &parsed.raw_output_path {
        header_notes.push(crate::bash::cut_output_note(path));
    }
    if let Some(warning) = &parsed.safety_warning {
        header_notes.push(format!("safety: {warning}"));
    }
    if let Some(status) = &parsed.sandbox_status {
        // An inactive, unrequested, undegraded status is the session-invariant
        // common case (macOS: sandbox unsupported) — ~430 chars of identical
        // JSON on every bash result. Render the note only when it carries
        // signal: sandboxing is on, was asked for, or degraded with a reason.
        let carries_signal = status.enabled
            || status.active
            || status.requested.enabled
            || status.fallback_reason.is_some();
        if carries_signal {
            if let Ok(rendered) = serde_json::to_string(status) {
                header_notes.push(format!("sandbox: {rendered}"));
            }
        }
    }

    let stdout = compact_log_text(&parsed.stdout);
    let stderr = compact_log_text(&parsed.stderr);

    let mut view = String::with_capacity(stdout.len() + stderr.len() + 96);
    if header_notes.is_empty() {
        view.push_str("[bash]");
    } else {
        let _ = write!(view, "[bash] {}", header_notes.join(" · "));
    }
    view.push('\n');
    if !stdout.is_empty() {
        view.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !view.ends_with('\n') {
            view.push('\n');
        }
        view.push_str("── stderr ──\n");
        view.push_str(&stderr);
    }
    if stdout.is_empty() && stderr.is_empty() {
        view.push_str("(no output)");
    }
    CompressionOutcome::pick_smaller(raw, view)
}

/// A shell read the runtime answered with a dedicated read (`sed -n 1,80p
/// x.rs` run as `Read`), shown as that read: the note naming the door, then
/// the dedicated tool's own view of its result — the text a direct call gets
/// (t-115139 Z2). Left to the shell's view it came as the read tool's JSON
/// inside the shell's, every newline two characters on one long line.
fn dedicated_read_view(parsed: &BashCommandOutput, rewrite: WireRewrite) -> Option<String> {
    let (command, tool, body) = crate::bash::split_dedicated_read(&parsed.stdout)?;
    let read = compress_tool_output_with(body, tool.handler(), None, rewrite);
    Some(format!(
        "[bash]\n{}\n{}",
        crate::bash::dedicated_read_note(command, tool.handler()),
        read.content
    ))
}

pub(crate) fn compact_bash_stream(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let stripped = strip_ansi(text);
    compact_cargo_test_log(&stripped).unwrap_or_else(|| collapse_repeats(&stripped))
}

/// Strip ANSI escapes and collapse long runs of identical lines. The collapse
/// leaves an explicit `⟨repeated ×N⟩` marker, so the information (how many
/// times the line occurred) is preserved.
fn compact_log_text(text: &str) -> String {
    compact_bash_stream(text)
}

fn compact_cargo_test_log(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() || !looks_like_cargo_test_log(&lines) {
        return None;
    }

    let mut summaries = Vec::new();
    let mut failed_status_lines = Vec::new();
    let mut passed = 0usize;
    for line in &lines {
        if is_cargo_test_summary(line) {
            summaries.push(line.trim().to_string());
        }
        if let Some(status) = cargo_test_status(line) {
            match status {
                "ok" => passed += 1,
                "FAILED" => failed_status_lines.push(line.trim().to_string()),
                _ => {}
            }
        }
    }

    let mut view = String::with_capacity(text.len() / 3);
    view.push_str("[cargo test]\n");
    for summary in &summaries {
        view.push_str(summary);
        view.push('\n');
    }

    for failed in &failed_status_lines {
        view.push_str(failed);
        view.push('\n');
    }

    if let Some(failures) = cargo_failures_section(&lines) {
        if !view.ends_with('\n') {
            view.push('\n');
        }
        view.push_str(&failures);
        if !view.ends_with('\n') {
            view.push('\n');
        }
    }

    if passed > 0 {
        let _ = writeln!(view, "{passed} passed tests collapsed");
    }

    if view.trim() == "[cargo test]" {
        return None;
    }
    Some(view)
}

fn looks_like_cargo_test_log(lines: &[&str]) -> bool {
    let has_summary = lines.iter().any(|line| is_cargo_test_summary(line));
    let has_running = lines.iter().any(|line| is_cargo_running_line(line));
    let has_status = lines.iter().any(|line| cargo_test_status(line).is_some());
    has_summary && (has_running || has_status)
}

fn is_cargo_running_line(line: &str) -> bool {
    let trimmed = line.trim();
    let Some(rest) = trimmed.strip_prefix("running ") else {
        return false;
    };
    let Some((digits, suffix)) = rest.split_once(' ') else {
        return false;
    };
    !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && matches!(suffix, "test" | "tests")
}

fn is_cargo_test_summary(line: &str) -> bool {
    line.trim_start().starts_with("test result:")
}

fn cargo_test_status(line: &str) -> Option<&'static str> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with("test ") {
        return None;
    }
    let (_, status) = trimmed.rsplit_once(" ... ")?;
    match status.trim() {
        "ok" => Some("ok"),
        "FAILED" => Some("FAILED"),
        "ignored" => Some("ignored"),
        _ => None,
    }
}

fn cargo_failures_section(lines: &[&str]) -> Option<String> {
    let start = lines.iter().position(|line| line.trim() == "failures:")?;
    let mut out = String::new();
    for line in &lines[start..] {
        if is_cargo_test_summary(line) {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    (!out.trim().is_empty()).then_some(out)
}

/// Collapse runs of > [`REPEAT_COLLAPSE_THRESHOLD`] identical lines into the
/// line itself plus an explicit repetition marker.
fn collapse_repeats(text: &str) -> String {
    let ends_with_newline = text.ends_with('\n');
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let mut run = 1;
        while index + run < lines.len() && lines[index + run] == line {
            run += 1;
        }
        if run > REPEAT_COLLAPSE_THRESHOLD && !line.trim().is_empty() {
            out.push_str(line);
            out.push('\n');
            let _ = writeln!(out, "⟨repeated ×{run}⟩");
        } else {
            for _ in 0..run {
                out.push_str(line);
                out.push('\n');
            }
        }
        index += run;
    }
    if !ends_with_newline && out.ends_with('\n') {
        out.pop();
    }
    out
}

// ---------------------------------------------------------------------------
// grep_search / glob_search
// ---------------------------------------------------------------------------

fn compress_grep(raw: &str, workspace_root: Option<&Path>) -> CompressionOutcome {
    let Ok(parsed) = serde_json::from_str::<GrepSearchOutput>(raw) else {
        return CompressionOutcome::unchanged(raw);
    };
    let root = root_for_paths(workspace_root);
    let mode = parsed.mode.as_deref().unwrap_or("files_with_matches");

    let mut view = String::with_capacity(raw.len() / 2);
    let mut header = format!("[grep:{mode}] {} files", parsed.num_files);
    if let Some(matches) = parsed.num_matches {
        let _ = write!(header, " · {matches} matches");
    }
    if let Some(lines) = parsed.num_lines {
        let _ = write!(header, " · {lines} lines");
    }
    if let Some(limit) = parsed.applied_limit {
        let _ = write!(header, " · limit {limit}");
    }
    if let Some(offset) = parsed.applied_offset {
        let _ = write!(header, " · offset {offset}");
    }
    if let Some(root) = &root {
        let _ = write!(header, " · paths relative to {}", root.display());
    }
    view.push_str(&header);
    view.push('\n');

    if let ("content", Some(content)) = (mode, &parsed.content) {
        // Group `path:line:text` rows under one path header per file. The
        // filenames list gives us the exact path prefixes, so splitting is
        // exact (no colon heuristics), and every row is preserved.
        let grouped = group_grep_content(content, &parsed.filenames, root.as_deref());
        view.push_str(&grouped);
    } else {
        for path in &parsed.filenames {
            view.push_str(&relativize(path, root.as_deref()));
            view.push('\n');
        }
        if let Some(count) = parsed.num_matches {
            let _ = writeln!(view, "total matches: {count}");
        }
    }
    CompressionOutcome::pick_smaller(raw, view)
}

/// Re-group grep content-mode rows (`<abs path>:<line>:<text>` or
/// `<abs path>:<text>`) per file. Rows that do not match any known filename
/// prefix are kept verbatim, so unknown shapes degrade gracefully.
fn group_grep_content(content: &str, filenames: &[String], root: Option<&Path>) -> String {
    // Longest-first so nested paths (a.rs vs a.rs.bak) match correctly.
    let mut by_len: Vec<&String> = filenames.iter().collect();
    by_len.sort_by_key(|path| std::cmp::Reverse(path.len()));

    let mut out = String::with_capacity(content.len());
    let mut current_file: Option<&str> = None;
    for row in content.lines() {
        let mut matched: Option<(&str, &str)> = None;
        for path in &by_len {
            if let Some(rest) = row.strip_prefix(path.as_str()) {
                if let Some(rest) = rest.strip_prefix(':') {
                    matched = Some((path.as_str(), rest));
                    break;
                }
            }
        }
        if let Some((path, rest)) = matched {
            if current_file != Some(path) {
                let _ = writeln!(out, "▸ {}", relativize(path, root));
                current_file = Some(path);
            }
            out.push_str(rest);
            out.push('\n');
        } else {
            out.push_str(row);
            out.push('\n');
            current_file = None;
        }
    }
    out
}

fn compress_glob(raw: &str, workspace_root: Option<&Path>) -> CompressionOutcome {
    let Ok(parsed) = serde_json::from_str::<GlobSearchOutput>(raw) else {
        return CompressionOutcome::unchanged(raw);
    };
    let root = root_for_paths(workspace_root);
    let mut view = String::with_capacity(raw.len() / 2);
    let mut header = format!("[glob] {} files", parsed.num_files);
    if parsed.truncated {
        header.push_str(" (truncated at 100)");
    }
    if let Some(root) = &root {
        let _ = write!(header, " · paths relative to {}", root.display());
    }
    view.push_str(&header);
    view.push('\n');
    for path in &parsed.filenames {
        view.push_str(&relativize(path, root.as_deref()));
        view.push('\n');
    }
    CompressionOutcome::pick_smaller(raw, view)
}

/// `imports: a, b · module: c · tests: d`, each path relative to `root` the
/// way grep and glob paths are ([`relativize`]), grouped in that order.
fn render_neighbours(
    neighbours: &[crate::file_neighbours::Neighbour],
    root: Option<&Path>,
) -> String {
    use crate::file_neighbours::Relation;
    let mut parts = Vec::new();
    for relation in [Relation::Imports, Relation::Module, Relation::Tests] {
        let paths: Vec<String> = neighbours
            .iter()
            .filter(|neighbour| neighbour.relation == relation)
            .map(|neighbour| relativize(&neighbour.path, root))
            .collect();
        if !paths.is_empty() {
            parts.push(format!("{}: {}", relation.label(), paths.join(", ")));
        }
    }
    parts.join(" · ")
}

fn root_for_paths(workspace_root: Option<&Path>) -> Option<std::path::PathBuf> {
    workspace_root
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
}

fn relativize(path: &str, root: Option<&Path>) -> String {
    if let Some(root) = root {
        if let Ok(stripped) = Path::new(path).strip_prefix(root) {
            let rendered = stripped.to_string_lossy();
            if !rendered.is_empty() {
                return rendered.into_owned();
            }
        }
    }
    path.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_ops::TextFilePayload;

    /// `Lossless` forbids the views that elide content; `Full` permits them.
    ///
    /// This is what protects the result the model just asked for. An oversized
    /// read is summarized for history — a code file to an outline, anything else
    /// to a head and a tail — and answering "show me this file" with a
    /// description of it leaves the model unable to see what it requested.
    #[test]
    fn lossless_rewrite_keeps_an_oversized_read_whole() {
        let body = (0..4_000)
            .map(|line| format!("<p>line {line} of the page</p>"))
            .collect::<Vec<_>>()
            .join("\n");
        let envelope = read_file_envelope("/ws/page.html", &body);

        let fresh = wire_tool_output(&envelope, "read_file", false, WireRewrite::Lossless);
        assert!(fresh.contains("line 2000 of the page"), "middle survives");
        assert!(fresh.contains("line 3999 of the page"), "tail survives");
        assert!(!fresh.contains("lines elided"), "no elision marker");

        let historical = wire_tool_output(&envelope, "read_file", false, WireRewrite::Full);
        assert!(historical.contains("lines elided"), "history may elide");
        assert!(!historical.contains("line 2000 of the page"));
        // Both still drop the JSON envelope: that rewrite is lossless, so it
        // applies either way.
        assert!(!fresh.contains("\"filePath\""));
        assert!(!historical.contains("\"filePath\""));
    }

    /// A whole-file code read carries its neighbours on the wire view, one
    /// `[neighbours]` line under the header with paths relative to the
    /// workspace; an envelope without any is rendered exactly as before.
    #[test]
    fn a_read_with_neighbours_lists_them_under_the_header() {
        let content = "use crate::x::X;\nfn main() {}\n";
        let mut parsed: ReadFileOutput =
            serde_json::from_str(&read_file_envelope("/ws/src/main.rs", content)).unwrap();
        parsed.file.neighbours = vec![
            crate::file_neighbours::Neighbour {
                relation: crate::file_neighbours::Relation::Imports,
                path: "/ws/src/x.rs".to_string(),
            },
            crate::file_neighbours::Neighbour {
                relation: crate::file_neighbours::Relation::Tests,
                path: "/ws/src/main/tests.rs".to_string(),
            },
        ];
        let raw = serde_json::to_string_pretty(&parsed).unwrap();
        let view = compress_tool_output(&raw, "read_file", Some(std::path::Path::new("/ws"))).content;
        let mut lines = view.lines();
        assert_eq!(lines.next().unwrap(), "[file] /ws/src/main.rs · lines 1-2 of 2");
        assert_eq!(
            lines.next().unwrap(),
            "[neighbours] imports: src/x.rs · tests: src/main/tests.rs"
        );
        assert_eq!(lines.next().unwrap(), "use crate::x::X;");
        let plain = compress_tool_output(&read_file_envelope("/ws/src/main.rs", content), "read_file", None).content;
        assert!(!plain.contains("[neighbours]"));
    }

    fn read_file_envelope(path: &str, content: &str) -> String {
        let total = content.lines().count();
        serde_json::to_string_pretty(&ReadFileOutput {
            kind: "text".to_string(),
            file: TextFilePayload {
                file_path: path.to_string(),
                content: content.to_string(),
                num_lines: total,
                start_line: 1,
                total_lines: total,
                notice: None,
                content_truncated: false,
                original_content_chars: None,
                neighbours: Vec::new(),
            },
        })
        .expect("serialize test envelope")
    }

    // --- wire memo ---

    #[test]
    fn wire_memo_hit_matches_uncached_view() {
        // A repeated call (the cache-hit path) must return exactly what the
        // uncached transform produces — determinism is the load-bearing
        // invariant that keeps the memo prompt-cache-safe and token-neutral.
        let content = "fn main() {\n    let x = 1;\n}\n".repeat(30);
        let raw = read_file_envelope("/ws/src/lib.rs", &content);
        let first = wire_tool_output(&raw, "read_file", false, WireRewrite::Full); // miss → computes + caches
        let second = wire_tool_output(&raw, "read_file", false, WireRewrite::Full); // hit
        assert_eq!(first, second, "cache hit must equal the first computation");
        assert_eq!(
            first,
            compress_wire_view(&raw, "read_file", WireRewrite::Full),
            "cached view must equal the uncached transform"
        );
    }

    /// One half of the key as it was made before both halves were fed in one
    /// walk: a whole FNV-1a pass of its own.
    fn one_half_in_its_own_walk(seed: u64, tool_name: &str, output: &str) -> u64 {
        let mut hash = seed;
        for byte in tool_name.as_bytes().iter().chain(b"\0".iter()).chain(output.as_bytes().iter()) {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    #[test]
    fn the_key_fed_in_one_walk_is_the_key_two_walks_made() {
        let long = "x".repeat(4096);
        for (tool_name, output) in [
            ("read_file", "fn main() {}\n"),
            ("", ""),
            ("Bash", "한글 출력\n\0 and a NUL"),
            ("mcp__files__read", long.as_str()),
        ] {
            assert_eq!(
                wire_memo_key(tool_name, output, WireRewrite::Lossless),
                (
                    one_half_in_its_own_walk(0xcbf2_9ce4_8422_2325, tool_name, output),
                    one_half_in_its_own_walk(0x0102_0304_0506_0708, tool_name, output)
                ),
                "{tool_name:?}, lossless"
            );
            assert_eq!(
                wire_memo_key(tool_name, output, WireRewrite::Full),
                (
                    one_half_in_its_own_walk(0x9e37_79b9_7f4a_7c15, tool_name, output),
                    one_half_in_its_own_walk(0x8ebc_6af0_9c88_c6e3, tool_name, output)
                ),
                "{tool_name:?}, full"
            );
        }
    }

    /// A request walks its whole history in order, so a memo that keeps fewer
    /// views than the conversation has results gives the next request
    /// nothing: what it asks for first is what was let go last. At 256 views
    /// a conversation of a thousand results missed every time.
    #[test]
    fn the_memo_keeps_every_view_of_a_long_conversation() {
        let mut memo = WireMemo::default();
        let view = "a view of a tool result, a few hundred bytes long. ".repeat(8);
        for request in 0..2 {
            for result in 0..1_000_u64 {
                if request == 1 {
                    assert!(
                        memo.get((result, !result)).is_some(),
                        "the view of result {result} was let go before the next request asked for it"
                    );
                }
                memo.put((result, !result), &view, WIRE_MEMO_MAX_BYTES, WIRE_MEMO_MAX_VIEWS);
            }
        }
        assert_eq!((memo.map.len(), memo.bytes), (1_000, 1_000 * view.len()));
    }

    #[test]
    fn the_memo_stays_inside_its_budget_and_lets_the_oldest_views_go() {
        // Thirty-five bytes hold three ten-byte views.
        let mut memo = WireMemo::default();
        for result in 0..10_u64 {
            memo.put((result, 0), "0123456789", 35, 100);
        }
        assert_eq!((memo.map.len(), memo.bytes), (3, 30));
        assert!(memo.get((6, 0)).is_none() && memo.get((7, 0)).is_some(), "the oldest views go first");
        // A view larger than the whole budget is not kept, and pushes nothing out.
        memo.put((99, 0), &"y".repeat(36), 35, 100);
        assert_eq!((memo.map.len(), memo.bytes), (3, 30));
        assert!(memo.get((99, 0)).is_none());
        // A count of two lets the oldest go, whatever the bytes.
        let mut few = WireMemo::default();
        for result in 0..5_u64 {
            few.put((result, 0), "x", 1_000, 2);
        }
        assert_eq!((few.map.len(), few.bytes), (2, 2));
        assert!(few.get((3, 0)).is_some() && few.get((4, 0)).is_some());
    }

    #[test]
    fn wire_memo_distinct_inputs_do_not_collide() {
        let a = wire_tool_output(&read_file_envelope("/ws/a.rs", "fn a() {}\n"), "read_file", false, WireRewrite::Full);
        let b = wire_tool_output(&read_file_envelope("/ws/b.rs", "fn b() {}\n"), "read_file", false, WireRewrite::Full);
        assert_ne!(a, b, "different file contents must not share a cached view");
    }

    // --- read_file ---

    #[test]
    fn read_file_unwrap_is_lossless_and_smaller() {
        let content = "fn main() {\n    println!(\"hi \\\"there\\\"\");\n}\n".repeat(40);
        let raw = read_file_envelope("/ws/src/main.rs", &content);
        let out = compress_tool_output(&raw, "read_file", None);
        assert!(out.was_compressed, "expected a rewrite");
        assert!(out.compressed_chars < out.original_chars);
        // Lossless: the exact file bytes appear after the single header line.
        let (header, body) = out.content.split_once('\n').expect("header line");
        assert!(header.starts_with("[file] /ws/src/main.rs"));
        assert_eq!(body, content, "file content must be byte-identical");
    }

    #[test]
    fn read_file_header_reports_line_window() {
        let raw = serde_json::to_string_pretty(&ReadFileOutput {
            kind: "text".to_string(),
            file: TextFilePayload {
                file_path: "/ws/a.rs".to_string(),
                content: "line\n".repeat(300),
                num_lines: 300,
                start_line: 101,
                total_lines: 900,
                notice: None,
                content_truncated: false,
                original_content_chars: None,
                neighbours: Vec::new(),
            },
        })
        .unwrap();
        let out = compress_tool_output(&raw, "read_file", None);
        assert!(out.was_compressed);
        assert!(out
            .content
            .starts_with("[file] /ws/a.rs · lines 101-400 of 900"));
    }

    #[test]
    fn read_file_garbage_fails_open() {
        let out = compress_tool_output("not json at all", "read_file", None);
        assert!(!out.was_compressed);
        assert_eq!(out.content, "not json at all");
    }

    #[test]
    fn oversized_non_code_read_is_bounded_with_reread_window() {
        // A large .log has no code outline, but the lossless unwrap would flood
        // the wire — it must be bounded head+tail with an exact re-read window.
        let raw = serde_json::to_string_pretty(&ReadFileOutput {
            kind: "text".to_string(),
            file: TextFilePayload {
                file_path: "/ws/server.log".to_string(),
                content: {
                    use std::fmt::Write as _;
                    let mut s = String::new();
                    for n in 1..=2000 {
                        let _ = writeln!(s, "entry-{n} event occurred with some padding detail");
                    }
                    s
                },
                num_lines: 2000,
                start_line: 1,
                total_lines: 2000,
                notice: None,
                content_truncated: false,
                original_content_chars: None,
                neighbours: Vec::new(),
            },
        })
        .unwrap();
        let out = compress_tool_output(&raw, "read_file", None);
        assert!(out.was_compressed, "oversized non-code read must be bounded");
        assert!(out.compressed_chars < out.original_chars);
        assert!(out.content.contains(&format!("lines elided — re-read: {}", super::READ)));
        assert!(out.content.contains("entry-1 "), "head retained");
        assert!(out.content.contains("entry-2000 "), "tail retained");
        assert!(
            !out.content.contains("entry-1000 "),
            "middle must be elided, not sent whole"
        );
    }

    #[test]
    fn pascalcase_tool_names_still_compress() {
        // Claude sends Claude-Code PascalCase names on the wire. `Read` must reach
        // the same compressor as `read_file` — otherwise wire compression
        // silently no-ops for the entire common Claude case (the headline
        // compression advantage was being forfeited). Case-insensitive too.
        let content = "fn main() {}\n".repeat(60);
        let raw = read_file_envelope("/ws/src/main.rs", &content);
        let snake = compress_tool_output(&raw, "read_file", None);
        for alias in ["Read", "READ", "read"] {
            let out = compress_tool_output(&raw, alias, None);
            assert!(out.was_compressed, "{alias} must compress like read_file");
            assert_eq!(
                out.content, snake.content,
                "{alias} must produce identical compression to read_file"
            );
        }
    }

    #[test]
    fn enriched_output_with_trailing_notes_fails_open() {
        // write/edit enrichment appends notes after the JSON envelope; that no
        // longer parses as the envelope alone, so it must pass through.
        let mut raw = read_file_envelope("/ws/a.rs", "x\n");
        raw.push_str("\n[auto-format] reformatted");
        let out = compress_tool_output(&raw, "read_file", None);
        assert!(!out.was_compressed);
    }

    /// What the conversation writes after a result leaves the result's view as
    /// short as it was. With one line after it, a created file went back to the
    /// model whole: 9,146 tokens where 64 say the same (2026-12-23).
    #[test]
    fn a_line_after_a_result_leaves_its_view_as_it_was() {
        let line = "\n\n[zo:command-guard] this command deletes 3 files";
        let new_file = "fn added() {}\n".repeat(40);
        let patch = serde_json::json!([{
            "oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 1, "lines": ["-let a = 1;", "+let a = 2;"],
        }]);
        for (tool, envelope) in [
            ("read_file", read_file_envelope("/ws/a.rs", &new_file)),
            ("bash", bash_envelope(&new_file, "")),
            (
                "write_file",
                pretty(&serde_json::json!({
                    "type": "create", "filePath": "/ws/a.rs", "content": new_file, "structuredPatch": patch,
                })),
            ),
            (
                "edit_file",
                pretty(&serde_json::json!({
                    "filePath": "/ws/a.rs", "oldString": new_file, "newString": new_file, "structuredPatch": patch,
                })),
            ),
            (
                "grep_search",
                pretty(&serde_json::json!({
                    "mode": "files_with_matches", "numFiles": 40,
                    "filenames": (0..40).map(|n| format!("/ws/{n}.rs")).collect::<Vec<_>>(),
                })),
            ),
            (
                "edit_file",
                pretty(&serde_json::json!({
                    "filePath": "/ws/a.rs", "oldString": new_file, "newString": new_file, "structuredPatch": patch,
                    "recoveryNotice": "[full output preserved]",
                })),
            ),
            ("TodoWrite", pretty(&serde_json::json!({"oldTodos": [], "newTodos": [{"content": "ship  it"}]}))),
        ] {
            let view = wire_tool_output(&envelope, tool, false, WireRewrite::Full);
            assert!(view.len() < envelope.len(), "{tool}: {view}");
            let with_line = wire_tool_output(&format!("{envelope}{line}"), tool, false, WireRewrite::Full);
            assert_eq!(with_line, format!("{view}{line}"), "{tool}");
        }
        // Another tool's text is content: every byte of it stays.
        let foreign = format!("{}{line}", pretty(&serde_json::json!({"rows": [1, 2]})));
        assert_eq!(wire_tool_output(&foreign, "mcp__db__query", false, WireRewrite::Full), foreign);
    }

    #[test]
    fn wire_tool_output_compresses_body_with_recovery_notice() {
        let content = "fn main() { println!(\"hi\"); }\n".repeat(80);
        let mut raw = read_file_envelope("/ws/a.rs", &content);
        raw.push_str(
            "\n[full output preserved — call retrieve_tool_output {\"sha256\": \"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee\"}; window large outputs with offset/limit (0-based lines)]",
        );

        let wired = wire_tool_output(&raw, "read_file", false, WireRewrite::Full);

        assert!(
            wired.starts_with("[file] /ws/a.rs"),
            "known recovery notices must not prevent model-facing compression: {wired}"
        );
        assert!(wired.contains("retrieve_tool_output"));
    }

    #[test]
    fn wire_tool_output_extracts_structured_recovery_notice_before_compressing() {
        let content = "fn main() { println!(\"hi\"); }\n".repeat(80);
        let mut value: serde_json::Value =
            serde_json::from_str(&read_file_envelope("/ws/a.rs", &content)).expect("json");
        value["recoveryNotice"] = serde_json::Value::String(
            "[full output preserved — call retrieve_tool_output {\"sha256\": \"ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff\"}; window large outputs with offset/limit (0-based lines)]".to_string(),
        );
        let raw = serde_json::to_string_pretty(&value).expect("json");

        let wired = wire_tool_output(&raw, "read_file", false, WireRewrite::Full);

        assert!(
            wired.starts_with("[file] /ws/a.rs"),
            "structured notice must not block read_file compression: {wired}"
        );
        assert!(wired.contains("retrieve_tool_output"));
        assert!(!wired.contains("recoveryNotice"));
    }

    // --- bash ---

    fn bash_envelope(stdout: &str, stderr: &str) -> String {
        serde_json::to_string_pretty(&serde_json::json!({
            "stdout": stdout,
            "stderr": stderr,
            "rawOutputPath": null,
            "interrupted": false,
            "isImage": null,
            "backgroundTaskId": null,
            "backgroundedByUser": null,
            "assistantAutoBackgrounded": null,
            "dangerouslyDisableSandbox": null,
            "returnCodeInterpretation": null,
            "noOutputExpected": null,
            "structuredContent": null,
            "persistedOutputPath": null,
            "persistedOutputSize": null,
            "sandboxStatus": null,
        }))
        .unwrap()
    }

    #[test]
    fn bash_unwrap_preserves_stdout_and_stderr() {
        let stdout = "Compiling zo v0.1.0\nFinished dev in 2.31s\n".repeat(30);
        let stderr = "warning: unused variable `x`\n";
        let raw = bash_envelope(&stdout, stderr);
        let out = compress_tool_output(&raw, "bash", None);
        assert!(out.was_compressed);
        assert!(out.content.starts_with("[bash]\n"));
        assert!(out.content.contains("Compiling zo v0.1.0"));
        assert!(out
            .content
            .contains("── stderr ──\nwarning: unused variable `x`"));
        assert!(out.compressed_chars < out.original_chars);
    }

    #[test]
    fn bash_strips_ansi_escapes() {
        let stdout = "\u{1b}[32mok\u{1b}[0m test result\n".repeat(20);
        let raw = bash_envelope(&stdout, "");
        let out = compress_tool_output(&raw, "bash", None);
        assert!(out.was_compressed);
        assert!(!out.content.contains('\u{1b}'));
        assert!(out.content.contains("ok test result"));
    }

    #[test]
    fn bash_collapses_repeated_lines_with_marker() {
        let stdout = format!("{}{}", "spinner tick\n".repeat(50), "done\n");
        let raw = bash_envelope(&stdout, "");
        let out = compress_tool_output(&raw, "bash", None);
        assert!(out.was_compressed);
        assert!(out.content.contains("spinner tick\n⟨repeated ×50⟩"));
        assert!(out.content.contains("done"));
        // Collapsed exactly once — the line itself plus the marker.
        assert_eq!(out.content.matches("spinner tick").count(), 1);
    }

    #[test]
    fn cargo_test_log_is_failure_first_and_collapses_passing_noise() {
        let mut stdout = String::from("running 4 tests\n");
        stdout.push_str("test alpha::passes ... ok\n");
        stdout.push_str("test beta::passes ... ok\n");
        stdout.push_str("test gamma::fails ... FAILED\n");
        stdout.push_str("test delta::ignored ... ignored\n\n");
        stdout.push_str("failures:\n\n");
        stdout.push_str("---- gamma::fails stdout ----\n");
        stdout.push_str("thread 'gamma::fails' panicked at crates/demo.rs:42:9:\nexpected true\n\n");
        stdout.push_str("failures:\n    gamma::fails\n\n");
        stdout.push_str("test result: FAILED. 2 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s\n");
        let raw = bash_envelope(&stdout, "");

        let out = compress_tool_output(&raw, "bash", None);

        assert!(out.was_compressed);
        let summary = out.content.find("test result: FAILED").expect("summary kept");
        let failure_detail = out
            .content
            .find("---- gamma::fails stdout ----")
            .expect("failure detail kept");
        let collapsed = out
            .content
            .find("2 passed tests collapsed")
            .expect("passing noise collapsed");
        assert!(summary < failure_detail, "summary leads failure details");
        assert!(failure_detail < collapsed, "collapse marker follows failures");
        assert!(!out.content.contains("test alpha::passes ... ok"));
        assert!(out.compressed_chars < out.original_chars);
    }

    #[test]
    fn non_cargo_log_uses_existing_repeat_compaction() {
        let text = format!(
            "{}{}{}",
            "\u{1b}[32mspin\u{1b}[0m\n".repeat(10),
            "unique\n",
            "done"
        );
        let expected = collapse_repeats(&strip_ansi(&text));

        assert_eq!(compact_log_text(&text), expected);
    }

    #[test]
    fn bash_structured_content_fails_open() {
        let raw = serde_json::to_string_pretty(&serde_json::json!({
            "stdout": "x".repeat(500),
            "stderr": "",
            "rawOutputPath": null,
            "interrupted": false,
            "isImage": null,
            "backgroundTaskId": null,
            "backgroundedByUser": null,
            "assistantAutoBackgrounded": null,
            "dangerouslyDisableSandbox": null,
            "returnCodeInterpretation": null,
            "noOutputExpected": null,
            "structuredContent": [{"type": "x"}],
            "persistedOutputPath": null,
            "persistedOutputSize": null,
            "sandboxStatus": null,
        }))
        .unwrap();
        let out = compress_tool_output(&raw, "bash", None);
        assert!(!out.was_compressed, "structured content must pass through");
    }

    /// Envelope carrying a real serialized [`crate::sandbox::SandboxStatus`],
    /// so the fixture can never drift from the struct's serde shape (a
    /// hand-written status with wrong field names fails envelope parsing and
    /// silently tests nothing).
    fn bash_envelope_with_sandbox(status: &crate::sandbox::SandboxStatus) -> String {
        serde_json::to_string_pretty(&serde_json::json!({
            "stdout": "ok\n".repeat(40),
            "stderr": "",
            "rawOutputPath": null,
            "interrupted": false,
            "isImage": null,
            "backgroundTaskId": null,
            "backgroundedByUser": null,
            "assistantAutoBackgrounded": null,
            "dangerouslyDisableSandbox": null,
            "returnCodeInterpretation": null,
            "noOutputExpected": null,
            "structuredContent": null,
            "persistedOutputPath": null,
            "persistedOutputSize": null,
            "sandboxStatus": serde_json::to_value(status).expect("status serializes"),
        }))
        .unwrap()
    }

    #[test]
    fn bash_omits_inactive_sandbox_status_but_keeps_signal() {
        // The default status is the session-invariant common case: nothing
        // requested, nothing active, no degradation — pure noise per call.
        let inactive = bash_envelope_with_sandbox(&crate::sandbox::SandboxStatus::default());
        let inactive_out = compress_tool_output(&inactive, "bash", None);
        assert!(inactive_out.was_compressed);
        assert!(!inactive_out.content.contains("sandbox:"));

        // Any of active / enabled / requested / degraded is signal and must
        // still render.
        for signal in [
            crate::sandbox::SandboxStatus {
                active: true,
                ..Default::default()
            },
            crate::sandbox::SandboxStatus {
                enabled: true,
                ..Default::default()
            },
            crate::sandbox::SandboxStatus {
                requested: crate::sandbox::SandboxRequest {
                    enabled: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            crate::sandbox::SandboxStatus {
                fallback_reason: Some("namespace isolation unavailable".to_string()),
                ..Default::default()
            },
        ] {
            let out = compress_tool_output(&bash_envelope_with_sandbox(&signal), "bash", None);
            assert!(out.was_compressed);
            assert!(
                out.content.contains("sandbox:"),
                "signal-bearing status must render: {signal:?}"
            );
        }
    }

    #[test]
    fn bash_meta_fields_survive_in_header() {
        let raw = serde_json::to_string_pretty(&serde_json::json!({
            "stdout": "partial output\n".repeat(20),
            "stderr": "",
            "rawOutputPath": null,
            "interrupted": true,
            "isImage": null,
            "backgroundTaskId": "task-7",
            "backgroundedByUser": null,
            "assistantAutoBackgrounded": true,
            "dangerouslyDisableSandbox": null,
            "returnCodeInterpretation": "exit code 1 (failure)",
            "noOutputExpected": null,
            "structuredContent": null,
            "persistedOutputPath": "/tmp/full.log",
            "persistedOutputSize": 12345,
            "sandboxStatus": null,
        }))
        .unwrap();
        let out = compress_tool_output(&raw, "bash", None);
        assert!(out.was_compressed);
        let header = out.content.lines().next().unwrap();
        assert!(header.contains("interrupted"));
        assert!(header.contains("background_task_id=task-7"));
        assert!(header.contains("auto_backgrounded"));
        assert!(header.contains("exit: exit code 1 (failure)"));
        assert!(header.contains("full output: /tmp/full.log (12345 bytes)"));
    }

    // --- grep ---

    #[test]
    fn grep_content_mode_groups_rows_per_file() {
        let root = Path::new("/ws");
        let file_a = "/ws/crates/runtime/src/bash.rs";
        let file_b = "/ws/crates/tools/src/dispatch.rs";
        let content = format!(
            "{file_a}:10:fn execute() {{\n{file_a}:42:    execute_inner()\n{file_b}:7:use runtime::execute;\n"
        );
        let raw = serde_json::to_string_pretty(&serde_json::json!({
            "mode": "content",
            "numFiles": 2,
            "filenames": [file_a, file_b],
            "content": content.trim_end(),
            "numLines": 3,
            "numMatches": null,
            "appliedLimit": null,
            "appliedOffset": null,
        }))
        .unwrap();
        let out = compress_tool_output(&raw, "grep_search", Some(root));
        assert!(out.was_compressed);
        // Paths appear once per file, relativized; every row survives.
        assert_eq!(out.content.matches("crates/runtime/src/bash.rs").count(), 1);
        assert!(out.content.contains("▸ crates/runtime/src/bash.rs"));
        assert!(out.content.contains("10:fn execute() {"));
        assert!(out.content.contains("42:    execute_inner()"));
        assert!(out.content.contains("▸ crates/tools/src/dispatch.rs"));
        assert!(out.content.contains("7:use runtime::execute;"));
        assert!(out.content.contains("paths relative to /ws"));
    }

    /// End-to-end contract with `file_ops::grep_search`: an offset-paged
    /// content window still groups, because the tool derives `filenames` from
    /// the rows that survive the window (they stay valid path prefixes).
    #[test]
    fn grep_offset_paged_output_still_groups_rows_per_file() {
        let dir = std::env::temp_dir().join(format!(
            "zo-grep-group-offset-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time should move forward")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        // grep_search normalizes paths (e.g. /var → /private/var on macOS);
        // hand the compressor the same canonical root so relativize applies.
        let dir = dir.canonicalize().expect("canonicalize");
        std::fs::write(dir.join("a.txt"), "needle 1\nneedle 2\nneedle 3\n").expect("write a");
        std::fs::write(dir.join("b.txt"), "needle 4\nneedle 5\nneedle 6\n").expect("write b");

        let output = crate::file_ops::grep_search(&crate::file_ops::GrepSearchInput {
            pattern: String::from("needle"),
            path: Some(dir.to_string_lossy().into_owned()),
            glob: None,
            output_mode: Some(String::from("content")),
            before: None,
            after: None,
            context_short: None,
            context: None,
            line_numbers: Some(true),
            case_insensitive: None,
            file_type: None,
            head_limit: Some(3),
            offset: Some(3),
            multiline: None,
        })
        .expect("grep should succeed");
        let raw = serde_json::to_string_pretty(&output).expect("serialize");

        let out = compress_tool_output(&raw, "grep_search", Some(&dir));
        std::fs::remove_dir_all(&dir).ok();

        assert!(out.was_compressed);
        // Grouped: one `▸ <file>` header, and no absolute-path row leaks
        // (a stray `<tmp>/<file>.txt:` prefix would mean grouping fell apart).
        assert_eq!(out.content.matches("▸ ").count(), 1);
        let dir_prefix = dir.to_string_lossy().into_owned();
        assert!(
            !out.content.contains(&format!("{dir_prefix}/")),
            "rows must be grouped under a relativized header, got:\n{}",
            out.content
        );
    }

    #[test]
    fn grep_files_mode_relativizes_paths() {
        let root = Path::new("/ws");
        let raw = serde_json::to_string_pretty(&serde_json::json!({
            "mode": "files_with_matches",
            "numFiles": 2,
            "filenames": ["/ws/a/long/path/one.rs", "/ws/a/long/path/two.rs"],
            "content": null,
            "numLines": null,
            "numMatches": null,
            "appliedLimit": null,
            "appliedOffset": null,
        }))
        .unwrap();
        let out = compress_tool_output(&raw, "grep_search", Some(root));
        assert!(out.was_compressed);
        assert!(out.content.contains("a/long/path/one.rs\n"));
        assert!(!out.content.contains("\"/ws/a/long/path/one.rs\""));
    }

    #[test]
    fn grep_unknown_rows_kept_verbatim() {
        let raw = serde_json::to_string_pretty(&serde_json::json!({
            "mode": "content",
            "numFiles": 1,
            "filenames": ["/ws/a.rs"],
            "content": format!("{}\nsome stray row without a path prefix", "/ws/a.rs:1:hit"),
            "numLines": 2,
            "numMatches": null,
            "appliedLimit": null,
            "appliedOffset": null,
        }))
        .unwrap();
        let out = compress_tool_output(&raw, "grep_search", Some(Path::new("/ws")));
        if out.was_compressed {
            assert!(out.content.contains("some stray row without a path prefix"));
        }
    }

    // --- glob ---

    #[test]
    fn glob_list_relativizes_and_keeps_count() {
        let paths: Vec<String> = (0..40)
            .map(|i| format!("/ws/crates/runtime/src/module_{i}.rs"))
            .collect();
        let raw = serde_json::to_string_pretty(&serde_json::json!({
            "durationMs": 12,
            "numFiles": paths.len(),
            "filenames": paths,
            "truncated": true,
        }))
        .unwrap();
        let out = compress_tool_output(&raw, "glob_search", Some(Path::new("/ws")));
        assert!(out.was_compressed);
        assert!(out
            .content
            .starts_with("[glob] 40 files (truncated at 100)"));
        assert!(out.content.contains("crates/runtime/src/module_0.rs\n"));
        assert!(out.compressed_chars < out.original_chars);
    }

    // --- edit_file / write_file ---

    #[test]
    fn edit_file_drops_echo_keeps_patch_and_feedback() {
        let old_body = "    let total = items.iter().sum::<usize>();\n".repeat(40);
        let new_body = "    let total: usize = items.iter().copied().sum();\n".repeat(40);
        let raw = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/src/lib.rs",
            "oldString": old_body,
            "newString": new_body,
            "structuredPatch": [{
                "oldStart": 10, "oldLines": 3, "newStart": 10, "newLines": 3,
                "lines": [" fn sum() {", "-    let total = 0;", "+    let total: usize = 0;", " }"],
            }],
            "userModified": false,
            "replaceAll": false,
            "gitDiff": null,
            "toolFeedback": "[auto-format] rustfmt: reformatted",
        }))
        .unwrap();
        let out = compress_tool_output(&raw, "edit_file", None);
        assert!(out.was_compressed);
        assert!(out.content.starts_with("[edit] /ws/src/lib.rs · applied"));
        assert!(out.content.contains("@@ -10,3 +10,3 @@"));
        assert!(out.content.contains("-    let total = 0;"));
        assert!(out.content.contains("+    let total: usize = 0;"));
        assert!(out.content.contains("[auto-format] rustfmt: reformatted"));
        // The echoed arguments are gone.
        assert!(!out.content.contains("copied().sum()"));
        assert!(
            out.compressed_chars < out.original_chars / 4,
            "echo dominates; expect >75% cut"
        );
    }

    /// `MultiEdit` is `edit_file`'s envelope under another name, and r31 found
    /// it was the one file-editing result still carrying its argument echo on
    /// the wire: its canonical name is `multiedit`, and the dispatch above only
    /// knew `edit`/`edit_file`. Same view, plus the edit count.
    #[test]
    fn multiedit_result_gets_the_edit_wire_view() {
        let raw = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/src/lib.rs",
            "editsApplied": 2,
            "structuredPatch": [{
                "oldStart": 4, "oldLines": 2, "newStart": 4, "newLines": 2,
                "lines": [" fn a() {", "-    let x = 1;", "+    let x: u8 = 1;", " }"],
            }],
            "userModified": false,
            "gitDiff": null,
            "edits": [
                {"old_string": "x".repeat(400), "new_string": "y".repeat(400)},
                {"old_string": "p".repeat(400), "new_string": "q".repeat(400)},
            ],
        }))
        .unwrap();
        for name in ["MultiEdit", "multiedit", "multi_edit"] {
            let out = compress_tool_output(&raw, name, None);
            assert!(out.was_compressed, "{name} must take the edit view");
            assert!(
                out.content.starts_with("[edit] /ws/src/lib.rs · applied · 2 edits"),
                "{name}: {}",
                out.content
            );
            assert!(out.content.contains("+    let x: u8 = 1;"));
            assert!(!out.content.contains("yyyy"), "the argument echo must be gone");
        }
    }

    #[test]
    fn edit_file_flags_surface_in_header() {
        let raw = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/a.rs",
            "oldString": "x".repeat(300),
            "newString": "y".repeat(300),
            "structuredPatch": [],
            "userModified": true,
            "replaceAll": true,
            "gitDiff": null,
        }))
        .unwrap();
        let out = compress_tool_output(&raw, "edit_file", None);
        assert!(out.was_compressed);
        let header = out.content.lines().next().unwrap();
        assert!(header.contains("replace_all"));
        assert!(header.contains("user_modified"));
    }

    #[test]
    fn edit_file_without_patch_field_fails_open() {
        let raw = r#"{"filePath": "/ws/a.rs", "somethingElse": true}"#;
        let out = compress_tool_output(raw, "edit_file", None);
        assert!(!out.was_compressed);
    }

    #[test]
    fn edit_file_counts_matching_multiline_and_korean_added_run() {
        let new_rust = concat!(
            "    let subtotal: usize = items.iter().sum();\n",
            "    let adjusted = subtotal.saturating_add(bonus);\n",
            "    let clamped = adjusted.min(limit);\n",
            "    clamped",
        );
        let raw = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/src/lib.rs",
            "oldString": "    let total = 0;\n    let count = 1;\n    let legacy = total + count;",
            "newString": new_rust,
            "structuredPatch": [{
                "oldStart": 10, "oldLines": 5, "newStart": 10, "newLines": 6,
                "lines": [
                    " fn sum(items: &[usize], bonus: usize, limit: usize) -> usize {",
                    "-    let total = 0;",
                    "-    let count = 1;",
                    "-    let legacy = total + count;",
                    "+    let subtotal: usize = items.iter().sum();",
                    "+    let adjusted = subtotal.saturating_add(bonus);",
                    "+    let clamped = adjusted.min(limit);",
                    "+    clamped",
                    " }",
                ],
            }],
            "userModified": false,
            "replaceAll": false,
            "gitDiff": null,
        }))
        .unwrap();
        let out = compress_tool_output(&raw, "edit_file", None);
        assert!(out.was_compressed);
        assert_eq!(
            out.content,
            concat!(
                "[edit] /ws/src/lib.rs · applied\n",
                "@@ -10,5 +10,6 @@\n",
                " fn sum(items: &[usize], bonus: usize, limit: usize) -> usize {\n",
                "-    let total = 0;\n",
                "-    let count = 1;\n",
                "-    let legacy = total + count;\n",
                "+⟨4 lines as sent⟩\n",
                " }\n",
            )
        );

        let new_korean = concat!(
            "    // 첫 번째 처리 단계 결과를 검증합니다.\n",
            "    // 두 번째 보정 값을 계산해서 반영합니다.\n",
            "    // 세 번째 최종 합계를 반환합니다.",
        );
        let raw_ko = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/src/ko.rs",
            "oldString": "    // 이전 한글 설명 한 줄입니다.",
            "newString": new_korean,
            "structuredPatch": [{
                "oldStart": 1, "oldLines": 3, "newStart": 1, "newLines": 5,
                "lines": [
                    " fn run() {",
                    "-    // 이전 한글 설명 한 줄입니다.",
                    "+    // 첫 번째 처리 단계 결과를 검증합니다.",
                    "+    // 두 번째 보정 값을 계산해서 반영합니다.",
                    "+    // 세 번째 최종 합계를 반환합니다.",
                    " }",
                ],
            }],
            "userModified": false,
            "replaceAll": false,
        }))
        .unwrap();
        let out_ko = compress_tool_output(&raw_ko, "edit_file", None);
        assert!(out_ko.was_compressed);
        assert!(out_ko.content.contains("@@ -1,3 +1,5 @@\n"));
        assert!(out_ko.content.contains("-    // 이전 한글 설명 한 줄입니다.\n"));
        assert!(out_ko.content.contains("+⟨3 lines as sent⟩\n"));
        assert!(!out_ko.content.contains("첫 번째 처리 단계"));
    }

    #[test]
    fn edit_file_keeps_partial_line_and_short_added_lines_shown() {
        let partial = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/src/lib.rs",
            "oldString": "old_call()",
            "newString": "new_call(\n    first_arg,\n    second_arg,\n    third_arg,\n)",
            "structuredPatch": [{
                "oldStart": 4, "oldLines": 3, "newStart": 4, "newLines": 7,
                "lines": [
                    " fn f() {",
                    "-    let value = old_call();",
                    "+    let value = new_call(",
                    "+    first_arg,",
                    "+    second_arg,",
                    "+    third_arg,",
                    "+);",
                    " }",
                ],
            }],
            "userModified": false,
            "replaceAll": false,
        }))
        .unwrap();
        let partial_out = compress_tool_output(&partial, "edit_file", None);
        assert!(partial_out.was_compressed);
        assert!(!partial_out.content.contains("as sent"));
        assert!(partial_out.content.contains("+    let value = new_call(\n"));
        assert!(partial_out.content.contains("+);\n"));

        let short = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/src/lib.rs",
            "oldString": "    let legacy_line_for_padding = 1;\n".repeat(4),
            "newString": "a\nb",
            "structuredPatch": [{
                "oldStart": 1, "oldLines": 4, "newStart": 1, "newLines": 2,
                "lines": ["-    let legacy = 1;", "+a", "+b"],
            }],
            "userModified": false,
            "replaceAll": false,
        }))
        .unwrap();
        let short_out = compress_tool_output(&short, "edit_file", None);
        assert!(short_out.was_compressed);
        assert!(!short_out.content.contains("as sent"));
        assert!(short_out.content.contains("+a\n+b\n"));
    }

    #[test]
    fn edit_file_keeps_blank_line_mismatch_and_split_shown() {
        let trailing_blank = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/src/lib.rs",
            "oldString": "    old_line()",
            "newString": "    alpha_line_one()\n    beta_line_two()\n    gamma_line_three()\n",
            "structuredPatch": [{
                "oldStart": 2, "oldLines": 3, "newStart": 2, "newLines": 6,
                "lines": [
                    " fn f() {",
                    "-    old_line()",
                    "+    alpha_line_one()",
                    "+    beta_line_two()",
                    "+    gamma_line_three()",
                    "+",
                    " }",
                ],
            }],
            "userModified": false,
            "replaceAll": false,
        }))
        .unwrap();
        let trailing_out = compress_tool_output(&trailing_blank, "edit_file", None);
        assert!(trailing_out.was_compressed);
        assert!(!trailing_out.content.contains("as sent"));
        assert!(trailing_out.content.contains("+    gamma_line_three()\n+\n }\n"));

        let split_blank = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/src/lib.rs",
            "oldString": "    old_first_call();\n\n    old_second_call();",
            "newString": "    new_first_call();\n\n    new_second_call();",
            "structuredPatch": [{
                "oldStart": 2, "oldLines": 5, "newStart": 2, "newLines": 5,
                "lines": [
                    " fn f() {",
                    "-    old_first_call();",
                    "+    new_first_call();",
                    " ",
                    "-    old_second_call();",
                    "+    new_second_call();",
                    " }",
                ],
            }],
            "userModified": false,
            "replaceAll": false,
        }))
        .unwrap();
        let split_out = compress_tool_output(&split_blank, "edit_file", None);
        assert!(split_out.was_compressed);
        assert!(!split_out.content.contains("as sent"));
        assert!(split_out.content.contains("+    new_first_call();\n"));
        assert!(split_out.content.contains("+    new_second_call();\n"));
    }

    #[test]
    fn edit_file_keeps_ambiguous_hunks_and_duplicate_lines_shown() {
        let two_runs = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/src/lib.rs",
            "oldString": "old_block",
            "newString": "    first_new_statement();\n    second_new_statement();",
            "structuredPatch": [{
                "oldStart": 1, "oldLines": 5, "newStart": 1, "newLines": 5,
                "lines": [
                    "-    first_old_statement();",
                    "+    first_new_statement();",
                    "     shared_middle_line();",
                    "-    second_old_statement();",
                    "+    second_new_statement();",
                ],
            }],
            "userModified": false,
            "replaceAll": false,
        }))
        .unwrap();
        let two_runs_out = compress_tool_output(&two_runs, "edit_file", None);
        assert!(two_runs_out.was_compressed);
        assert!(!two_runs_out.content.contains("as sent"));

        let two_hunks = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/src/lib.rs",
            "oldString": "old_block",
            "newString": "    first_new_statement();\n    second_new_statement();",
            "structuredPatch": [
                {
                    "oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 1,
                    "lines": ["-    first_old();", "+    first_new_statement();"],
                },
                {
                    "oldStart": 20, "oldLines": 1, "newStart": 20, "newLines": 1,
                    "lines": ["-    second_old();", "+    second_new_statement();"],
                },
            ],
            "userModified": false,
            "replaceAll": false,
        }))
        .unwrap();
        let two_hunks_out = compress_tool_output(&two_hunks, "edit_file", None);
        assert!(two_hunks_out.was_compressed);
        assert!(!two_hunks_out.content.contains("as sent"));

        let interleaved = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/src/lib.rs",
            "oldString": "old_block",
            "newString": "    first_new_statement();\n    second_new_statement();",
            "structuredPatch": [{
                "oldStart": 1, "oldLines": 2, "newStart": 1, "newLines": 2,
                "lines": [
                    "-    old_head();",
                    "+    first_new_statement();",
                    "+    second_new_statement();",
                    "-    old_tail();",
                ],
            }],
            "userModified": false,
            "replaceAll": false,
        }))
        .unwrap();
        let interleaved_out = compress_tool_output(&interleaved, "edit_file", None);
        assert!(interleaved_out.was_compressed);
        assert!(!interleaved_out.content.contains("as sent"));

        let duplicate_ctx = serde_json::to_string_pretty(&serde_json::json!({
            "filePath": "/ws/src/lib.rs",
            "oldString": "    dup_line();\n    dup_line();",
            "newString": "    dup_line();\n    dup_line();\n    extra_added_line_that_is_long();",
            "structuredPatch": [{
                "oldStart": 4, "oldLines": 2, "newStart": 4, "newLines": 3,
                "lines": [
                    "     dup_line();",
                    "     dup_line();",
                    "+    extra_added_line_that_is_long();",
                ],
            }],
            "userModified": false,
            "replaceAll": false,
        }))
        .unwrap();
        let dup_out = compress_tool_output(&duplicate_ctx, "edit_file", None);
        assert!(dup_out.was_compressed);
        assert!(!dup_out.content.contains("as sent"));
        assert!(dup_out
            .content
            .contains("+    extra_added_line_that_is_long();\n"));
    }

    fn assert_edit_file_formatter_and_multi_keys_shown(
        matching_new: &str,
        matching_patch: &serde_json::Value,
    ) {
        for (key, value) in [
            ("reformatted", serde_json::json!(true)),
            ("formatRestoreFailed", serde_json::json!(true)),
            (
                "toolFeedback",
                serde_json::json!("--- LSP Diagnostics (1 issue) ---\n  5:5: [error] mismatch"),
            ),
            ("userModified", serde_json::json!(true)),
            ("replaceAll", serde_json::json!(true)),
            ("editsApplied", serde_json::json!(1)),
        ] {
            let mut obj = serde_json::json!({
                "filePath": "/ws/src/lib.rs",
                "oldString": "    old_computation()",
                "newString": matching_new,
                "structuredPatch": matching_patch,
                "userModified": false,
                "replaceAll": false,
            });
            obj.as_object_mut().unwrap().insert(key.to_string(), value);
            let raw = serde_json::to_string_pretty(&obj).unwrap();
            let out = compress_tool_output(&raw, "edit_file", None);
            assert!(out.was_compressed, "case {key}");
            assert!(!out.content.contains("as sent"), "case {key}");
            assert!(
                out.content.contains("+    let first_value = compute_one();\n"),
                "case {key}"
            );
            if key == "toolFeedback" {
                assert!(out.content.contains("5:5: [error] mismatch"));
            }
        }
    }

    fn assert_edit_file_malformed_cases_shown(
        matching_new: &str,
        matching_patch: &serde_json::Value,
    ) {
        let malformed_cases = [
            serde_json::json!({
                "filePath": "/ws/src/lib.rs",
                "structuredPatch": matching_patch,
                "userModified": false,
                "replaceAll": false,
            }),
            serde_json::json!({
                "filePath": "/ws/src/lib.rs",
                "newString": 123,
                "structuredPatch": matching_patch,
                "userModified": false,
                "replaceAll": false,
            }),
            serde_json::json!({
                "filePath": "/ws/src/lib.rs",
                "newString": matching_new,
                "structuredPatch": matching_patch,
                "userModified": "false",
                "replaceAll": false,
            }),
            serde_json::json!({
                "filePath": "/ws/src/lib.rs",
                "newString": matching_new,
                "structuredPatch": [{
                    "oldStart": 5, "oldLines": 1, "newStart": 5, "newLines": 3,
                    "lines": [
                        "-    old_computation()",
                        "+    let first_value = compute_one();",
                        "+    let second_value = compute_two();",
                        "+    first_value + second_value",
                        "\\ No newline at end of file",
                    ],
                }],
                "userModified": false,
                "replaceAll": false,
            }),
            serde_json::json!({
                "filePath": "/ws/src/lib.rs",
                "newString": matching_new,
                "structuredPatch": [{
                    "oldStart": 5, "oldLines": 1, "newStart": 5, "newLines": 3,
                    "lines": [
                        "+    let first_value = compute_one();",
                        "+    let second_value = compute_two();",
                        "+    first_value + second_value",
                        42,
                    ],
                }],
                "userModified": false,
                "replaceAll": false,
            }),
        ];
        for case in malformed_cases {
            let raw = serde_json::to_string_pretty(&case).unwrap();
            let out = compress_tool_output(&raw, "edit_file", None);
            assert!(
                !out.content.contains("as sent"),
                "malformed case stayed shown: {}",
                out.content
            );
        }
    }

    #[test]
    fn edit_file_keeps_formatter_flags_multi_and_malformed_shown() {
        let matching_new = concat!(
            "    let first_value = compute_one();\n",
            "    let second_value = compute_two();\n",
            "    first_value + second_value",
        );
        let matching_patch = serde_json::json!([{
            "oldStart": 5, "oldLines": 1, "newStart": 5, "newLines": 3,
            "lines": [
                "-    old_computation()",
                "+    let first_value = compute_one();",
                "+    let second_value = compute_two();",
                "+    first_value + second_value",
            ],
        }]);
        assert_edit_file_formatter_and_multi_keys_shown(matching_new, &matching_patch);
        assert_edit_file_malformed_cases_shown(matching_new, &matching_patch);
    }

    #[test]
    fn write_file_drops_content_echo() {
        let content = "fn generated() -> usize {\n    42\n}\n".repeat(60);
        let raw = serde_json::to_string_pretty(&serde_json::json!({
            "type": "create",
            "filePath": "/ws/gen.rs",
            "content": content,
            "structuredPatch": [{
                "oldStart": 0, "oldLines": 0, "newStart": 1, "newLines": 2,
                "lines": ["+fn generated() -> usize {", "+    42"],
            }],
            "gitDiff": null,
        }))
        .unwrap();
        let out = compress_tool_output(&raw, "write_file", None);
        assert!(out.was_compressed);
        assert!(out
            .content
            .starts_with("[write] /ws/gen.rs · created · 180 lines"));
        assert!(
            !out.content.contains("+fn generated() -> usize {"),
            "a new file's diff is the content echo again: {}",
            out.content
        );
        assert!(out.compressed_chars < out.original_chars / 5);
    }

    /// An overwrite's diff says what it took away from the old file, which the
    /// model may not hold, so that stays; what it added is the content just
    /// sent, so that is counted (t-115139 Z3).
    #[test]
    fn write_file_over_an_existing_file_keeps_its_diff() {
        let raw = serde_json::to_string_pretty(&serde_json::json!({
            "type": "update",
            "filePath": "/ws/gen.rs",
            "content": "fn generated() -> usize {\n    43\n}\n".repeat(60),
            "structuredPatch": [{
                "oldStart": 2, "oldLines": 1, "newStart": 2, "newLines": 1,
                "lines": ["-    42", "+    43"],
            }],
            "originalFile": "fn generated() -> usize {\n    42\n}\n".repeat(60),
            "gitDiff": null,
        }))
        .unwrap();
        let out = compress_tool_output(&raw, "write_file", None);
        assert!(out.was_compressed);
        assert!(out
            .content
            .starts_with("[write] /ws/gen.rs · written · 180 lines"));
        assert!(out.content.contains("@@ -2,1 +2,1 @@\n-    42\n+⟨1 line as sent⟩\n"), "{}", out.content);
    }

    // --- read_file outline (large code files) ---

    /// A synthetic rustfmt-shaped source big enough to clear
    /// [`OUTLINE_THRESHOLD_CHARS`] after the lossless unwrap.
    fn large_rust_source() -> String {
        let mut src = String::new();
        src.push_str("//! Synthetic module for outline tests.\n\nuse std::fmt::Write as _;\n\n");
        for item in 0..120 {
            let _ = writeln!(src, "/// Doc for item {item}.");
            let _ = writeln!(src, "pub fn function_{item}(input: usize) -> usize {{");
            for line in 0..8 {
                let _ = writeln!(
                    src,
                    "        let value_{line} = input.wrapping_mul({line}) + {item}; // body detail"
                );
            }
            src.push_str("        value_7\n}\n\n");
        }
        src
    }

    #[test]
    fn oversized_code_file_gets_outline_with_reversible_markers() {
        let content = large_rust_source();
        assert!(
            content.chars().count() > OUTLINE_THRESHOLD_CHARS,
            "fixture must be oversized"
        );
        let raw = read_file_envelope("/ws/big.rs", &content);
        let out = compress_tool_output(&raw, "read_file", None);
        assert!(out.was_compressed);
        assert!(out.content.starts_with("[file:outline] /ws/big.rs"));
        // Structure survives: every signature and doc line is visible.
        assert!(out
            .content
            .contains("pub fn function_0(input: usize) -> usize {"));
        assert!(out
            .content
            .contains("pub fn function_119(input: usize) -> usize {"));
        assert!(out.content.contains("/// Doc for item 60."));
        // Bodies are elided.
        assert!(!out.content.contains("value_3 = input.wrapping_mul(3)"));
        assert!(out.content.contains(&format!("elided · {} offset=", super::READ)));
        // And the outline is dramatically smaller than the head-only cut.
        assert!(out.compressed_chars < OUTLINE_THRESHOLD_CHARS);
    }

    /// The r27 ordering pin, and the most valuable assertion in this file.
    ///
    /// A `read_file` body that the truncation middleware already capped must
    /// STILL get the outline. Measured on the corpus: the outline is a tighter
    /// bound than the cap (median 15,456 chars against 30,000), it is re-derived
    /// into the prefix of every later request, and turning it off for a capped
    /// body costs ~49,539 chars per rolling request against the ~131 the cap
    /// saves at append time — a 388x net loss from one ordering decision
    /// (`docs/analysis/tool-caps-r27.md` §4).
    ///
    /// The markers change, though: on a capped body they may no longer name a
    /// `read_file offset/limit` window, because the line numbers behind it are
    /// computed from positions inside a body whose middle is gone.
    #[test]
    fn a_capped_body_still_outlines_but_stops_naming_reread_windows() {
        let content = large_rust_source();
        let capped = crate::truncate_tool_output(
            &read_file_envelope("/ws/big.rs", &content),
            "read_file",
            &crate::TruncationConfig::default(),
        );
        assert!(capped.was_truncated, "fixture must exercise the cap");

        let out = compress_tool_output(&capped.content, "read_file", None);

        assert!(
            out.content.starts_with("[file:outline] /ws/big.rs"),
            "a capped body must still be outlined, got: {}",
            out.content.chars().take(120).collect::<String>()
        );
        assert!(
            out.compressed_chars < OUTLINE_THRESHOLD_CHARS,
            "the outline must stay tighter than the cap itself, got {} chars",
            out.compressed_chars
        );
        assert!(
            !out.content.contains(&format!("{} offset=", super::READ)),
            "a capped body's line numbers are no longer the file's — a marker \
             naming a window here would send the model to other lines"
        );
        assert!(
            out.content.contains("retrieve_tool_output"),
            "so the marker must point at what is still true"
        );
    }

    #[test]
    fn outline_markers_reconstruct_the_original_exactly() {
        let content = large_rust_source();
        let lines: Vec<&str> = content.lines().collect();
        let raw = read_file_envelope("/ws/big.rs", &content);
        let out = compress_tool_output(&raw, "read_file", None);
        assert!(out.content.starts_with("[file:outline]"));

        // Replay the outline: kept lines verbatim, each marker expanded via
        // the read_file window it names. The result must equal the original.
        let mut rebuilt: Vec<String> = Vec::new();
        for line in out.content.lines().skip(1) {
            if let Some(marker) = line.trim_start().strip_prefix('⟨') {
                let offset: usize = marker
                    .split("offset=")
                    .nth(1)
                    .and_then(|rest| rest.split(' ').next())
                    .and_then(|n| n.parse().ok())
                    .expect("marker carries offset");
                let limit: usize = marker
                    .split("limit=")
                    .nth(1)
                    .and_then(|rest| rest.split('⟩').next())
                    .and_then(|n| n.parse().ok())
                    .expect("marker carries limit");
                // The line the read itself starts at for that offset.
                let start = core_types::tool_input::read_start_index(offset);
                for original in &lines[start..start + limit] {
                    rebuilt.push((*original).to_string());
                }
            } else {
                rebuilt.push(line.to_string());
            }
        }
        assert_eq!(
            rebuilt.len(),
            lines.len(),
            "outline + markers cover every line"
        );
        assert_eq!(
            rebuilt, lines,
            "expansion restores the original byte-for-byte"
        );
    }

    #[test]
    fn oversized_non_code_file_keeps_lossless_unwrap() {
        let content = "prose paragraph without indentation\n".repeat(1_200);
        assert!(content.chars().count() > OUTLINE_THRESHOLD_CHARS);
        let raw = read_file_envelope("/ws/notes.md", &content);
        let out = compress_tool_output(&raw, "read_file", None);
        assert!(out.was_compressed);
        assert!(
            out.content.starts_with("[file] /ws/notes.md"),
            "no outline for prose"
        );
    }

    #[test]
    fn small_code_file_is_not_outlined() {
        let content = "pub fn tiny() {\n        let deep_body_line = 1;\n        let another = 2;\n        let third = 3;\n        let fourth = 4;\n}\n"
            .repeat(20);
        assert!(content.chars().count() < OUTLINE_THRESHOLD_CHARS);
        let raw = read_file_envelope("/ws/small.rs", &content);
        let out = compress_tool_output(&raw, "read_file", None);
        assert!(out.was_compressed);
        assert!(
            out.content.starts_with("[file] /ws/small.rs"),
            "lossless unwrap only"
        );
        assert!(out.content.contains("deep_body_line"));
    }

    #[test]
    fn outline_respects_windowed_reads() {
        // A read with offset: marker line numbers must be absolute, not
        // window-relative. Window starts at line 101 (offset=100).
        let content = large_rust_source();
        let window: Vec<&str> = content.lines().skip(100).collect();
        let windowed = window.join("\n");
        let raw = serde_json::to_string_pretty(&ReadFileOutput {
            kind: "text".to_string(),
            file: TextFilePayload {
                file_path: "/ws/big.rs".to_string(),
                content: windowed,
                num_lines: window.len(),
                start_line: 101,
                total_lines: content.lines().count(),
                notice: None,
                content_truncated: false,
                original_content_chars: None,
                neighbours: Vec::new(),
            },
        })
        .unwrap();
        let out = compress_tool_output(&raw, "read_file", None);
        assert!(out.content.starts_with("[file:outline]"));
        let first_marker_offset: usize = out
            .content
            .split("offset=")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .and_then(|n| n.parse().ok())
            .expect("has marker");
        assert!(
            first_marker_offset >= 100,
            "offsets are absolute file positions, got {first_marker_offset}"
        );
    }

    // --- guarantees ---

    #[test]
    fn other_tools_pass_through_untouched() {
        let raw = r#"{"anything": "goes"}"#;
        let out = compress_tool_output(raw, "edit_file", None);
        assert!(!out.was_compressed);
        assert_eq!(out.content, raw);
    }

    #[test]
    fn rewrite_below_min_savings_keeps_original() {
        // A candidate that saves less than MIN_SAVINGS_CHARS is rejected.
        let raw = "a".repeat(100);
        let near_same = "b".repeat(100 - MIN_SAVINGS_CHARS + 1);
        let out = CompressionOutcome::pick_smaller(&raw, near_same);
        assert!(!out.was_compressed);
        assert_eq!(out.content, raw);

        let clearly_smaller = "b".repeat(100 - MIN_SAVINGS_CHARS);
        let out = CompressionOutcome::pick_smaller(&raw, clearly_smaller);
        assert!(out.was_compressed);
    }

    #[test]
    fn strip_ansi_handles_csi_osc_and_two_byte() {
        let input = "a\u{1b}[1;32mb\u{1b}[0mc\u{1b}]0;title\u{7}d\u{1b}(Be";
        assert_eq!(strip_ansi(input), "abcde");
    }

    #[test]
    fn collapse_keeps_short_runs_verbatim() {
        let input = "x\nx\nx\ny\n";
        assert_eq!(collapse_repeats(input), input);
    }

    #[test]
    fn collapse_preserves_missing_trailing_newline() {
        let input = "a\nb";
        assert_eq!(collapse_repeats(input), "a\nb");
    }

    // -- TodoWrite / skill bodies / ToolSearch --------------------------------

    fn pretty(value: &serde_json::Value) -> String {
        serde_json::to_string_pretty(value).expect("pretty JSON")
    }

    /// `TodoWrite` keeps both of its lists — the one the tool had before the
    /// call is not always something a conversation that was compacted or taken
    /// up again still holds — and loses only the indentation they were printed
    /// with. The same text under a name outside the table is content, and its
    /// whitespace stays.
    #[test]
    fn a_todo_write_result_keeps_both_lists_and_loses_only_its_indentation() {
        let value = serde_json::json!({
            "oldTodos": [{"content": "map the  wing", "activeForm": "mapping", "status": "in_progress"}],
            "newTodos": [{"content": "map the  wing", "activeForm": "mapping", "status": "completed"}],
            "verificationNudgeNeeded": null,
        });
        let raw = pretty(&value);
        let wire = wire_tool_output(&raw, "TodoWrite", false, WireRewrite::Full);
        assert!(wire.len() < raw.len() && !wire.contains('\n'), "{wire}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&wire).expect("still one JSON document"),
            value
        );
        assert!(wire.contains("map the  wing"), "a space inside a value is the value's: {wire}");
        assert_eq!(wire_tool_output(&raw, "mcp__files__read", false, WireRewrite::Full), raw);
    }

    /// The rewrite is the wire's alone. Dispatch keeps an artifact of whatever
    /// it compresses, and a skill unwrapped loses nothing worth a file.
    #[test]
    fn the_skill_rewrite_does_not_run_at_dispatch() {
        let raw = pretty(&serde_json::json!({
            "skill": "second-brain",
            "path": "/Users/dev/.zo/skills/second-brain/SKILL.md",
            "description": "Maintain the vault.",
            "origin": "global-zo",
            "prompt": skill_body("second-brain", "Maintain the vault."),
        }));
        let at_dispatch = compress_tool_output(&raw, "Skill", None);
        assert!(!at_dispatch.was_compressed);
        assert_eq!(at_dispatch.content, raw);
    }

    fn skill_body(name: &str, description: &str) -> String {
        format!(
            "---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n\n1. Read \"the file\" first.\n2. Then run `just verify`.\n"
        )
    }

    /// A loaded skill reaches the model as the file is written, not as one
    /// JSON string with its newlines escaped; the description its frontmatter
    /// already states is not sent a second time.
    #[test]
    fn a_skill_load_result_becomes_the_skill_files_themselves() {
        let body = skill_body("plain-report", "Write a report a person can read.");
        let raw = pretty(&serde_json::json!({
            "skills": [{
                "skill": "plain-report",
                "path": "/Users/dev/.zo/skills/plain-report/SKILL.md",
                "description": "Write a report a person can read.",
                "origin": "global-zo",
                "prompt": body,
            }],
            "unknown": [{"asked": "plane-report", "suggestions": ["plain-report"]}],
        }));
        let wired = wire_tool_output(&raw, "CapabilityInvoke", false, WireRewrite::Lossless);
        assert!(
            wired.starts_with(
                "[skills] · 1 loaded\n[skill] plain-report · /Users/dev/.zo/skills/plain-report/SKILL.md · global-zo\n---\nname: plain-report\n"
            ),
            "{wired}"
        );
        assert!(wired.contains(&body), "the body is verbatim: {wired}");
        assert!(wired.contains("1. Read \"the file\" first.\n2. Then run `just verify`.\n"));
        assert!(!wired.contains("\\n"), "no escaped newline is left: {wired}");
        assert_eq!(
            wired.matches("Write a report a person can read.").count(),
            1,
            "the description is stated once: {wired}"
        );
        assert!(wired.contains("[unknown] plane-report — closest: plain-report\n"), "{wired}");
        assert!(wired.chars().count() < raw.chars().count());
    }

    /// A search adds how the skills were ranked and which others it found;
    /// none of that is dropped, and a description the body does not state is
    /// kept beside it.
    #[test]
    fn a_skill_search_result_keeps_its_ranking_and_the_names_it_did_not_load() {
        let raw = pretty(&serde_json::json!({
            "rankedBy": "fallback",
            "outcome": "off",
            "installed": 32,
            "skills": [{
                "skill": "tui-design",
                "path": "/Users/dev/.zo/skills/tui-design/SKILL.md",
                "description": "Design terminal user interfaces.",
                "origin": "global-zo",
                "reading": 0.731_707,
                "prompt": "# TUI design\n\nUse box-drawing characters sparingly.\n",
            }],
            "others": ["frontend-design", "ui-ux-pro-max"],
            "note": "word match only",
        }));
        let wired = wire_tool_output(&raw, "CapabilityInvoke", false, WireRewrite::Lossless);
        assert!(
            wired.starts_with("[skills] ranked by fallback · judgment off · 32 installed · 1 loaded\n"),
            "{wired}"
        );
        assert!(
            wired.contains("[skill] tui-design · /Users/dev/.zo/skills/tui-design/SKILL.md · global-zo · reading 0.73\n"),
            "{wired}"
        );
        assert!(wired.contains("[description] Design terminal user interfaces.\n"), "{wired}");
        assert!(wired.contains("# TUI design\n\nUse box-drawing characters sparingly.\n"));
        assert!(wired.contains("[others, not loaded] frontend-design, ui-ux-pro-max\n"), "{wired}");
        assert!(wired.contains("[note] word match only\n"), "{wired}");
    }

    /// A search's lesser matches come as a line each — name, reading, what
    /// the skill is for — between the skills it loaded and the names it only
    /// ranked (t-115139 Z4); the envelope never falls back to its JSON.
    #[test]
    fn a_skill_search_names_its_lesser_matches_with_their_descriptions() {
        let raw = pretty(&serde_json::json!({
            "rankedBy": "fallback",
            "outcome": "off",
            "installed": 32,
            "skills": [{
                "skill": "rust-anything",
                "path": "/Users/dev/.agents/skills/rust-anything/SKILL.md",
                "description": "Port code to Rust.",
                "origin": "global-zo",
                "reading": 0.941_176,
                "prompt": "---\nname: rust-anything\ndescription: Port code to Rust.\n---\n\nProfile first.\n",
            }],
            "described": [
                { "skill": "context-md-builder", "description": "Build CONTEXT.md.", "reading": 0.235_294 },
                { "skill": "mobile-device", "description": null, "reading": 0.176_470 },
            ],
            "others": ["computer-use"],
        }));
        let wired = wire_tool_output(&raw, "CapabilityInvoke", false, WireRewrite::Lossless);
        assert!(wired.starts_with("[skills] ranked by fallback · judgment off · 32 installed · 1 loaded\n"), "{wired}");
        assert!(
            wired.contains(
                "Profile first.\n[skill, not loaded] context-md-builder · reading 0.24 — Build CONTEXT.md.\n\
                 [skill, not loaded] mobile-device · reading 0.18\n[others, not loaded] computer-use\n"
            ),
            "{wired}"
        );
    }

    /// The `Skill` tool's own envelope is one skill, with the arguments the
    /// call passed.
    #[test]
    fn a_skill_tool_result_becomes_its_skill_file_with_the_arguments() {
        let body = skill_body("second-brain", "Maintain the vault.");
        let raw = pretty(&serde_json::json!({
            "skill": "second-brain",
            "path": "/Users/dev/.zo/skills/second-brain/SKILL.md",
            "args": "ingest raw",
            "description": "Maintain the vault.",
            "origin": "global-zo",
            "prompt": body,
        }));
        let wired = wire_tool_output(&raw, "Skill", false, WireRewrite::Full);
        assert_eq!(
            wired,
            format!(
                "[skill] second-brain · /Users/dev/.zo/skills/second-brain/SKILL.md · global-zo\n[args] ingest raw\n{body}"
            )
        );
    }

    /// The view is built from named fields. An envelope carrying a field this
    /// module has not heard of is left as it is, rather than losing the field.
    #[test]
    fn a_skill_envelope_with_an_unknown_field_is_left_as_json() {
        let raw = pretty(&serde_json::json!({
            "skill": "second-brain",
            "path": "/Users/dev/.zo/skills/second-brain/SKILL.md",
            "origin": "global-zo",
            "prompt": "# Second brain\n",
            "signature": "a field added later",
        }));
        assert_eq!(wire_tool_output(&raw, "Skill", false, WireRewrite::Full), raw);

        let listed = pretty(&serde_json::json!({
            "skills": [{"skill": "a", "path": "/p", "origin": "o", "prompt": "# a\n", "license": "MIT"}],
        }));
        assert_eq!(
            wire_tool_output(&listed, "CapabilityInvoke", false, WireRewrite::Full),
            listed
        );
    }

    /// A small receipt is not a skill, whatever it mentions.
    #[test]
    fn other_json_results_are_left_alone() {
        let agent = pretty(&serde_json::json!({
            "agentId": "agent-1",
            "status": "running",
            "note": "the prompt named the skill to use",
        }));
        assert_eq!(wire_tool_output(&agent, "Agent", false, WireRewrite::Full), agent);
        let cut = "{\n  \"skills\": [\n    {\n      \"skill\": \"a\",\n      \"prompt\": \"# a\\n cut here";
        assert_eq!(
            wire_tool_output(cut, "CapabilityInvoke", false, WireRewrite::Full),
            cut,
            "an envelope the truncation cut mid-string does not parse and is passed through"
        );
    }

    #[test]
    fn built_in_receipts_lose_only_indentation_on_both_sides_of_the_cache_marker() {
        for (name, receipt) in [
            ("apply_patch", serde_json::json!({
                "summary": "Success.\nM src/lib.rs", "files": [{"kind": "update", "filePath": "src/lib.rs"}]
            })),
            ("Agent", serde_json::json!({
                "agentId": "agent-1", "status": "completed", "structured": {"items": [1, 2]},
                "result": "  code\n    \"answer\"  "
            })),
            ("AskUserQuestion", serde_json::json!({
                "answers": [{"question": "Choose", "answer": ["  keep  ", "lines\nhere"]}]
            })),
            ("Advisor", serde_json::json!({
                "advisor": {"model": "example", "effort": "high"},
                "inputTokens": 100, "outputTokens": 5, "advice": "keep  this"
            })),
        ] {
            let raw = pretty(&receipt);
            let compact = receipt.to_string();
            for rewrite in [WireRewrite::Lossless, WireRewrite::Full] {
                assert_eq!(wire_tool_output(&raw, name, false, rewrite), compact, "{name}");
                assert_eq!(wire_tool_output(&raw, name, true, rewrite), raw);
                assert_eq!(wire_tool_output(&raw, "mcp__demo__read", false, rewrite), raw);
                let cut = &raw[..raw.len() - 1];
                assert_eq!(wire_tool_output(cut, name, false, rewrite), cut);
            }
            assert_eq!(compress_tool_output(&raw, name, None).content, raw);
        }
    }

    /// `ToolSearch` loses its indentation and nothing else: the same value,
    /// its keys in the order they were written.
    #[test]
    fn a_tool_search_result_loses_only_its_indentation() {
        let raw = "{\n  \"matches\": [\n    \"TaskOutput\"\n  ],\n  \"schemas\": [\n    {\n      \"name\": \"TaskOutput\",\n      \"description\": \"Retrieve the output:  two spaces, a \\\"quote\\\" and a \\\\ stay.\",\n      \"input_schema\": {\n        \"type\": \"object\",\n        \"required\": [\n          \"task_id\"\n        ]\n      }\n    }\n  ],\n  \"query\": \"select:TaskOutput\",\n  \"total_deferred_tools\": 408,\n  \"pending_mcp_servers\": null\n}";
        let wired = wire_tool_output(raw, "ToolSearch", false, WireRewrite::Lossless);
        assert_eq!(
            wired,
            "{\"matches\":[\"TaskOutput\"],\"schemas\":[{\"name\":\"TaskOutput\",\"description\":\"Retrieve the output:  two spaces, a \\\"quote\\\" and a \\\\ stay.\",\"input_schema\":{\"type\":\"object\",\"required\":[\"task_id\"]}}],\"query\":\"select:TaskOutput\",\"total_deferred_tools\":408,\"pending_mcp_servers\":null}"
        );
        let before: serde_json::Value = serde_json::from_str(raw).expect("raw parses");
        let after: serde_json::Value = serde_json::from_str(&wired).expect("wired parses");
        assert_eq!(before, after);
        // Text that is not JSON is not a candidate.
        let prose = "No deferred tool matches   that query.";
        assert_eq!(wire_tool_output(prose, "ToolSearch", false, WireRewrite::Full), prose);
    }
}
