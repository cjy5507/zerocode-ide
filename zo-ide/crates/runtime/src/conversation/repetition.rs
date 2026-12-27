//! What repeats in a turn: how often the same call was made, the lines a read
//! shows again, a refusal or a skill's text told twice, and reads asked one at
//! a time.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use zerocode_core::agent_browser::BROWSER_CLI;

use crate::session::ContentBlock;

use super::step_effort::{BASH_TOOL, COMPUTER_TOOL};
use super::{
    is_concurrency_safe, is_edit_or_write_tool, ApiClient, ConversationRuntime, ToolExecutor,
};

/// How often a turn has made the same (normalized) call when the call counts
/// as repeated. A per-turn tally — not a rolling window — so fan-out width
/// cannot starve it: the old 6-deep window could never reach 3 when each turn
/// round issued 4+ distinct calls (a `git diff` plus several reads).
pub(super) const TOOL_REPETITION_THRESHOLD: usize = 3;

/// How many single-read batches in a row draw the one nudge of a turn.
/// Three: two could be a read that decided the next; three one at a time is
/// a habit, and the third result is where the model reads the reminder.
pub(crate) const SERIAL_READS_NUDGE_AT: u8 = 3;

/// The nudge itself — one sentence, once a turn, on the tool result.
pub(crate) const SERIAL_READS_NUDGE: &str = "<system-reminder>The last three tool batches each carried a single read-only call. Reads, searches and lookups whose inputs do not depend on one another belong in ONE message so they run at once — batch the next ones.</system-reminder>";

/// Stable fingerprint of a `(tool_name, input)` pair. Uses `DefaultHasher`
/// (fixed-seed, deterministic within a process — the same choice `prompt.rs`
/// makes) so a re-issued identical call hashes equal. A delimiter byte keeps
/// `("ab","c")` distinct from `("a","bc")`.
pub(super) fn fingerprint_tool_call(tool_name: &str, input: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    tool_name.hash(&mut hasher);
    0xFFu8.hash(&mut hasher);
    normalized_fingerprint_input(tool_name, input).hash(&mut hasher);
    hasher.finish()
}

/// Tools whose JSON object input should be key-order normalized for repetition
/// detection. These tools often come from model-emitted JSON, so semantically
/// identical calls may differ only by key order. Keep `offset`/`limit` intact:
/// adjacent or later windows over the same file/artifact are real exploration
/// progress, and collapsing them makes normal source reading look like a
/// no-progress loop.
fn tool_normalizes_json_input(tool_name: &str) -> bool {
    matches!(tool_name, "read_file" | "retrieve_output")
}

/// Canonicalize a tool input before fingerprinting. For selected JSON-object
/// tools, sort keys so equivalent inputs hash together while preserving paging
/// fields (`offset`/`limit`) so different line windows remain distinct. Every
/// other tool — and any input that is not a JSON object — hashes verbatim.
fn normalized_fingerprint_input<'a>(tool_name: &str, input: &'a str) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    if !tool_normalizes_json_input(tool_name) {
        return Cow::Borrowed(input);
    }
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(input) else {
        return Cow::Borrowed(input);
    };
    let sorted: std::collections::BTreeMap<String, serde_json::Value> = map.into_iter().collect();
    serde_json::to_string(&sorted).map_or(Cow::Borrowed(input), Cow::Owned)
}

/// The lines a `read_file` result shows, counted from 0; `None` when it is not
/// a read's own result, or lost its middle to the size cap: the note on such a
/// result sends the model back for the part it was not shown.
fn lines_shown(output: &str) -> Option<Range<usize>> {
    // What a hook said may follow the result's own JSON.
    let mut results = serde_json::Deserializer::from_str(output).into_iter::<crate::file_ops::ReadFileOutput>();
    let file = results.next()?.ok()?.file;
    let start = file.start_line.saturating_sub(1);
    (!file.content_truncated).then(|| start..start.saturating_add(file.num_lines))
}

/// The file a tool call targets, for the tools that name one.
///
/// `path` is the shared key across this codebase's file tools (`read_file`,
/// `edit_file`, `write_file`, …), which is what lets one extractor serve both the
/// read index and the mutation lookup. `None` for a tool that names no file — the
/// caller then falls back to the unscoped behaviour rather than guessing.
fn tool_path(input: &str) -> Option<String> {
    let serde_json::Value::Object(map) = serde_json::from_str::<serde_json::Value>(input).ok()?
    else {
        return None;
    };
    let path = map.get("path")?.as_str()?;
    (!path.is_empty()).then(|| path.to_string())
}

