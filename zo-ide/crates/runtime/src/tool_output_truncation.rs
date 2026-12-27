//! Unified middleware for truncating tool output to a safe character limit.
//!
//! Uses [`std::fmt::Write`] internally; the trait is not re-exported.
//!
//! This module provides a single truncation pass applied to all tool results
//! before they are returned to the conversation loop.  Individual tools may
//! bound their own output first (`bash.rs` what a run holds in memory), but
//! this layer enforces the global ceiling of ~30 000 chars that matches the
//! Python reference implementation.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::bash::{sides_of_the_cut, BashCommandOutput};
use crate::context_compression::{is_failed_test, stream_view};
use crate::file_ops::{ReadFileOutput, TextFilePayload};

/// The cap of a result whose tool names none, and of the text a read hands
/// back: held when the result is stored, and on the wire for a read stored
/// before reads had a cap (`context_compression`).
///
/// A shell run has it too. At 16,384, 1,157 answers in the 14 days to
/// 2026-12-27 were shortened, and one in five of them was looked up again for
/// what had been left out. 831 of them fit here, for 0.5 % more of what those
/// days cost.
pub(crate) const RESULT_MAX_CHARS: usize = 30_000;

/// Configuration for the output-truncation middleware.
#[derive(Debug, Clone)]
pub struct TruncationConfig {
    /// Global character limit applied to all tools that have no override.
    pub default_max_chars: usize,
    /// Per-tool overrides keyed by tool name (e.g. `"bash"`, `"read_file"`).
    pub tool_overrides: HashMap<String, usize>,
}

impl TruncationConfig {
    /// The per-tool override, matched exactly and then case-insensitively:
    /// the live dispatch path canonicalises names before asking, so a raw
    /// model-provided `"Bash"` still finds the `bash` cap.
    #[must_use]
    pub fn explicit_override(&self, tool_name: &str) -> Option<usize> {
        self.tool_overrides
            .get(tool_name)
            .or_else(|| self.tool_overrides.get(&tool_name.to_lowercase()))
            .copied()
    }

    /// The character ceiling this tool's output is held to.
    #[must_use]
    pub fn limit_for(&self, tool_name: &str) -> usize {
        self.explicit_override(tool_name)
            .unwrap_or(self.default_max_chars)
    }
}

/// The tool that hands back one skill by its name — whole, or the range of it
/// the name asks: `computer-use#L476-L1070` ([`crate::SkillRange`]).
pub const SKILL_TOOL: &str = "Skill";

/// The cap a skill the model chose by its name comes back under, above the
/// 30,000 chars of every other result (t-115139 Z7 review). A skill is a
/// procedure to follow whole, and cut to 30,000 the largest installed on this
/// machine lost what it is followed for — computer-use (40,132 B) the start
/// of its Safety rules, ui-ux-pro-max (44,776 B) its required steps. The
/// largest installed skill and about a tenth more.
pub const SKILL_RESULT_CHARS: usize = 50_000;

impl Default for TruncationConfig {
    fn default() -> Self {
        let mut tool_overrides = HashMap::new();
        tool_overrides.insert(SKILL_TOOL.to_string(), SKILL_RESULT_CHARS);
        Self {
            default_max_chars: RESULT_MAX_CHARS,
            tool_overrides,
        }
    }
}

/// The result of a truncation pass on a single piece of tool output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruncatedOutput {
    /// The (possibly truncated) content ready to be returned to the model.
    pub content: String,
    /// Whether the output was shortened.
    pub was_truncated: bool,
}

/// Tools whose result is a JSON envelope that downstream consumers re-parse
/// (the TUI renderer reads `filePath`/`content`/`structuredPatch`, and the wire
/// seam re-parses it to unwrap it). A blind `chars().take()` on such an
/// envelope cuts it mid-JSON and yields invalid JSON, which both breaks the
/// renderer and forces the wire compressor to fail-open (the JSON goes out).
///
/// These tools are exempt from RAW-envelope char truncation — but no longer
/// from the cap itself: [`digest_read_file_envelope`] shortens the `content`
/// FIELD and re-serializes, so the envelope stays valid JSON and the ceiling
/// still applies. r27 measured what the exemption cost: 164 of this corpus's
/// `read_file` results carried more than the cap inside a perfectly legal
/// 2,000-line window (`docs/analysis/tool-caps-r27.md` §1), the largest
/// 422,179 chars.
#[must_use]
fn is_json_envelope_tool(tool_name: &str) -> bool {
    core_types::tool_names::CoreTool::of(tool_name) == Some(core_types::tool_names::CoreTool::Read)
}

/// Truncate `output` according to the limit for `tool_name` in `config`.
///
/// Truncation is performed on Unicode code-point boundaries so that multibyte
/// characters (Korean, emoji, etc.) are never split.  When the content is
/// shortened a human-readable notice is appended.
///
/// JSON-envelope tools (see `is_json_envelope_tool`) keep their envelope whole:
/// cutting it mid-string would store invalid JSON. What is shortened is the
/// text inside it, and the file it was read from holds the rest.
#[must_use]
pub fn truncate_tool_output(
    output: &str,
    tool_name: &str,
    config: &TruncationConfig,
) -> TruncatedOutput {
    let explicit_override = config.explicit_override(tool_name);
    // JSON-envelope tools are returned intact when oversized: cutting their
    // envelope mid-string would store invalid JSON. An EXPLICIT per-tool override
    // is an opt-in to raw truncation and still wins, so the documented override
    // capability is preserved; absent one, the envelope is left whole.
    if explicit_override.is_none() && is_json_envelope_tool(tool_name) {
        // Cap the envelope's BODY rather than the envelope: `content` becomes a
        // head+tail digest and the payload gains `contentTruncated` /
        // `originalContentChars`, so the result is still valid JSON, the model
        // can tell it was cut, and the cap comes from the same `TruncationConfig`
        // every other tool reads. `None` means the envelope did not parse or its
        // body already fits — both keep today's pass-through, byte for byte.
        if let Some(content) = digest_read_file_envelope(output, config.default_max_chars) {
            return TruncatedOutput {
                content,
                was_truncated: true,
            };
        }
        return TruncatedOutput {
            content: output.to_string(),
            was_truncated: false,
        };
    }
    let limit = config.limit_for(tool_name);

    if output.chars().count() <= limit {
        return TruncatedOutput {
            content: output.to_string(),
            was_truncated: false,
        };
    }

    if tool_name.eq_ignore_ascii_case("bash") {
        if let Some(mut content) = digest_bash_over_cap(output, limit) {
            if content.chars().count() > limit {
                content = content.chars().take(limit).collect();
            }
            return TruncatedOutput {
                content,
                was_truncated: true,
            };
        }
    }

    // A skill keeps its envelope's shape: its body is shortened inside it,
    // so the wire still reads it as text (t-115139 Z7).
    if let Some(content) = digest_skill_envelope(output, limit) {
        return TruncatedOutput {
            content,
            was_truncated: true,
        };
    }

    // WebFetch returns a fetched page's readable body (metadata header + text).
    // Head-only truncation would silently drop the tail — a long article's
    // conclusion, a doc page's reference/API list at the bottom. A head+tail
    // digest keeps both ends and marks the elided middle; the full body stays
    // recoverable via the artifact store (the dispatch seam preserves the whole
    // pre-truncation output and appends the sha-bearing recovery notice). This
    // mirrors the bash digest, but the body is plain text so no envelope parsing
    // is needed. The noun customises the marker ("page body").
    if is_web_fetch_tool(tool_name) {
        return TruncatedOutput {
            content: digest_text_head_tail(output, limit, "page body", "full page available via retrieve_tool_output full artifact"),
            was_truncated: true,
        };
    }

    // Every remaining tool — grep/glob and, dominantly, MCP/plugin tools — used
    // to get a head-only cut (`chars().take`), silently discarding the tail. For
    // most tool output the tail is the highest-signal region (a conclusion, an
    // error summary, a final status line), so head-only loss is exactly wrong.
    // Reuse the same head+tail digest as WebFetch so both ends survive with an
    // elision marker for the middle; the full pre-truncation bytes stay
    // recoverable via the artifact store, and the dispatch seam appends the
    // sha-bearing recovery notice only when the store actually persisted (so the
    // marker never over-promises retrieval beyond today's invariant).
    TruncatedOutput {
        content: digest_text_head_tail(output, limit, "output", "full output available via retrieve_tool_output full artifact"),
        was_truncated: true,
    }
}