/// Add `range` to `ranges`, joined with those it overlaps or touches.
pub(super) fn add_range(ranges: &mut Vec<Range<usize>>, range: Range<usize>) {
    ranges.push(range);
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges.drain(..) {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    *ranges = merged;
}

fn redundant_read_file_advisory(path: &str) -> String {
    let read = core_types::tool_names::CoreTool::Read.wire();
    format!(
        "<system-reminder>This `{read}` window for `{path}` is already covered by lines read earlier in this turn. Re-reading covered ranges repeats tokens without adding new source context. Use the previous result, read a new range, or switch tools if you need different evidence.</system-reminder>"
    )
}

/// Increment and return this turn's running count for fingerprint `fp`. A
/// per-turn tally (reset at turn start), not a rolling window, so it is immune
/// to fan-out width: a `read_file` re-read inside a 9-call batch still adds one
/// hit per turn round, so a no-progress loop crosses
/// [`TOOL_REPETITION_THRESHOLD`] no matter how many distinct calls separate the
/// repeats.
pub(super) fn record_tool_fingerprint(counts: &mut HashMap<u64, usize>, fp: u64) -> usize {
    let count = counts.entry(fp).or_insert(0);
    *count += 1;
    *count
}

/// Whether a call asks something new although its words are the same: advice is
/// about the work done since, and a look at a window or a page shows what is
/// there now. Its words do not say that it repeats, so it is not counted.
fn asks_anew(tool_name: &str, input: &str) -> bool {
    tool_name == core_types::tool_names::ADVISOR
        || tool_name == COMPUTER_TOOL
        || (tool_name == BASH_TOOL && input.contains(BROWSER_CLI))
}

impl<C, T> ConversationRuntime<C, T>
where
    C: ApiClient,
    T: ToolExecutor,
{
    /// Count a finished call under the tool that ran, the one a wrapper carried
    /// included, and tell a read that showed only lines this turn already has.
    ///
    /// A SUCCESSFUL edit forgives first: the calls it makes worth asking again
    /// start anew. Scoped to the file that was written, or a long editing
    /// session, which is a stream of successful edits, would count nothing: 641
    /// reads with the same input across this repository's twelve longest
    /// sessions, one test file read 404 times, were never seen while every edit
    /// cleared them all. An edit whose path cannot be parsed forgives
    /// everything. A FAILED edit changed no file and forgives nothing.
    pub(super) fn note_finished_call(
        &mut self,
        output: &mut String,
        tool_name: &str,
        input: &str,
        is_error: bool,
    ) {
        let carried = crate::permissions::carried_call(tool_name, input);
        let (tool_name, input) = carried
            .as_ref()
            .map_or((tool_name, input), |(name, input)| (name.as_str(), input.as_str()));
        if asks_anew(tool_name, input) {
            return;
        }
        let fp = fingerprint_tool_call(tool_name, input);
        let is_mutation = is_edit_or_write_tool(tool_name);
        if is_mutation && !is_error {
            match tool_path(input) {
                Some(path) => self.forgive_repetition_for_path(&path, fp),
                None => self.forgive_all_repetition(),
            }
        }
        let count = record_tool_fingerprint(&mut self.tool_fingerprint_counts, fp);
        if !is_mutation {
            self.index_read_fingerprint(input, fp);
        }
        if tool_name == "read_file" && !is_error {
            if let Some(note) = self.note_lines_read(input, output, count > 1) {
                output.push_str("\n\n");
                output.push_str(&note);
            }
        }
    }

    /// Index a non-mutating call under the file it touched, so a later
    /// successful edit to that file can forgive exactly these fingerprints and
    /// no others. A call that names no file — a command, a search — is indexed
    /// as pathless: any successful edit forgives it, because running it again
    /// after the edit is how the model checks its work.
    fn index_read_fingerprint(&mut self, input: &str, fp: u64) {
        match tool_path(input) {
            Some(path) => {
                self.read_fingerprints_by_path
                    .entry(path)
                    .or_default()
                    .insert(fp);
            }
            None => {
                self.pathless_fingerprints.insert(fp);
            }
        }
    }

    /// Drop the repetition state that belongs to `path` (plus the mutation's own
    /// fingerprint) and to every call that names no path, leaving every other
    /// path's tally intact. The pathless calls go because the file just changed
    /// under them: the same test command, the same grep, is a re-check now.
    fn forgive_repetition_for_path(&mut self, path: &str, mutation_fp: u64) {
        let mut fingerprints = self
            .read_fingerprints_by_path
            .remove(path)
            .unwrap_or_default();
        fingerprints.insert(mutation_fp);
        fingerprints.extend(self.pathless_fingerprints.drain());
        for fp in &fingerprints {
            self.tool_fingerprint_counts.remove(fp);
        }
        self.read_file_ranges_by_path.remove(path);
        self.read_file_redundant_advised_paths.remove(path);
    }

    /// The pre-scoping behaviour, kept for a mutation whose target path is not
    /// recoverable from its input.
    fn forgive_all_repetition(&mut self) {
        self.tool_fingerprint_counts.clear();
        self.pathless_fingerprints.clear();
        self.read_file_ranges_by_path.clear();
        self.read_file_redundant_advised_paths.clear();
        self.read_fingerprints_by_path.clear();
    }

    /// Record the lines a read showed. `Some` note the first time in a turn a
    /// read of the file shows only lines earlier reads did, unless this very
    /// call was made before (`again`).
    fn note_lines_read(&mut self, input: &str, output: &str, again: bool) -> Option<String> {
        let path = tool_path(input)?;
        let lines = lines_shown(output)?;
        let shown = self.read_file_ranges_by_path.entry(path.clone()).or_default();
        let covered = shown.iter().any(|read| read.start <= lines.start && lines.end <= read.end);
        add_range(shown, lines);
        (covered && !again && self.read_file_redundant_advised_paths.insert(path.clone()))
            .then(|| redundant_read_file_advisory(&path))
    }

    /// True when some tool call has repeated (same normalized fingerprint) at
    /// least [`TOOL_REPETITION_THRESHOLD`] times this turn. Gates the
    /// microcompact thrash-escape so it distinguishes a genuine re-read loop
    /// (a repeat is present) from a wide but progressing multi-file read (many
    /// distinct calls, no repeat), which would otherwise trip a premature full
    /// compaction just for trimming a few rounds.
    pub(super) fn has_repeated_tool_call(&self) -> bool {
        self.tool_fingerprint_counts
            .values()
            .any(|&count| count >= TOOL_REPETITION_THRESHOLD)
    }

    /// Fold repeated same-class permission denials within one turn: the first
    /// denial of a (tool, audit-class) pair keeps its full reason and
    /// remediation, every later one collapses to a single line. The class is
    /// the "Permission audit: …" sentence, which is identical across
    /// *different* inputs denied by the same mode — exactly the case the
    /// per-input fingerprint guard cannot see. Mode denials are
    /// deterministic, so repeating the full audit wall only bloats the
    /// transcript and goads the model into re-litigating the mode.
    pub(super) fn fold_repeated_mode_denial(&mut self, tool_name: &str, body: String) -> String {
        let Some(class) = super::denial_audit_class(&body).map(str::to_owned) else {
            return body;
        };
        let count = self
            .mode_denial_counts
            .entry((tool_name.to_owned(), class.clone()))
            .and_modify(|count| *count += 1)
            .or_insert(1);
        if *count <= 1 {
            return body;
        }
        // A refusal no mode change lifts keeps naming its cause on a repeat:
        // the architect PLAN/VERIFY phase's, whatever the session's mode and
        // in a held turn too (t-132606), or an unattended run's hold
        // (t-117004). The phase comes first, as in the refusal's own words.
        let lifts_nothing = crate::permissions::PhaseRefusal::named_in(&body)
            .map(crate::permissions::PhaseRefusal::on_repeat)
            .or_else(|| {
                crate::permissions::ReadOnlyHold::named_in(&body)
                    .map(crate::permissions::ReadOnlyHold::on_repeat)
            });
        if let Some(on_repeat) = lifts_nothing {
            format!(
                "denied — same permission class as an earlier `{shown}` denial this turn \
                 (occurrence #{count}; {class}). This denial is deterministic: do not retry \
                 the class. {on_repeat}",
                shown = core_types::tool_names::wire_tool_name(tool_name),
            )
        } else {
            format!(
                "denied — same permission class as an earlier `{shown}` denial this turn \
                 (occurrence #{count}; {class}). This denial is deterministic: do not retry \
                 the class; continue with tools allowed in the current mode or ask the user \
                 to change it.",
                shown = core_types::tool_names::wire_tool_name(tool_name),
            )
        }
    }

    /// Fold a skill loaded again while its text still stands in this
    /// conversation: the first load keeps the whole `SKILL.md`, a later one
    /// is the one line that says the text stands above and names the call
    /// that hands it back ([`crate::skill_repeat`]). A load whose earlier
    /// copy the trim cleared or a compaction took is left whole. Any other
    /// tool's result is not looked at.
    pub(super) fn fold_repeated_skill_text(&self, tool_name: &str, output: String) -> String {
        if tool_name != crate::tool_output_truncation::SKILL_TOOL {
            return output;
        }
        crate::skill_repeat::fold_repeated_skill(&self.session.messages, output)
    }

    /// The model-facing result of a call with what repeats in it folded, on
    /// both roads: a refusal of a class already refused this turn
    /// ([`Self::fold_repeated_mode_denial`]), an answer that is a skill
    /// whose text already stands above ([`Self::fold_repeated_skill_text`]).
    pub(super) fn fold_repeats(&mut self, tool_name: &str, output: String, is_error: bool) -> String {
        if is_error {
            self.fold_repeated_mode_denial(tool_name, output)
        } else {
            self.fold_repeated_skill_text(tool_name, output)
        }
    }

    /// After a tool batch: count a batch that was exactly one read-only call,
    /// and at [`SERIAL_READS_NUDGE_AT`] in a row append [`SERIAL_READS_NUDGE`]
    /// to the batch's result message — once per turn. A batch of two or more
    /// calls, or one that wrote something, ends the run: the model did what
    /// the rubric asks, or had a reason to go one at a time.
    pub(super) fn nudge_serial_reads_after_batch(&mut self) {
        let single_read = self
            .session
            .messages
            .iter()
            .rev()
            .find(|message| message.role == crate::session::MessageRole::Assistant)
            .is_some_and(|message| {
                let mut uses = message.blocks.iter().filter_map(|block| match block {
                    ContentBlock::ToolUse { name, .. } => Some(name.as_str()),
                    _ => None,
                });
                matches!((uses.next(), uses.next()), (Some(name), None) if is_concurrency_safe(name))
            });
        if !single_read {
            self.serial_read_batches = 0;
            return;
        }
        self.serial_read_batches = self.serial_read_batches.saturating_add(1);
        if self.serial_reads_nudged || self.serial_read_batches < SERIAL_READS_NUDGE_AT {
            return;
        }
        let messages = Arc::make_mut(&mut self.session.messages);
        let Some(last) = messages
            .last_mut()
            .filter(|message| message.role == crate::session::MessageRole::Tool)
        else {
            return;
        };
        last.blocks.push(ContentBlock::Text {
            text: SERIAL_READS_NUDGE.to_string(),
        });
        self.serial_reads_nudged = true;
        self.publish_folded_tail();
    }
}

#[cfg(test)]
mod lines_shown_tests {
    use super::{add_range, lines_shown};

    /// What a read covers is what its result shows: not the lines past the
    /// default cap of a read that named no limit, and nothing of a result
    /// whose middle was cut out.
    #[test]
    fn a_read_covers_the_lines_its_result_shows() {
        let result = |start: usize, lines: usize, cut: bool| {
            serde_json::json!({"type": "text", "file": {
                "filePath": "/w/x.rs", "content": "", "numLines": lines, "startLine": start,
                "totalLines": 5000, "contentTruncated": cut,
            }})
            .to_string()
        };
        assert_eq!(lines_shown(&result(1, 2000, false)), Some(0..2000));
        assert_eq!(lines_shown(&(result(101, 50, false) + "\n\na hook's words")), Some(100..150));
        assert_eq!(lines_shown(&result(1, 2000, true)), None);
        assert_eq!(lines_shown("not a read's result"), None);
    }

    #[test]
    fn ranges_that_overlap_or_touch_are_one() {
        let mut ranges = Vec::new();
        for range in [10..20, 40..50, 20..30, 45..60, 0..5] {
            add_range(&mut ranges, range);
        }
        assert_eq!(ranges, [0..5, 10..30, 40..60]);
    }
}