/// What a `!` line of a command file puts into a prompt: what it printed, less
/// the newlines at its end, held to the ceiling of a tool's result. No copy of
/// it is kept, so the cut names the command as the way to the rest; one that
/// was cut in memory already says where all of it is.
#[must_use]
pub fn cut_inline_output(run: &BashCommandOutput) -> String {
    let output = run.stdout.trim_end_matches('\n');
    if output.chars().count() > RESULT_MAX_CHARS {
        if let Some(cut) = cut_beside_the_line(output, run.raw_output_path.as_deref(), RESULT_MAX_CHARS, 2) {
            return cut;
        }
    }
    digest_text_head_tail(output, RESULT_MAX_CHARS, "output", "run the command again for the part you need")
}

/// `text` cut to `limit` at the place where it was cut in memory: the line
/// there stays, which says how much the run printed and where all of it is.
/// Cut elsewhere it lost that line, and the count at the new cut was of what
/// memory held. The head has `head_thirds` of three parts of the room, and what
/// one side leaves of its part goes to the other. `None` for a text that memory
/// held whole. `whole` is the run's spill, which tells its own line from one it
/// printed.
fn cut_beside_the_line(text: &str, whole: Option<&str>, limit: usize, head_thirds: usize) -> Option<String> {
    let (before, line, after) = sides_of_the_cut(text, whole)?;
    let room = limit.checked_sub(line.chars().count())?;
    let head = take_chars(before, (room / 3 * head_thirds).max(room.saturating_sub(after.chars().count())));
    let end = take_last_chars(after, room - head.chars().count());
    Some(head + line + &end)
}


/// Shorten an oversized `read_file` envelope's `content` field, keeping the
/// envelope valid JSON.
///
/// Returns `None` — leaving the caller's pass-through untouched — when the
/// output is not a `read_file` envelope (fail-open: an unparseable envelope
/// must not be mangled) or when its body already fits. That second case is what
/// keeps every read under the cap byte-for-byte identical: the envelope is not
/// even re-serialized.
///
/// The body gets the same head+tail digest as any other over-cap text, so the
/// tail of the window survives; `notice` carries the recovery instruction in the
/// wording the default-line-cap note already uses (`compress_read_file` prints
/// it as `[note] …`, so the model sees it on the wire and not only in the raw
/// envelope). The file holds the rest, so no copy of it is kept.
#[must_use]
fn digest_read_file_envelope(output: &str, limit: usize) -> Option<String> {
    let mut parsed: ReadFileOutput = serde_json::from_str(output).ok()?;
    if !shorten_read_body(&mut parsed.file, limit) {
        return None;
    }
    serde_json::to_string_pretty(&parsed).ok()
}

/// Cut a read's text to `limit` chars, its head and its tail kept, and say so
/// in its notice. `false`, and nothing changed, when it already fits.
pub(crate) fn shorten_read_body(file: &mut TextFilePayload, limit: usize) -> bool {
    let original_chars = file.content.chars().count();
    if original_chars <= limit {
        return false;
    }
    file.content = digest_text_head_tail(&file.content, limit, "file content", "re-read a narrower window");
    file.content_truncated = true;
    file.original_content_chars = Some(original_chars);
    let note = format!(
        "content shortened to {limit} chars of {original_chars} — re-read a narrower window with offset/limit (offset: the first line, counted from 1)"
    );
    file.notice = Some(match file.notice.take() {
        Some(existing) => format!("{existing} · {note}"),
        None => note,
    });
    true
}

/// Shorten an over-cap skill envelope inside its JSON — `Skill`'s one skill,
/// or the `skills` a search or a load hands back — so the wire still shows
/// it as text (t-115139 Z7).
///
/// Cut at the cap like any other text, `computer-use` (40 KB) lost its JSON
/// shape in the middle: the wire could not read it, and the model got the
/// raw envelope with the procedure's middle gone — about a third of this
/// machine's `skill_search` answers in a week. Here the longest body goes
/// first and keeps its first and last lines ([`shortened_skill_body`]).
/// `None` when the output is no skill envelope or stays over `limit` once
/// every body is shortened; the caller then cuts it as before.
fn digest_skill_envelope(output: &str, limit: usize) -> Option<String> {
    if !(output.starts_with('{') && output.contains("\"prompt\"") && output.contains("\"skill")) {
        return None;
    }
    let mut value: serde_json::Value = serde_json::from_str(output).ok()?;
    loop {
        let text = serde_json::to_string_pretty(&value).ok()?;
        let length = text.chars().count();
        if length <= limit {
            return Some(text);
        }
        let mut bodies = skill_bodies(&mut value);
        bodies.sort_by_key(|skill| std::cmp::Reverse(skill_body(skill).chars().count()));
        let skill = bodies.into_iter().find(|skill| !skill_body(skill).starts_with(SKILL_SHORTENED))?;
        let body = skill_body(skill).to_string();
        let keep = body.chars().count().saturating_sub(length - limit + SKILL_NOTE_ALLOWANCE);
        let name = skill.get("skill").and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
        skill.insert("prompt".to_string(), serde_json::Value::String(shortened_skill_body(&body, keep, &name)));
    }
}

/// How a shortened skill body begins.
const SKILL_SHORTENED: &str = "[zo] skill shortened to fit the result";

/// Room a shortened body's note and marker take, beyond the lines it keeps.
const SKILL_NOTE_ALLOWANCE: usize = 400;

/// The skills of an envelope that carry a body: the one `Skill` returns, or
/// each of the `skills` a search or a load returns — an object naming its
/// `skill` beside its `prompt`.
fn skill_bodies(value: &mut serde_json::Value) -> Vec<&mut serde_json::Map<String, serde_json::Value>> {
    let Some(object) = value.as_object_mut() else {
        return Vec::new();
    };
    if is_skill(object) {
        return vec![object];
    }
    object
        .get_mut("skills")
        .and_then(serde_json::Value::as_array_mut)
        .map(|skills| {
            skills
                .iter_mut()
                .filter_map(serde_json::Value::as_object_mut)
                .filter(|skill| is_skill(skill))
                .collect()
        })
        .unwrap_or_default()
}

fn is_skill(object: &serde_json::Map<String, serde_json::Value>) -> bool {
    object.get("skill").is_some_and(serde_json::Value::is_string)
        && object.get("prompt").is_some_and(serde_json::Value::is_string)
}

fn skill_body(skill: &serde_json::Map<String, serde_json::Value>) -> &str {
    skill.get("prompt").and_then(serde_json::Value::as_str).unwrap_or_default()
}

/// A skill body cut to about `keep` chars at whole lines — two thirds from
/// its start, where the procedure begins, the rest from its end — under one
/// line that says which lines are missing and the call that hands them back:
/// `Skill`, which reads the skill in any permission mode (t-115139 Z7 review
/// — a `Read` of the skill's own file is refused outside the workspace),
/// with the lines in the name, `computer-use#L476-L1070`, the one form its
/// wire schema takes (t-116290). The numbers are the body's lines, the ones
/// that call counts, and the lines kept are the body's to the char.
fn shortened_skill_body(body: &str, keep: usize, name: &str) -> String {
    let lines: Vec<&str> = body.split_inclusive('\n').collect();
    let mut used = 0;
    let head = lines
        .iter()
        .take_while(|line| {
            used += line.chars().count();
            used <= keep * 2 / 3
        })
        .count();
    let mut used = 0;
    let tail = lines[head..]
        .iter()
        .rev()
        .take_while(|line| {
            used += line.chars().count();
            used <= keep - keep * 2 / 3
        })
        .count();
    let (first, last) = (head + 1, lines.len() - tail);
    let mut out = String::with_capacity(keep + 256);
    let _ = writeln!(
        out,
        "{SKILL_SHORTENED}: lines {first}-{last} of {} are not shown — {} hands them back",
        lines.len(),
        crate::SkillRange::lines(first, last).call(name),
    );
    for line in &lines[..head] {
        out.push_str(line);
    }
    let _ = writeln!(out, "⟨lines {first}-{last} not shown⟩");
    for line in &lines[lines.len() - tail..] {
        out.push_str(line);
    }
    out
}

/// Build a bounded plain-text view for an oversized bash JSON envelope.
///
/// This protects downstream consumers from invalid mid-JSON cuts while keeping
/// the command outcome and the high-signal tail of each stream visible.
#[must_use]
fn digest_bash_over_cap(output: &str, limit: usize) -> Option<String> {
    let parsed: BashCommandOutput = serde_json::from_str(output).ok()?;
    if parsed.structured_content.is_some() || parsed.is_image == Some(true) {
        return None;
    }

    let header = bounded_bash_digest_header(&parsed, limit);
    if header.chars().count() >= limit {
        return Some(header);
    }

    let whole = parsed.raw_output_path.as_deref();
    let show = stream_view(&parsed);
    let stdout = show(&parsed.stdout);
    let stderr = show(&parsed.stderr);
    if stdout.is_empty() && stderr.is_empty() {
        return Some(append_within_limit(header, "(no output)", limit));
    }

    let remaining_without_separator = limit.saturating_sub(header.chars().count());
    if remaining_without_separator < short_elision_marker().chars().count() {
        return Some(append_within_limit(
            header,
            &fit_elision_marker("output", 0, 0, remaining_without_separator),
            limit,
        ));
    }

    let stderr_separator = if stderr.is_empty() { "" } else { "── stderr ──\n" };
    let stream_count = usize::from(!stdout.is_empty()) + usize::from(!stderr.is_empty());
    let structural_cost = header.chars().count()
        + stderr_separator.chars().count()
        + stream_count * short_elision_marker().chars().count();
    if structural_cost > limit {
        let remaining = limit.saturating_sub(header.chars().count());
        let marker = fit_elision_marker("output", 0, 0, remaining);
        return Some(append_within_limit(header, &marker, limit));
    }

    // One character for the line break between the two streams: a stdout that
    // did not end its last line is given one.
    let mut stream_budget_total = limit
        .saturating_sub(header.chars().count())
        .saturating_sub(stderr_separator.chars().count())
        .saturating_sub(stream_count - 1);
    let mut view = String::with_capacity(limit.min(output.len()));
    view.push_str(&header);
    if parsed.log_as_printed && stdout.chars().count() + stderr.chars().count() > stream_budget_total {
        let failed = failed_tests(&stdout, &stderr, stream_budget_total / 4);
        stream_budget_total -= failed.chars().count();
        view.push_str(&failed);
    }
    let (stdout_budget, stderr_budget) = split_stream_budget(stream_budget_total, &stdout, &stderr);
    if !stdout.is_empty() {
        view.push_str(&render_bash_stream_window("stdout", &stdout, whole, stdout_budget));
    }
    if !stderr.is_empty() {
        if !view.ends_with('\n') {
            view.push('\n');
        }
        view.push_str(stderr_separator);
        view.push_str(&render_bash_stream_window("stderr", &stderr, whole, stderr_budget));
    }

    debug_assert!(view.chars().count() <= limit);
    Some(view)
}

/// What opens the list of [`failed_tests`].
const FAILED_TESTS: &str = "[failed tests in what was kept of this output, which is cut below]\n";

/// The rows of the failed tests of a log that is cut: the cut may take them, and
/// they are what a test run is asked for. As many as fit in `room` characters,
/// and how many more there are; nothing where no test failed or no row fits.
fn failed_tests(stdout: &str, stderr: &str, room: usize) -> String {
    let mut rows = stdout.lines().chain(stderr.lines()).filter(|line| is_failed_test(line)).map(str::trim).peekable();
    let mut named = String::from(FAILED_TESTS);
    while let Some(row) = rows.next_if(|row| named.chars().count() + row.chars().count() < room) {
        named.push_str(row);
        named.push('\n');
    }
    if named.len() == FAILED_TESTS.len() {
        return String::new();
    }
    let more = rows.count();
    if more > 0 {
        let _ = writeln!(named, "… and {more} more");
    }
    named
}

/// Case- and separator-insensitive match for the `WebFetch` tool (accepts
/// `WebFetch`, `web_fetch`, `web-fetch`). Runtime cannot depend on `tools`, so
/// this mirrors the dispatch-side canonical name locally.
fn is_web_fetch_tool(tool_name: &str) -> bool {
    tool_name.trim().replace(['-', '_'], "").eq_ignore_ascii_case("webfetch")
}

/// Head+tail digest for an oversized plain-text tool output (a fetched web page,
/// an MCP/plugin result, a search dump). Keeps the first ~2/3 and last ~1/3 of
/// the visible budget with an elision marker in between; the omitted counts in
/// the marker are advisory estimates (a second pass re-fits the marker after the
/// split is known, as in [`render_bash_stream_window`]). `elided_noun` names what
/// was cut in that marker and `way_back` says where the rest of it is. The result
/// is bounded by `limit` on Unicode char boundaries.
fn digest_text_head_tail(output: &str, limit: usize, elided_noun: &str, way_back: &str) -> String {
    let total_chars = output.chars().count();
    if total_chars <= limit {
        return output.to_string();
    }

    // Reserve budget for the marker using a worst-case width first, then split
    // the remaining budget head-biased.
    let provisional = text_elision_marker(elided_noun, way_back, total_chars, total_chars);
    if provisional.chars().count() >= limit {
        return take_chars(&provisional, limit);
    }
    let visible = limit - provisional.chars().count();
    let (head, tail) = head_tail_split(visible);
    let omitted_chars = total_chars.saturating_sub(head + tail);
    let omitted_lines = omitted_line_count(output, head, tail);

    let marker = text_elision_marker(elided_noun, way_back, omitted_chars, omitted_lines);
    let marker_chars = marker.chars().count();
    if marker_chars >= limit {
        return take_chars(&marker, limit);
    }
    let visible = limit - marker_chars;
    let (head, tail) = head_tail_split(visible);

    let mut out = String::with_capacity(limit.min(output.len()));
    out.push_str(&take_chars(output, head));
    out.push_str(&marker);
    out.push_str(&take_last_chars(output, tail));
    debug_assert!(out.chars().count() <= limit);
    out
}

/// Split a visible-char budget into a head-biased (2:1) head/tail pair. A page's
/// lead usually carries more signal than its footer, but the tail still surfaces
/// the conclusion.
fn head_tail_split(visible: usize) -> (usize, usize) {
    let head = (visible * 2) / 3;
    (head, visible - head)
}

/// Elision marker for the plain-text head+tail digest. `elided_noun` names what
/// was cut (`"page body"`, `"output"`); `way_back` is a sha-less signpost for a
/// kept output — the actual sha-bearing pointer is appended by the dispatch seam
/// only when the artifact store persisted, so this marker never over-promises
/// retrieval on its own.
fn text_elision_marker(
    elided_noun: &str,
    way_back: &str,
    omitted_chars: usize,
    omitted_lines: usize,
) -> String {
    format!(
        "\n\n… [{elided_noun} middle elided: {omitted_chars} chars / {omitted_lines} lines — {way_back}]\n\n"
    )
}

fn bounded_bash_digest_header(parsed: &BashCommandOutput, limit: usize) -> String {
    let full = parsed.first_line();
    let recovery_marker = short_elision_marker();
    let full_cost_with_recovery = full.chars().count() + recovery_marker.chars().count();
    if full_cost_with_recovery <= limit {
        return full;
    }

    let minimal = "[bash]\n";
    let minimal_cost_with_recovery = minimal.chars().count() + recovery_marker.chars().count();
    if minimal_cost_with_recovery <= limit {
        return minimal.to_string();
    }

    // Supported useful bash digest caps can carry at least the minimal header
    // plus a retrieval marker. Smaller caps (including 0/1) are still bounded
    // and panic-free by emitting the marker prefix on a UTF-8 char boundary;
    // this avoids exposing a blind partial header or cut JSON/content.
    take_chars(recovery_marker, limit)
}

fn append_within_limit(mut base: String, suffix: &str, limit: usize) -> String {
    let remaining = limit.saturating_sub(base.chars().count());
    base.push_str(&take_chars(suffix, remaining));
    base
}

/// The room of each stream: half of `total`, and what one leaves of its half
/// goes to the other. One warning on stderr used to cost a long stdout half of
/// what it was shown.
fn split_stream_budget(total: usize, stdout: &str, stderr: &str) -> (usize, usize) {
    let half = total / 2;
    let (stdout, stderr) = (stdout.chars().count(), stderr.chars().count());
    if stdout <= half {
        (stdout, total - stdout)
    } else if stderr <= total - half {
        (total - stderr, stderr)
    } else {
        (half, total - half)
    }
}

fn render_bash_stream_window(stream_name: &str, text: &str, whole: Option<&str>, budget: usize) -> String {
    let total_chars = text.chars().count();
    if total_chars <= budget {
        return text.to_string();
    }

    if let Some(cut) = cut_beside_the_line(text, whole, budget, 1) {
        return cut;
    }

    let omitted_lines_for_marker = text.lines().count();
    let marker = fit_elision_marker(stream_name, total_chars, omitted_lines_for_marker, budget);
    let marker_chars = marker.chars().count();
    if marker_chars >= budget {
        return marker;
    }

    let visible_budget = budget - marker_chars;
    let head_chars = visible_budget / 3;
    let tail_chars = visible_budget - head_chars;
    let omitted_chars = total_chars.saturating_sub(head_chars + tail_chars);
    let omitted_lines = omitted_line_count(text, head_chars, tail_chars);
    let marker = fit_elision_marker(stream_name, omitted_chars, omitted_lines, budget);
    let marker_chars = marker.chars().count();
    let visible_budget = budget.saturating_sub(marker_chars);
    let head_chars = visible_budget / 3;
    let tail_chars = visible_budget - head_chars;

    let mut out = String::with_capacity(budget.min(text.len()));
    out.push_str(&take_chars(text, head_chars));
    out.push_str(&marker);
    out.push_str(&take_last_chars(text, tail_chars));
    debug_assert!(out.chars().count() <= budget);
    out
}

fn fit_elision_marker(stream_name: &str, omitted_chars: usize, omitted_lines: usize, budget: usize) -> String {
    if budget == 0 {
        return String::new();
    }

    let full = format!(
        "… [{stream_name} middle elided: {omitted_chars} chars / {omitted_lines} lines — full stream available via retrieve_tool_output full artifact]\n"
    );
    if full.chars().count() <= budget {
        return full;
    }

    let short = short_elision_marker();
    if short.chars().count() <= budget {
        return short.to_string();
    }

    let shorter = "… retrieve\n";
    if shorter.chars().count() <= budget {
        return shorter.to_string();
    }

    take_chars("…", budget)
}

fn short_elision_marker() -> &'static str {
    "… retrieve_tool_output\n"
}

fn take_chars(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

fn take_last_chars(text: &str, count: usize) -> String {
    let mut chars: Vec<char> = text.chars().rev().take(count).collect();
    chars.reverse();
    chars.into_iter().collect()
}

fn omitted_line_count(text: &str, head_chars: usize, tail_chars: usize) -> usize {
    let total_chars = text.chars().count();
    let start = head_chars.min(total_chars);
    let end = total_chars.saturating_sub(tail_chars);
    if start >= end {
        return 0;
    }
    text.chars()
        .skip(start)
        .take(end - start)
        .collect::<String>()
        .lines()
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_config() -> TruncationConfig {
        TruncationConfig::default()
    }

    // basic behaviour

    // --- r27: the read_file envelope's body is capped, the envelope is not ---

    fn read_file_envelope(path: &str, content: &str, notice: Option<&str>) -> String {
        let total = content.lines().count();
        serde_json::to_string_pretty(&ReadFileOutput {
            kind: "text".to_string(),
            file: crate::file_ops::TextFilePayload {
                file_path: path.to_string(),
                content: content.to_string(),
                num_lines: total,
                start_line: 1,
                total_lines: total,
                notice: notice.map(ToString::to_string),
                content_truncated: false,
                original_content_chars: None,
                neighbours: Vec::new(),
            },
        })
        .expect("serialize envelope")
    }

    fn wide_source(lines: usize) -> String {
        let mut out = String::new();
        for n in 0..lines {
            let _ = writeln!(out, "fn item_{n}() {{ let _ = deep_body_line_that_is_fairly_long(); }}");
        }
        out
    }

    /// The r27 pin. An over-cap read (the corpus's dominant shape: an ordinary
    /// 2,000-line window that simply holds more than 30,000 chars) must come
    /// back as VALID JSON with a head+tail body, both ends intact, and a flag
    /// the model can see.
    #[test]
    fn oversized_read_file_body_is_head_tail_and_the_envelope_stays_json() {
        let cfg = default_config();
        let content = wide_source(2000);
        assert!(content.chars().count() > cfg.default_max_chars);
        let envelope = read_file_envelope("/ws/big.rs", &content, None);

        let result = truncate_tool_output(&envelope, "read_file", &cfg);
        assert!(result.was_truncated);

        let parsed: ReadFileOutput =
            serde_json::from_str(&result.content).expect("the envelope stays valid JSON");
        let body = &parsed.file.content;
        assert!(body.chars().count() <= cfg.default_max_chars);
        assert!(parsed.file.content_truncated);
        assert_eq!(
            parsed.file.original_content_chars,
            Some(content.chars().count())
        );
        assert!(body.starts_with("fn item_0()"), "the head survives");
        assert!(body.trim_end().ends_with("fn item_1999() { let _ = deep_body_line_that_is_fairly_long(); }"),
            "the tail survives — head-only truncation is what this replaces");
        assert!(body.contains("file content middle elided"));
        // The window fields still describe the WINDOW that was read, not the
        // digest: a consumer computing "lines X-Y of Z" must not be told the
        // file shrank.
        assert_eq!(parsed.file.num_lines, 2000);
        assert_eq!(parsed.file.total_lines, 2000);
        let notice = parsed.file.notice.expect("a truncated body carries a notice");
        assert!(
            notice.contains("offset/limit"),
            "the model must be told how to get the rest back, got: {notice}"
        );
    }

    /// The other half of the pin: a read under the cap is not merely
    /// "unchanged in meaning" — it is the same bytes. The digest must not
    /// re-serialize an envelope it had no reason to touch.
    #[test]
    fn read_file_within_the_cap_is_byte_identical() {
        let cfg = default_config();
        let envelope = read_file_envelope("/ws/small.rs", &wide_source(50), Some("showing lines 1-50 of 900 — pass offset/limit to read more"));
        assert!(envelope.chars().count() < cfg.default_max_chars);

        let result = truncate_tool_output(&envelope, "read_file", &cfg);
        assert!(!result.was_truncated);
        assert_eq!(result.content, envelope);
    }

    /// An envelope large enough to be over the cap only because of JSON
    /// escaping and indentation (18 of the corpus's 182 over-cap results) has a
    /// body that fits, and a body that fits is not touched — the overhead is not
    /// content and cutting content would not remove it.
    #[test]
    fn read_file_over_cap_only_by_envelope_overhead_is_byte_identical() {
        let cfg = default_config();
        // Every line ends in `\n` and carries quotes: 2 escaped chars each.
        let mut content = String::new();
        while content.chars().count() < cfg.default_max_chars - 2_000 {
            content.push_str("let s = \"a quoted fragment with escapes\";\n");
        }
        let envelope = read_file_envelope("/ws/quotes.rs", &content, None);
        assert!(content.chars().count() < cfg.default_max_chars);
        assert!(envelope.chars().count() > cfg.default_max_chars);

        let result = truncate_tool_output(&envelope, "read_file", &cfg);
        assert!(!result.was_truncated);
        assert_eq!(result.content, envelope);
    }

    /// Fail-open: anything under a `read_file` name that is not a parseable
    /// envelope passes through whole rather than being cut into invalid JSON.
    /// (`read_file` errors and microcompaction placeholders both take this
    /// path.)
    #[test]
    fn unparseable_read_file_output_still_passes_through_whole() {
        let cfg = default_config();
        let raw = "io error: No such file or directory (os error 2)".repeat(2_000);
        let result = truncate_tool_output(&raw, "read_file", &cfg);
        assert!(!result.was_truncated);
        assert_eq!(result.content, raw);
    }

    /// The cap value must come from the config, not from a constant sprinkled
    /// into the envelope path — goal 2.3 of the r27 brief. Two configs, two
    /// body sizes.
    #[test]
    fn read_file_body_cap_is_read_from_the_config() {
        let content = wide_source(2000);
        let envelope = read_file_envelope("/ws/big.rs", &content, None);
        let tight = TruncationConfig {
            default_max_chars: 5_000,
            ..Default::default()
        };

        let wide = truncate_tool_output(&envelope, "read_file", &TruncationConfig::default());
        let narrow = truncate_tool_output(&envelope, "read_file", &tight);
        let body = |raw: &str| {
            serde_json::from_str::<ReadFileOutput>(raw)
                .expect("valid envelope")
                .file
                .content
                .chars()
                .count()
        };
        assert!(body(&wide.content) <= 30_000);
        assert!(body(&narrow.content) <= 5_000);
        assert!(body(&narrow.content) < body(&wide.content));
    }

    /// An explicit per-tool override is still an opt-in to RAW truncation (the
    /// documented escape hatch), so it keeps winning over the envelope digest.
    #[test]
    fn an_explicit_read_file_override_still_takes_the_raw_path() {
        let mut cfg = TruncationConfig::default();
        cfg.tool_overrides.insert("read_file".to_string(), 1_000);
        let envelope = read_file_envelope("/ws/big.rs", &wide_source(2000), None);

        let result = truncate_tool_output(&envelope, "read_file", &cfg);
        assert!(result.was_truncated);
        assert!(result.content.chars().count() <= 1_000);
        assert!(serde_json::from_str::<ReadFileOutput>(&result.content).is_err());
    }

    /// An MCP result reaches the middleware under its qualified name and must
    /// land on the generic head+tail digest — the same shape bash gets, which is
    /// what the r27 decision asked for.
    #[test]
    fn an_mcp_result_gets_the_head_tail_digest() {
        let cfg = default_config();
        let raw = format!("HEAD-ROW{}TAIL-ROW", "payload ".repeat(40_000));
        let result = truncate_tool_output(&raw, "mcp__atlassian__getJiraIssue", &cfg);
        assert!(result.was_truncated);
        assert!(result.content.chars().count() <= cfg.default_max_chars);
        assert!(result.content.starts_with("HEAD-ROW"));
        assert!(result.content.ends_with("TAIL-ROW"));
        assert!(result.content.contains("output middle elided"));
    }

    #[test]
    fn short_output_is_returned_unchanged() {
        let cfg = default_config();
        let result = truncate_tool_output("hello world", "read_file", &cfg);
        assert_eq!(result.content, "hello world");
        assert!(!result.was_truncated);
    }

    #[test]
    fn empty_string_is_returned_unchanged() {
        let cfg = default_config();
        let result = truncate_tool_output("", "read_file", &cfg);
        assert_eq!(result.content, "");
        assert!(!result.was_truncated);
    }

    #[test]
    fn output_exactly_at_limit_is_unchanged() {
        let cfg = default_config();
        let s = "x".repeat(cfg.default_max_chars);
        let result = truncate_tool_output(&s, "grep", &cfg);
        assert!(!result.was_truncated);
        assert_eq!(result.content, s);
    }

    #[test]
    fn output_one_over_limit_is_truncated() {
        let cfg = default_config();
        let s = "a".repeat(cfg.default_max_chars + 1);
        let result = truncate_tool_output(&s, "grep", &cfg);
        assert!(result.was_truncated);
        // Generic over-cap text now gets a head+tail digest, not a head-only cut.
        assert!(result.content.chars().count() <= cfg.default_max_chars);
        assert!(result.content.contains("output middle elided"));
        assert!(result.content.contains("retrieve_tool_output"));
    }

    #[test]
    fn generic_digest_marker_reports_omitted_counts() {
        let cfg = default_config();
        let original_len = cfg.default_max_chars + 500;
        let s = "b".repeat(original_len);
        let result = truncate_tool_output(&s, "grep", &cfg);
        assert!(result.was_truncated);
        // The elision marker carries the omitted char/line counts (the head-only
        // "[output truncated — N chars exceeded limit]" notice is retired).
        assert!(result.content.contains("output middle elided:"));
        assert!(result.content.contains("chars /"));
        assert!(result.content.contains("full output available via retrieve_tool_output"));
    }

    // per-tool overrides

    #[test]
    fn tool_override_is_respected() {
        let mut cfg = default_config();
        cfg.tool_overrides.insert("read_file".to_string(), 100);

        // 150 chars -- under global limit but over the per-tool limit. An
        // explicit per-tool override opts read_file back into truncation; the
        // digest respects the 100-char cap.
        let s = "z".repeat(150);
        let result = truncate_tool_output(&s, "read_file", &cfg);
        assert!(result.was_truncated);
        assert!(result.content.chars().count() <= 100);
    }

    #[test]
    fn tool_override_does_not_affect_other_tools() {
        let mut cfg = default_config();
        cfg.tool_overrides.insert("read_file".to_string(), 100);

        // 150 chars -- under global limit; "grep" has no override.
        let s = "z".repeat(150);
        let result = truncate_tool_output(&s, "grep", &cfg);
        assert!(!result.was_truncated);
    }

    #[test]
    fn override_lookup_is_case_insensitive_for_raw_tool_names() {
        // Defence-in-depth: even if a caller passes the raw PascalCase name
        // ("Bash") instead of the canonical lowercase key, the per-tool cap
        // must still apply rather than silently using the global default.
        let mut cfg = default_config();
        cfg.tool_overrides.insert("bash".to_string(), 500);
        let result = truncate_tool_output(&"a".repeat(501), "Bash", &cfg);
        // `was_truncated` is the discriminating signal: 501 is far under the
        // global default, so it truncates only if the override actually applied
        // (case-insensitively) for the raw "Bash" name.
        assert!(result.was_truncated);
        assert!(result.content.chars().count() <= 500);
    }


    fn unique_lines(prefix: &str, count: usize) -> String {
        let mut out = String::new();
        for n in 0..count {
            let _ = writeln!(out, "{prefix} {n}");
        }
        out
    }

    fn bash_envelope(stdout: &str, stderr: &str, exit: Option<&str>) -> String {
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
            "returnCodeInterpretation": exit,
            "noOutputExpected": null,
            "structuredContent": null,
            "persistedOutputPath": null,
            "persistedOutputSize": null,
            "sandboxStatus": null,
        }))
        .unwrap()
    }

    #[test]
    fn over_cap_bash_envelope_gets_plain_text_head_tail_digest() {
        let cfg = default_config();
        let mut stdout = String::new();
        for n in 0..1200 {
            let _ = writeln!(stdout, "stdout-line-{n:04} detail detail detail");
        }
        let mut stderr = String::new();
        for n in 0..500 {
            let _ = writeln!(stderr, "stderr-line-{n:04} failure detail");
        }
        let envelope = bash_envelope(&stdout, &stderr, Some("exit code 1 (failure)"));
        assert!(envelope.chars().count() > cfg.default_max_chars);

        let result = truncate_tool_output(&envelope, "bash", &cfg);

        assert!(result.was_truncated);
        assert!(result.content.starts_with("[bash] exit: exit code 1 (failure)\n"));
        assert!(result.content.chars().count() <= cfg.default_max_chars);
        assert!(result.content.contains("stdout-line-0000"), "stdout head kept");
        assert!(result.content.contains("stdout-line-1199"), "stdout tail kept");
        assert!(result.content.contains("stderr-line-0000"), "stderr head kept");
        assert!(result.content.contains("stderr-line-0499"), "stderr tail kept");
        assert!(result.content.contains("middle elided:"));
        assert!(result.content.contains("chars /"));
        assert!(result.content.contains("lines — full stream available via retrieve_tool_output full artifact"));
        assert!(serde_json::from_str::<serde_json::Value>(&result.content).is_err());
    }

    /// A stream that fits in less than its half leaves the rest to the other,
    /// and is itself shown whole — also a stdout that did not end its line.
    #[test]
    fn a_short_stream_leaves_its_room_to_the_long_one() {
        let long = unique_lines("a line of the long one", 4_000);
        for (stdout, stderr, whole) in [
            (long.as_str(), "warning: just this\n", "\n── stderr ──\nwarning: just this\n"),
            ("just this", long.as_str(), "[bash]\njust this\n── stderr ──\na line of the long one 0\n"),
        ] {
            let view = truncate_tool_output(&bash_envelope(stdout, stderr, None), "bash", &default_config()).content;
            assert!(view.contains(whole), "{}", &view[..200]);
            assert!(view.contains("a line of the long one 3999\n"), "the end of the long one");
            let shown = view.chars().count();
            assert!(shown > RESULT_MAX_CHARS - 100 && shown <= RESULT_MAX_CHARS, "{shown}");
        }
    }

    /// What one side of the cut leaves of its room goes to the other: a run that
    /// ends in one line, over and over, is shown so much more of its beginning.
    /// That it names its own spill in what it printed makes no second cut.
    #[test]
    fn a_cut_run_fills_its_room_from_the_side_that_has_more() {
        let line = format!("{}200000 bytes in all; whole output: /spill.log — Read it with offset/limit.]\n\n", crate::bash::CUT_IN_MEMORY);
        let (much, little) = (unique_lines("a line about /spill.log", 2_000), "the same line\n".repeat(4_000));
        for stdout in [format!("{much}{line}{little}"), format!("{little}{line}{much}")] {
            let run = BashCommandOutput { stdout, raw_output_path: Some("/spill.log".into()), ..BashCommandOutput::default() };
            let view = truncate_tool_output(&serde_json::to_string(&run).expect("json"), "bash", &default_config()).content;
            assert_eq!(view.chars().count(), RESULT_MAX_CHARS, "{}", &view[..200]);
            assert!(view.contains(&line) && !view.contains(" middle elided: "));
        }
    }

    /// A run that memory held whole is cut in the ordinary way also when it
    /// printed the line of another run's cut, out of an old record: that line
    /// says where that run's output is.
    #[test]
    fn the_line_of_another_runs_cut_is_only_what_this_run_printed() {
        let printed = unique_lines("before", 1_200) + crate::bash::CUT_IN_MEMORY
            + "200000 bytes in all; whole output: /old.log.]\n\n" + &unique_lines("after", 1_800);
        let run = BashCommandOutput { stdout: printed, ..BashCommandOutput::default() };
        let view = truncate_tool_output(&serde_json::to_string(&run).expect("json"), "bash", &default_config()).content;
        for view in [view, cut_inline_output(&run)] {
            assert!(view.contains("before 0\n") && view.contains("after 1799") && view.contains(" middle elided: "));
        }
    }

    /// A run past the cap opens on the line its view on the wire opens on. It
    /// used to write a line of its own, which said on every run of a session
    /// that the sandbox is off: 550 characters on 2,323 runs in nine days.
    #[test]
    fn a_cut_run_opens_on_the_line_the_wires_view_of_it_opens_on() {
        let run = |stdout: String| {
            serde_json::to_string_pretty(&BashCommandOutput {
                stdout,
                return_code_interpretation: Some(crate::CommandEnding::exit_word(1)),
                sandbox_status: Some(crate::sandbox::SandboxStatus::default()),
                ..BashCommandOutput::default()
            })
            .expect("json")
        };
        let cut = truncate_tool_output(&run(unique_lines("line", 4_000)), "bash", &default_config());
        let whole = crate::context_compression::compress_tool_output(&run(unique_lines("line", 40)), "bash", None);
        assert!(cut.was_truncated && whole.was_compressed);
        for view in [&cut.content, &whole.content] {
            assert_eq!(view.lines().next(), Some("[bash] exit: exit_code:1"));
        }
    }

    #[test]
    fn under_cap_bash_envelope_is_byte_identical() {
        let cfg = default_config();
        let envelope = bash_envelope("short stdout\n", "", Some("exit code 0 (success)"));

        let result = truncate_tool_output(&envelope, "bash", &cfg);

        assert!(!result.was_truncated);
        assert_eq!(result.content, envelope);
    }

    #[test]
    fn over_cap_generic_text_gets_head_and_tail_digest() {
        // The old behavior head-only-cut this and dropped the tail. The digest
        // must keep BOTH ends and mark the elided middle, staying within the cap.
        let cfg = default_config();
        let text = format!("HEAD_MARKER{}TAIL_MARKER", "a".repeat(cfg.default_max_chars + 100));

        let result = truncate_tool_output(&text, "grep", &cfg);

        assert!(result.was_truncated);
        assert!(result.content.chars().count() <= cfg.default_max_chars);
        assert!(result.content.starts_with("HEAD_MARKER"), "head kept");
        assert!(result.content.contains("TAIL_MARKER"), "tail kept");
        assert!(result.content.contains("output middle elided"));
        assert!(result.content.contains("retrieve_tool_output"));
    }

    #[test]
    fn over_cap_mcp_tool_output_gets_head_and_tail_digest() {
        // MCP/plugin tools are the dominant users of the generic branch. Their
        // over-cap output must keep the high-signal tail (conclusion / error
        // summary) via the head+tail digest rather than the old head-only cut.
        let cfg = default_config();
        let mut body = String::from("HEAD_SUMMARY_UNIQUE\n");
        for n in 0..6_000 {
            let _ = writeln!(body, "mcp result row {n} lorem ipsum dolor sit amet consectetur");
        }
        body.push_str("TAIL_CONCLUSION_UNIQUE\n");
        assert!(body.chars().count() > cfg.default_max_chars);

        let result = truncate_tool_output(&body, "mcp__weather__forecast", &cfg);

        assert!(result.was_truncated);
        assert!(result.content.chars().count() <= cfg.default_max_chars);
        assert!(result.content.contains("HEAD_SUMMARY_UNIQUE"), "head kept");
        assert!(result.content.contains("TAIL_CONCLUSION_UNIQUE"), "tail kept");
        assert!(result.content.contains("output middle elided"));
        assert!(result.content.contains("full output available via retrieve_tool_output"));
        // The retired head-only cut would NOT have kept the tail conclusion.
    }

    #[test]
    fn generic_digest_is_char_bounded_with_multibyte() {
        // 한글/emoji generic output over the cap must never split a codepoint.
        let mut cfg = default_config();
        cfg.default_max_chars = 400;
        let body: String = "가나다라 🚀 ".repeat(400); // well over 400 chars
        assert!(body.chars().count() > 400);

        let result = truncate_tool_output(&body, "mcp__x__y", &cfg);

        assert!(result.was_truncated);
        assert!(result.content.chars().count() <= 400);
        assert!(result.content.is_char_boundary(result.content.len()));
        assert!(!result.content.contains('\u{FFFD}'));
        assert!(result.content.contains("retrieve_tool_output"));
    }

    #[test]
    fn bash_over_cap_digest_is_deterministic() {
        let cfg = default_config();
        let envelope = bash_envelope(&"line\n".repeat(20_000), "", Some("exit code 0 (success)"));

        let first = truncate_tool_output(&envelope, "bash", &cfg);
        let second = truncate_tool_output(&envelope, "bash", &cfg);

        assert_eq!(first.content, second.content);
    }

    #[test]
    fn tiny_bash_caps_keep_recovery_marker_and_bound() {
        for limit in [200usize, 50] {
            let mut cfg = default_config();
            cfg.tool_overrides.insert("bash".to_string(), limit);
            let envelope = bash_envelope(
                &unique_lines("stdout noise line", 500),
                &unique_lines("stderr failure line", 500),
                Some("exit code 1 (failure)"),
            );

            let result = truncate_tool_output(&envelope, "bash", &cfg);

            assert!(result.was_truncated);
            assert!(
                result.content.chars().count() <= limit,
                "digest exceeded limit {limit}: {} chars",
                result.content.chars().count()
            );
            assert!(result.content.contains("retrieve_tool_output"));
        }
    }

    #[test]
    fn extremely_tiny_bash_caps_prefer_recovery_marker_prefix_over_header_cut() {
        let envelope = bash_envelope(
            &unique_lines("stdout noise line", 500),
            &unique_lines("stderr failure line", 500),
            Some("exit code 1 (failure)"),
        );
        let marker = short_elision_marker();
        let marker_len = marker.chars().count();

        for limit in [0usize, 1, 6, 7, 8] {
            let mut cfg = default_config();
            cfg.tool_overrides.insert("bash".to_string(), limit);

            let result = truncate_tool_output(&envelope, "bash", &cfg);

            assert!(result.was_truncated);
            assert!(
                result.content.chars().count() <= limit,
                "digest exceeded limit {limit}: {} chars",
                result.content.chars().count()
            );
            assert_eq!(result.content, take_chars(marker, limit));
            assert!(result.content.is_char_boundary(result.content.len()));
            assert!(
                !result.content.starts_with("[bash"),
                "blind partial bash header leaked at limit {limit}: {:?}",
                result.content
            );
        }

        for limit in [marker_len, marker_len + "[bash]\n".chars().count()] {
            let mut cfg = default_config();
            cfg.tool_overrides.insert("bash".to_string(), limit);

            let result = truncate_tool_output(&envelope, "bash", &cfg);

            assert!(result.was_truncated);
            assert!(result.content.chars().count() <= limit);
            assert!(result.content.contains("retrieve_tool_output"));
            assert!(result.content.is_char_boundary(result.content.len()));
        }
    }

    #[test]
    fn tiny_bash_cap_with_long_header_does_not_blind_cut_marker() {
        let mut cfg = default_config();
        cfg.tool_overrides.insert("bash".to_string(), 50);
        let envelope = bash_envelope(
            &unique_lines("line", 500),
            "",
            Some("exit code 101 (very long failure interpretation with extra context)"),
        );

        let result = truncate_tool_output(&envelope, "bash", &cfg);

        assert!(result.was_truncated);
        assert!(result.content.chars().count() <= 50);
        assert!(result.content.starts_with("[bash]\n"));
        assert!(result.content.contains("retrieve_tool_output"));
    }

    #[test]
    fn bash_digest_handles_multibyte_and_stream_shapes() {
        let mut cfg = default_config();
        cfg.tool_overrides.insert("bash".to_string(), 200);

        let stdout_only = truncate_tool_output(
            &bash_envelope(&unique_lines("가나다 stdout", 120), "", None),
            "bash",
            &cfg,
        );
        assert!(stdout_only.content.chars().count() <= 200);
        assert!(stdout_only.content.contains("retrieve_tool_output"));
        assert!(stdout_only.content.is_char_boundary(stdout_only.content.len()));

        let stderr_only = truncate_tool_output(
            &bash_envelope("", &unique_lines("🚨 stderr", 120), None),
            "bash",
            &cfg,
        );
        assert!(stderr_only.content.chars().count() <= 200);
        assert!(stderr_only.content.contains("── stderr ──") || stderr_only.content.contains("retrieve_tool_output"));
        assert!(stderr_only.content.is_char_boundary(stderr_only.content.len()));

        let empty = truncate_tool_output(&bash_envelope("", "", None), "bash", &cfg);
        assert!(empty.content.chars().count() <= 200);
        assert!(empty.content.contains("(no output)"));
    }

    /// The passed tests of a log are their number before the log is measured: 900
    /// of them take no room from the one that failed, nor from what else the call
    /// printed.
    #[test]
    fn the_passed_tests_of_a_long_log_take_no_room_from_the_rest() {
        let mut cfg = default_config();
        cfg.tool_overrides.insert("bash".to_string(), 800);
        let failed = "test fail_case ... FAILED\n\nfailures:\n\n---- fail_case stdout ----\nexpected true\n\n\
            test result: FAILED. 900 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
        let mut stdout = String::from("12K\ttarget\nrunning 901 tests\n");
        for n in 0..900 {
            let _ = writeln!(stdout, "test pass_{n:04} ... ok");
        }
        stdout.push_str(failed);

        let log = BashCommandOutput { stdout, log_as_printed: true, ..BashCommandOutput::default() };
        let view = truncate_tool_output(&serde_json::to_string(&log).unwrap(), "bash", &cfg).content;

        assert!(view.ends_with(&format!("\n12K\ttarget\nrunning 901 tests\n900 passed tests collapsed\n{failed}")), "{view}");
    }

    /// A test that failed with many words takes the end of the text, what was
    /// compiled its beginning, and the row of another failed test is in neither.
    #[test]
    fn a_log_that_is_cut_names_its_failed_tests_first() {
        let program = |name: &str, said: usize| {
            let said = unique_lines("it said", said);
            format!(
                "running 2 tests\ntest {name}::fails ... FAILED\ntest {name}::passes ... ok\n\nfailures:\n\n\
                 ---- {name}::fails stdout ----\n{said}\ntest result: FAILED. 1 passed; 1 failed; 0 ignored\n\n"
            )
        };
        let cut = |stdout: String| {
            let log = BashCommandOutput { stdout, log_as_printed: true, ..BashCommandOutput::default() };
            let view = truncate_tool_output(&serde_json::to_string(&log).unwrap(), "bash", &default_config()).content;
            assert!(view.contains("stdout middle elided") && view.chars().count() <= RESULT_MAX_CHARS, "{view}");
            view
        };
        let compiled = unique_lines("   Compiling a crate", 600);

        let view = cut(format!("{compiled}{}{}", program("first", 60), program("second", 3_000)));
        let named = "test first::fails ... FAILED\ntest second::fails ... FAILED\n";
        assert!(view.starts_with(&format!("[bash]\n{FAILED_TESTS}{named}   Compiling a crate 0\n")), "{view}");
        assert_eq!(view.matches("test first::fails ... FAILED").count(), 1, "the row itself is in the part that was cut out: {view}");

        let mut all_fail = String::new();
        for n in 0..1_000 {
            let _ = writeln!(all_fail, "test every_test_of_a_broken_place::number_{n:04} ... FAILED");
        }
        let view = cut(format!("{compiled}running 1000 tests\n{all_fail}test result: FAILED. 0 passed; 1000 failed\n"));
        let (list, _) = view.split_once(" more\n").expect("the list says how many are not in it");
        let (rows, more) = list.rsplit_once("\n… and ").expect("after the rows it has room for");
        assert_eq!(rows.matches("... FAILED").count() + more.parse::<usize>().unwrap(), 1_000, "{list}");
        assert!(list.chars().count() <= RESULT_MAX_CHARS / 4 + 30, "{list}");

        // `cargo test -q` writes a dot for a test that passed and a row for one that failed.
        let said = unique_lines("it said", 3_000);
        let view = cut(format!(
            "{compiled}running 2 tests\n.\nlast::fails --- FAILED\n\nfailures:\n\n\
             ---- last::fails stdout ----\n{said}\ntest result: FAILED. 1 passed; 1 failed\n"
        ));
        assert!(view.starts_with(&format!("[bash]\n{FAILED_TESTS}last::fails --- FAILED\n")), "{view}");
    }

    /// `cargo test | grep '[.] ok'` prints no result, so it holds no log: the names
    /// are what was asked for.
    #[test]
    fn a_long_list_of_tests_is_cut_as_a_list() {
        let mut names = String::new();
        for n in 0..2_000 {
            let _ = writeln!(names, "test pass_{n:04} ... {}", if n == 1 { "FAILED" } else { "ok" });
        }

        let view = truncate_tool_output(&bash_envelope(&names, "", None), "bash", &default_config()).content;

        for shown in ["test pass_0000 ... ok\n", "test pass_1999 ... ok\n", "stdout middle elided"] {
            assert!(view.contains(shown), "{shown} is missing: {view}");
        }
        assert!(!view.contains("collapsed") && !view.contains("failed tests"), "{view}");
    }

    // WebFetch head+tail digest

    #[test]
    fn web_fetch_over_cap_gets_head_and_tail_digest() {
        // A long fetched page: the head-only default would drop HEAD_ONLY... no,
        // it would drop the TAIL. The digest must keep BOTH ends and mark the
        // elided middle, staying within the cap on char boundaries.
        let cfg = default_config();
        let mut body = String::from("HEAD_MARKER_UNIQUE\n");
        for n in 0..5_000 {
            let _ = writeln!(body, "middle filler line {n} lorem ipsum dolor sit amet");
        }
        body.push_str("TAIL_MARKER_UNIQUE\n");
        assert!(body.chars().count() > cfg.default_max_chars);

        let result = truncate_tool_output(&body, "WebFetch", &cfg);

        assert!(result.was_truncated);
        assert!(
            result.content.chars().count() <= cfg.default_max_chars,
            "digest must stay within the cap"
        );
        assert!(result.content.contains("HEAD_MARKER_UNIQUE"), "head kept");
        assert!(result.content.contains("TAIL_MARKER_UNIQUE"), "tail kept");
        assert!(result.content.contains("page body middle elided"));
        assert!(
            result.content.contains("retrieve_tool_output"),
            "the marker points at full-artifact recovery"
        );
        // WebFetch keeps its own marker wording ("page body"); a generic tool
        // now also gets a head+tail digest, but with the generic "output" noun.
        let generic = truncate_tool_output(&body, "grep", &cfg);
        assert!(generic.content.contains("TAIL_MARKER_UNIQUE"), "generic tail kept");
        assert!(generic.content.contains("output middle elided"));
        assert!(!generic.content.contains("page body middle elided"));
    }

    #[test]
    fn web_fetch_under_cap_is_returned_unchanged() {
        let cfg = default_config();
        let body = "Title: Docs\nURL: https://example.com\n\n# Heading\n\nBody text.";
        let result = truncate_tool_output(body, "WebFetch", &cfg);
        assert!(!result.was_truncated);
        assert_eq!(result.content, body);
    }

    #[test]
    fn web_fetch_digest_is_char_bounded_with_multibyte() {
        // 한글/emoji body over the cap must never split a codepoint and must
        // stay within the limit.
        let mut cfg = default_config();
        cfg.default_max_chars = 500;
        let body: String = "가나다라 🚀 ".repeat(400); // well over 500 chars
        assert!(body.chars().count() > 500);

        let result = truncate_tool_output(&body, "web_fetch", &cfg);

        assert!(result.was_truncated);
        assert!(result.content.chars().count() <= 500);
        assert!(result.content.is_char_boundary(result.content.len()));
        assert!(result.content.contains("retrieve_tool_output"));
    }

    // JSON-envelope handling (read_file)

    #[test]
    fn read_file_envelope_is_never_raw_truncated_when_oversized() {
        // A >30k read_file result is a JSON envelope the renderer and the wire
        // seam re-parse. A blind `chars().take()` would cut it mid-string and
        // store invalid JSON. Since r27 the size IS bounded here — the `content`
        // FIELD is shortened and the envelope re-serialized — but the invariant
        // this test was written for is the same one: whatever comes back parses.
        //
        // The fixture is a COMPLETE envelope on purpose. An incomplete one
        // (`{"file":{"filePath":…,"content":…}}` with no `type`/`numLines`) does
        // not deserialize, so it takes the fail-open path and would keep this
        // test green no matter what the cap did — which is how it passed
        // unchanged across the r27 policy flip.
        let cfg = default_config();
        let body = "x".repeat(cfg.default_max_chars + 5_000);
        let envelope = read_file_envelope("/tmp/big.rs", &body, None);
        assert!(envelope.chars().count() > cfg.default_max_chars);

        let result = truncate_tool_output(&envelope, "read_file", &cfg);

        assert!(result.was_truncated, "an over-cap body is shortened");
        let parsed: ReadFileOutput = serde_json::from_str(&result.content)
            .expect("oversized read_file output must remain valid JSON");
        assert!(parsed.file.content.chars().count() <= cfg.default_max_chars);
        assert!(parsed.file.content_truncated);
    }

    // Unicode / multibyte correctness

    #[test]
    fn korean_chars_counted_as_single_chars() {
        // Each Korean char is 3 bytes in UTF-8 but must count as 1 char.
        let s: String = "\u{AC00}".repeat(10); // 10 chars, 30 bytes
        let mut cfg = default_config();
        cfg.default_max_chars = 10;

        // Exactly 10 chars -- should not truncate.
        let result = truncate_tool_output(&s, "grep", &cfg);
        assert!(!result.was_truncated);
    }

    #[test]
    fn korean_chars_truncated_on_char_boundary() {
        // 400 Korean chars; limit at 300 so the digest keeps a real head+tail of
        // Korean text (a tiny limit would degenerate to a marker prefix).
        let s: String = "\u{AC00}".repeat(400);
        let mut cfg = default_config();
        cfg.default_max_chars = 300;

        let result = truncate_tool_output(&s, "grep", &cfg);
        assert!(result.was_truncated);

        // The digest must stay within the cap and never split a codepoint.
        assert!(result.content.chars().count() <= 300);
        assert!(result.content.is_char_boundary(result.content.len()));
        // Every non-marker char is a whole Korean syllable (no split bytes).
        assert!(result.content.contains('\u{AC00}'));
        assert!(!result.content.contains('\u{FFFD}'));
    }

    #[test]
    fn emoji_chars_counted_as_single_chars() {
        // U+1F600 GRINNING FACE is 4 bytes in UTF-8 but 1 char.
        let s: String = "\u{1F600}".repeat(5); // 5 chars, 20 bytes
        let mut cfg = default_config();
        cfg.default_max_chars = 5;

        let result = truncate_tool_output(&s, "grep", &cfg);
        assert!(!result.was_truncated);
    }

    #[test]
    fn emoji_truncation_does_not_split_codepoint() {
        // 400 emoji chars; limit at 300 so the digest keeps a real head+tail.
        let s: String = "\u{1F600}".repeat(400);
        let mut cfg = default_config();
        cfg.default_max_chars = 300;

        let result = truncate_tool_output(&s, "grep", &cfg);
        assert!(result.was_truncated);

        // 4-byte codepoints must never be split by the head/tail windows.
        assert!(result.content.chars().count() <= 300);
        assert!(result.content.is_char_boundary(result.content.len()));
        assert!(result.content.contains('\u{1F600}'));
        assert!(!result.content.contains('\u{FFFD}'));
    }

    /// An over-cap skill keeps its envelope's JSON shape (t-115139 Z7). The
    /// cap cut `computer-use` (40 KB) in the middle of its JSON, the wire
    /// could not read it, and the model got the raw envelope with the
    /// procedure's middle gone. Only the body is shortened — its first and
    /// last lines stay — and one line says what is missing and names the
    /// call that hands it back in any permission mode: `Skill`, not a `Read`
    /// of a file outside the workspace (the independent review), with the
    /// lines in the skill's name — `big-skill#L476-L1070` — since the wire
    /// schema takes `skill` and `args` and nothing else (t-116290). A skill
    /// the model chose by name is held to 50,000 chars, every other result
    /// to 30,000.
    #[test]
    fn an_over_cap_skill_keeps_its_json_and_names_the_call_for_its_missing_lines() {
        let body = (1..=1_500).fold(String::new(), |mut body, n| {
            let _ = writeln!(body, "Step {n}: do what the skill says here, then check it.");
            body
        });
        let path = "/Users/dev/.zo/skills/big-skill/SKILL.md";
        let search = serde_json::to_string_pretty(&serde_json::json!({
            "rankedBy": "fallback", "outcome": "off", "installed": 32,
            "skills": [{
                "skill": "big-skill", "path": path, "description": "A long procedure.",
                "origin": "global-zo", "reading": 0.5, "prompt": body,
            }],
            "others": ["small-skill"],
        }))
        .expect("json");
        let one = serde_json::to_string_pretty(&serde_json::json!({
            "skill": "big-skill", "path": path, "args": null, "description": "A long procedure.",
            "origin": "global-zo", "prompt": body,
        }))
        .expect("json");
        let cfg = TruncationConfig::default();
        assert_eq!(cfg.limit_for("Skill"), 50_000);
        assert_eq!(cfg.limit_for("skill_search"), cfg.default_max_chars, "a search is not a skill chosen by name");
        for (raw, tool) in [(&search, "CapabilityInvoke"), (&one, "Skill")] {
            let capped = truncate_tool_output(raw, tool, &cfg);
            assert!(capped.was_truncated && capped.content.chars().count() <= cfg.limit_for(tool));
            serde_json::from_str::<serde_json::Value>(&capped.content).expect("the envelope is still JSON");
            let shown = crate::context_compression::wire_tool_output(&capped.content, tool, false);
            assert!(shown.contains("\nStep 1: do what") && shown.contains("Step 1500: do what"), "{tool}: head and tail stay");
            let note = shown
                .lines()
                .find(|line| line.contains("shortened"))
                .unwrap_or_else(|| panic!("{tool}: one line says what is missing"));
            let (first, last) = note
                .split_once("lines ")
                .and_then(|(_, rest)| rest.split_once(" of "))
                .and_then(|(lines, _)| lines.split_once('-'))
                .unwrap_or_else(|| panic!("{tool}: the note says which lines are missing: {note}"));
            assert!(
                note.contains(&format!("`Skill` with skill=big-skill#L{first}-L{last} hands them back")),
                "{tool}: the call names those lines in the skill's name: {note}"
            );
            assert!(!note.contains("offset=") && !note.contains("limit="), "{tool}: only what the wire schema takes: {note}");
            assert!(!note.contains(path), "the call reads the skill, not its file: {note}");
        }
    }

    /// The lines a shortened skill keeps are the body's own, to the char: a
    /// `\r` stays, and a last line with no end gets none (t-116290). Put back
    /// together with what the call it names hands back, they are the skill.
    #[test]
    fn a_shortened_skill_keeps_its_lines_as_they_are_written() {
        let shortened = shortened_skill_body("one\r\ntwo\r\nthree\r\nfour", 12, "x");
        assert_eq!(
            shortened,
            "[zo] skill shortened to fit the result: lines 2-3 of 4 are not shown — \
             `Skill` with skill=x#L2-L3 hands them back\none\r\n⟨lines 2-3 not shown⟩\nfour"
        );
    }
}
