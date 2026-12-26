//! Tool execution pipeline.
//!
//! Three layers of indirection collapse into one entry point:
//!
//! ```text
//! execute_tool / GlobalToolRegistry::execute
//!     └── execute_tool_result_with_context
//!             ├── dispatch_tool_inner           (per-family fan-out)
//!             ├── maybe_enrich_file_tool_result (auto-format)
//!             └── runtime::truncate_tool_output (per-tool size cap)
//! ```
//!
//! Helpers shared by every `*_tools.rs` submodule (`from_value`,
//! `to_pretty_json`, `maybe_enforce_permission_check`) live here too so the
//! root namespace stays uncluttered.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use runtime::{
    auto_format::{self, FormatOutcome},
    context_compression::{compress_tool_output, compression_enabled, folds_a_test_log},
    permission_enforcer::{EnforcementResult, PermissionEnforcer},
    truncate_tool_output, TruncationConfig,
};
use runtime::ToolExecutionResult;
use serde::Deserialize;
use serde_json::Value;

use crate::aliases::canonical_tool_name;
use crate::context::{disabled_tool_error, ToolContext};
use crate::error::ToolError;
use crate::{
    artifact_tools, bash_tools, computer_tools, cron_tools, file_tools, image_tools, misc_tools,
    plan_mode_v2, task_tools, web_tools, workflow_tools, worktree_tools,
};

type BuiltinDispatcher = fn(
    &ToolContext,
    Option<&PermissionEnforcer>,
    &str,
    &Value,
) -> Option<Result<String, ToolError>>;

const BUILTIN_DISPATCHERS: &[BuiltinDispatcher] = &[
    file_tools::dispatch,
    image_tools::dispatch,
    artifact_tools::dispatch,
    web_tools::dispatch,
    task_tools::dispatch,
    cron_tools::dispatch,
    misc_tools::dispatch,
    dispatch_worktree_family,
    dispatch_plan_mode_v2_family,
    dispatch_workflow_family,
];

/// Check permission before executing a tool. Returns Err with denial reason if blocked.
pub fn enforce_permission_check(
    enforcer: &PermissionEnforcer,
    tool_name: &str,
    input: &Value,
) -> Result<(), ToolError> {
    // Command-intent gate first for the bash tool: a command the shared
    // `bash_validation` pipeline forbids under the active mode (a write or
    // `sed -i` under read-only) fails here with its command-specific reason
    // instead of the generic mode-ladder denial below. Ordering is safe —
    // both gates must pass before execution, and deny rules still apply in
    // the generic gate.
    if tool_name == "bash" {
        if let Some(command) = input.get("command").and_then(Value::as_str) {
            if let EnforcementResult::Denied {
                active_mode,
                required_mode,
                reason,
                ..
            } = enforcer.check_bash(command)
            {
                return Err(ToolError::PermissionDenied {
                    tool: tool_name.to_owned(),
                    reason: permission_denial_reason(reason, &active_mode, &required_mode),
                });
            }
        }
    }

    let input_str = serde_json::to_string(input).unwrap_or_default();
    if let EnforcementResult::Denied {
        active_mode,
        required_mode,
        reason,
        ..
    } = enforcer.check(tool_name, &input_str)
    {
        return Err(ToolError::PermissionDenied {
            tool: tool_name.to_owned(),
            reason: permission_denial_reason(reason, &active_mode, &required_mode),
        });
    }

    Ok(())
}

fn permission_denial_reason(reason: String, active_mode: &str, required_mode: &str) -> String {
    if reason.contains("Permission audit:") {
        return reason;
    }

    format!(
        "{reason}. Permission audit: active mode is {active_mode}; required mode is {required_mode}. \
         This denial is mode-based and deterministic — the identical call will be denied again, \
         so do not retry it. Continue with tools allowed under {active_mode} mode, or ask the \
         user to escalate (TUI: `/permissions {required_mode}`, or restart with \
         `--permission-mode {required_mode}`)."
    )
}

/// Execute a tool using an externally-provided context. Prefer `GlobalToolRegistry::execute`.
pub fn execute_tool(ctx: &ToolContext, name: &str, input: &Value) -> Result<String, ToolError> {
    execute_tool_with_context_and_artifact_dir(ctx, None, name, input, None)
}

/// Global default truncation config used for all tool dispatch results.
pub(crate) fn global_truncation_config() -> &'static TruncationConfig {
    static CONFIG: OnceLock<TruncationConfig> = OnceLock::new();
    CONFIG.get_or_init(TruncationConfig::default)
}

/// Hard ceiling on a tool FAILURE's message.
///
/// Successful output is capped here and its full bytes sealed as an artifact,
/// but a failure returns before that seam, and the historical wire compression
/// passes errors through verbatim on purpose so the model keeps reading the
/// real diagnosis (`runtime::context_compression::wire_tool_output`). Together
/// that left the one tool output with no upper bound anywhere: an MCP or plugin
/// failure carrying a response body, a stack dump, or a diagnostics blob stayed
/// in the transcript at full size until a full compaction round evicted it.
///
/// Smaller than the 30,000-char success cap on purpose. Output is the payload a
/// tool was called for; an error is diagnosis, and what diagnoses is the head
/// (what was attempted) and the tail (what actually went wrong) — which is
/// exactly what survives below.
const MAX_TOOL_ERROR_CHARS: usize = 4_000;

/// Cap an over-long tool error, keeping its head and tail and pointing at the
/// full text in the artifact store.
///
/// Only the variants that carry free-form text are bounded, and only when they
/// are actually over the cap — everything else is returned untouched, same
/// variant, same bytes, so every caller matching on the variant is
/// unaffected. Arbitrary strings reach
/// `ToolError` through `Execution` (see the `From<String>` impl in
/// `crate::error`), which is why `Io`/`Json` are left alone: their `Display` is
/// bounded by the OS and serde messages, not by tool output.
#[must_use]
pub fn bound_tool_error(error: ToolError, artifact_dir: Option<&Path>) -> ToolError {
    match error {
        ToolError::Execution(text) => ToolError::Execution(bound_tool_error_text(text, artifact_dir)),
        ToolError::InvalidInput(text) => {
            ToolError::InvalidInput(bound_tool_error_text(text, artifact_dir))
        }
        ToolError::PermissionDenied { tool, reason } => ToolError::PermissionDenied {
            tool,
            reason: bound_tool_error_text(reason, artifact_dir),
        },
        // The name comes from the model, so it is provider-controlled and free
        // to be enormous.
        ToolError::NotFound(text) => ToolError::NotFound(bound_tool_error_text(text, artifact_dir)),
        other => other,
    }
}

/// Cap a bare error string the same way [`bound_tool_error`] caps a `ToolError`.
///
/// Public because the choke point is not one type: the plugin branch of
/// [`crate::registry::GlobalToolRegistry`] and the main session's MCP path build
/// their failures without ever entering `dispatch_tool_inner`, and the MCP one
/// carries a different `ToolError` type entirely (`runtime::ToolError`). Those
/// two are where the biggest errors actually come from — an MCP server's
/// JSON-RPC `error.message` and a plugin's stderr — so they need the same cap
/// applied at their own return sites.
#[must_use]
pub fn bound_tool_error_text(text: String, artifact_dir: Option<&Path>) -> String {
    let total = text.chars().count();
    if total <= MAX_TOOL_ERROR_CHARS {
        return text;
    }
    // Store before cutting: the notice below is only worth emitting if the full
    // text actually persisted, and a store failure must not advertise an id
    // that cannot be resolved.
    let notice = crate::artifacts::keep_cut_output(artifact_dir, &text)
        .map(|sha256| format!("\n{}", recovery_notice(&sha256)))
        .unwrap_or_default();
    // The cap is a ceiling on the WHOLE replacement, not just on the surviving
    // slices, so the marker and the recovery notice come out of the same budget
    // rather than being added on top of it.
    let marker = format!("\n[… {total} characters of this error omitted …]\n");
    let overhead = marker.chars().count() + notice.chars().count();
    let budget = MAX_TOOL_ERROR_CHARS.saturating_sub(overhead);
    // Two thirds head, one third tail. A failure names what it was doing first
    // and why it failed last, and the tail is where a cause chain or a panic
    // message lands, so neither end can be dropped.
    let head_len = budget * 2 / 3;
    let tail_len = budget - head_len;
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text.chars().skip(total - tail_len).collect();
    let omitted = total - head_len - tail_len;
    format!("{head}\n[… {omitted} characters of this error omitted …]\n{tail}{notice}")
}

/// Cap a SUCCESSFUL tool output produced outside `dispatch_tool_inner`, the
/// same way `finish_successful_tool_output` caps one produced inside it.
///
/// The counterpart of [`bound_tool_error_text`], and public for the same
/// reason: the main session's MCP path builds its results in
/// `zo_ide::session::mcp_runtime` and never enters this seam, so the ceiling has
/// to be applied at that return site or not at all. It was not — r24a measured
/// MCP success results at up to 5,049,795 chars against a 30,000-char global cap
/// that every dispatched tool respects, and unlike `read_file` an MCP result has
/// no wire-compression seam either, so an over-cap one rides every later request
/// of the session at full size (`docs/analysis/tool-caps-r27.md` §2).
///
/// Deliberately routed through the same [`TruncationConfig`] as dispatch rather
/// than a second constant: one place decides what 30,000 means. Text already
/// under the cap passes through unchanged, so this costs nothing on the
/// overwhelming majority (96.6% of this corpus's MCP results).
#[must_use]
pub fn bound_tool_output_text(
    text: String,
    tool_name: &str,
    artifact_dir: Option<&Path>,
) -> String {
    let truncated = truncate_tool_output(&text, tool_name, global_truncation_config());
    if !truncated.was_truncated {
        return text;
    }
    // Store before advertising: a notice naming a sha that cannot be resolved is
    // worse than no notice (same rule as `bound_tool_error_text`).
    let mut content = truncated.content;
    if let Some(sha256) = crate::artifacts::keep_cut_output(artifact_dir, &text) {
        content.push('\n');
        content.push_str(&recovery_notice(&sha256));
    }
    content
}

pub(crate) fn execute_tool_result_with_context(
    ctx: &ToolContext,
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
) -> Result<ToolExecutionResult, ToolError> {
    execute_tool_result_with_context_and_artifact_dir(ctx, enforcer, name, input, None)
}

fn execute_tool_with_context_and_artifact_dir(
    ctx: &ToolContext,
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
    artifact_dir: Option<&Path>,
) -> Result<String, ToolError> {
    execute_tool_result_with_context_and_artifact_dir(ctx, enforcer, name, input, artifact_dir)
        .map(|result| result.text)
}

fn execute_tool_result_with_context_and_artifact_dir(
    ctx: &ToolContext,
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
    artifact_dir: Option<&Path>,
) -> Result<ToolExecutionResult, ToolError> {
    execute_tool_result_with_output_policy(ctx, enforcer, name, input, artifact_dir, false)
}

pub(crate) fn execute_workflow_for_host(
    ctx: &ToolContext, enforcer: Option<&PermissionEnforcer>, input: &Value,
) -> Result<ToolExecutionResult, ToolError> {
    execute_tool_result_with_output_policy(ctx, enforcer, "Workflow", input, None, true)
}

fn execute_tool_result_with_output_policy(
    ctx: &ToolContext,
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
    artifact_dir: Option<&Path>,
    host_raw: bool,
) -> Result<ToolExecutionResult, ToolError> {
    let canonical = canonical_tool_name(name);
    let canonical_ref = canonical.as_str();
    let spec = crate::mvp_tool_specs()
        .iter()
        .find(|spec| spec.name == canonical_ref);
    // A core tool's call arrives in whatever spelling the model, a hook or a
    // saved session used (`file_path`, `cmd`); the one table brings it to the
    // handler's own fields first (`core_types::tool_names`, t-96186). Then a
    // deferred tool's schema, which never reached the provider, puts back the
    // boolean or integer a string arrived as. Both happen before anything reads
    // the input — the policy check included, so the enforcer judges the call
    // that runs (`schema_scalars`, t-68770).
    let respelled = core_types::tool_names::input_from_wire(canonical_ref, input);
    let input = respelled.as_ref().unwrap_or(input);
    let restored = spec
        .and_then(|spec| crate::schema_scalars::restore_declared_scalars(&spec.input_schema, input));
    let input = restored.as_ref().unwrap_or(input);
    if ctx.is_tool_disabled(canonical_ref) {
        return Err(disabled_tool_error(canonical_ref));
    }
    // The pictures a call stages go back with its own result. One store for
    // every call gave all the pictures of a wave to the result read first.
    let mut own = ctx.clone();
    own.image_sink = std::sync::Arc::default();
    let ctx = &own;
    let raw = match spec.and_then(|spec| wrong_shape(spec, input)) {
        Some(error) => Err(error),
        None => dispatch_tool_inner(ctx, enforcer, canonical_ref, input)
            .map_err(|error| with_the_shape_it_takes(spec, input, error)),
    }
    .map_err(|error| bound_tool_error(error, artifact_dir))?;

    if host_raw {
        return Ok(raw);
    }

    let text = finish_successful_tool_output(ctx, canonical_ref, input, raw.text, artifact_dir);
    let mut images = raw.images;
    images.append(&mut ctx.image_sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    Ok(ToolExecutionResult { text, surface: raw.surface, images })
}

pub(crate) fn finish_successful_tool_output(
    ctx: &ToolContext,
    canonical_ref: &str,
    input: &Value,
    raw: String,
    artifact_dir: Option<&Path>,
) -> String {
    let enriched = maybe_enrich_file_tool_result(ctx, canonical_ref, input, raw);
    let shell_run = shell_run(canonical_ref, &enriched);
    // A shell read the read tool answered is that tool's result, and was
    // shortened as one (`run_bash_as_dedicated_read`). What it left out is read
    // again, as after any read that was cut.
    if shell_run.as_ref().is_some_and(is_a_dedicated_read) {
        return enriched;
    }

    // The model-facing view first: a result the model reads as text is
    // measured on that text, not on the JSON that carries it.
    let compressed = compress_tool_output(
        &enriched,
        canonical_ref,
        ctx.workspace_root.as_deref().or(ctx.cwd.as_deref()),
    );
    let limit = global_truncation_config().limit_for(canonical_ref);
    let text = (compressed.was_compressed && is_read_as_text(canonical_ref)).then_some(compressed.content.as_str());
    // A run is measured on its text too. Past the cap it is cut from its
    // envelope, which still tells its two streams apart.
    let measured = text.or_else(|| {
        shell_run.as_ref().is_some_and(holds_all_it_printed).then_some(compressed.content.as_str())
    });
    // With the wire's own pass switched off the envelope would go out as it
    // is, however long: the view is stored instead.
    if compression_enabled() && measured.is_some_and(|text| text.chars().count() <= limit) {
        // A long test log fits because its fold is short, and the fold leaves
        // lines out: the log is kept, and the model told where.
        let kept = shell_run
            .as_ref()
            .filter(|run| enriched.chars().count() > limit && folds_a_test_log(run))
            .and_then(runtime::BashCommandOutput::printed)
            .and_then(|log| crate::artifacts::keep_cut_output(artifact_dir, &log));
        return match kept {
            Some(sha256) => embed_recovery_notice(enriched, &recovery_notice(&sha256)),
            None => enriched,
        };
    }
    let truncated = truncate_tool_output(text.unwrap_or(&enriched), canonical_ref, global_truncation_config());
    // A read that was cut is read again, as its note says: the file is there,
    // and its lines have one count. A copy kept here would start at the line
    // the read started at, and count that one as its first. An answer of
    // `retrieve_tool_output` is asked for again too: what it reads is kept, and
    // a copy of the answer would count its header as line 1.
    if !truncated.was_truncated || matches!(canonical_ref, crate::file_tools::READ_FILE_TOOL_NAME | "retrieve_tool_output") {
        return truncated.content;
    }

    // A bash run past its in-memory cap points at the spill holding every
    // byte; that — not the capped envelope — is what is kept and what the
    // fold reads, so the middle the cap dropped is neither lost to
    // `retrieve_tool_output` nor invisible to the digester.
    let raw_spill = shell_run.as_ref().and_then(|run| run.raw_output_path.as_deref()).and_then(read_spill);
    let whole = raw_spill.as_deref().map_or_else(
        || uncut_text(canonical_ref, &enriched, text, shell_run.as_ref()),
        Cow::Borrowed,
    );
    // r41: an over-cap result of a line-stream tool is folded by the provider's
    // fast model into the lines that matter, checked verbatim against the
    // source, instead of the blind head+tail cut. The plain-text view is what
    // the digester reads, and `None` keeps the cut exactly as it was.
    let content = crate::tool_digest::digest_over_cap(
        ctx,
        canonical_ref,
        input,
        raw_spill.as_deref().unwrap_or(&compressed.content),
        limit,
    )
    .map_or(truncated.content, |folded| under_the_first_line(folded, shell_run.as_ref()));
    // CCR retrieve half: tell the model how to get the cut bytes back, unless
    // they could not be kept — a store failure must not advertise an id that
    // cannot be resolved.
    match crate::artifacts::keep_cut_output(artifact_dir, &whole) {
        // `embed_recovery_notice` splices the notice into a JSON object and
        // falls back to appending it otherwise, so one call covers both
        // shapes: an over-cap skill keeps its envelope (its `prompt` field is
        // what was cut), and raw text after that envelope would hand the model
        // — and the wire seam's re-parse — invalid JSON. Every non-JSON result
        // takes the fallback.
        Some(sha256) => embed_recovery_notice(content, &recovery_notice(&sha256)),
        None => content,
    }
}

/// The tools whose result the model reads as text made from the envelope: a
/// write or an edit as its diff, a search as its rows under each file's name.
/// The cap is measured on that text, and what is over it is cut from the text
/// (t-115139 Z3).
///
/// Measured and cut as JSON, an envelope over the cap lost its shape in the
/// middle and the wire could not read it: a 264-line file written once came
/// back to the model twice — 30,187 chars where a smaller write gets one line
/// — and 240 searches in nine days were cut or folded though the rows of 197
/// of them fit (2026-12-23).
fn is_read_as_text(canonical_ref: &str) -> bool {
    use core_types::tool_names::CoreTool;
    CoreTool::of(canonical_ref).is_some_and(|tool| !matches!(tool, CoreTool::Read | CoreTool::Bash))
}

/// The whole of a result as lines `retrieve_tool_output` can give by number:
/// what a run or a background task printed, a search's rows. In the JSON that
/// carries them each is one string on one line, and a call that named lines got
/// all of the JSON: 64 of the 163 such calls in the 30 days to 2026-12-24.
fn uncut_text<'a>(
    canonical_ref: &str,
    enriched: &'a str,
    text: Option<&'a str>,
    run: Option<&runtime::BashCommandOutput>,
) -> Cow<'a, str> {
    text.map(Cow::Borrowed)
        .or_else(|| run.and_then(runtime::BashCommandOutput::printed).map(Cow::Owned))
        .or_else(|| task_log(canonical_ref, enriched).map(Cow::Owned))
        .unwrap_or(Cow::Borrowed(enriched))
}

/// What a background task printed, out of a `TaskOutput` result; `None` for
/// every other tool.
fn task_log(canonical_ref: &str, enriched: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct TaskResult {
        output: String,
    }
    (canonical_ref == "TaskOutput")
        .then(|| serde_json::from_str::<TaskResult>(enriched).ok())
        .flatten()
        .map(|task| task.output)
}

/// Whether a run's result holds all it printed, so its text is measured as
/// the model reads it: not the JSON around it, where a line break and a quote
/// are two characters each. 921 runs in the 14 days to 2026-12-24 were cut
/// though their text fit, and 321 of them went to the fast model first.
///
/// Not a run whose middle only its spill holds.
fn holds_all_it_printed(run: &runtime::BashCommandOutput) -> bool {
    run.raw_output_path.is_none()
}

/// Whether the read tool answered this run. A command that prints the note of
/// one itself is held to what a run keeps in memory.
fn is_a_dedicated_read(run: &runtime::BashCommandOutput) -> bool {
    holds_all_it_printed(run) && runtime::split_dedicated_read(&run.stdout).is_some()
}

/// The run a `bash` result holds; `None` for every other tool.
fn shell_run(canonical_ref: &str, enriched: &str) -> Option<runtime::BashCommandOutput> {
    (canonical_ref == "bash").then(|| serde_json::from_str(enriched).ok()).flatten()
}

/// The whole output a spill holds; `None` for one that is already gone.
fn read_spill(path: &str) -> Option<String> {
    std::fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// A fold of a run, under the line the run's cut would have opened on: how it
/// ended, and the file holding every byte of it with the tool that reads it
/// (t-115139 Z1). The fold says how many lines it kept and neither of those:
/// a `cat` of seven files folded to one file's twelve lines left the model
/// guessing what was missing, and a test run that failed came back with no
/// word that it had.
fn under_the_first_line(folded: String, run: Option<&runtime::BashCommandOutput>) -> String {
    match run {
        Some(run) => run.first_line() + &folded,
        None => folded,
    }
}

fn recovery_notice(sha256: &str) -> String {
    format!(
        "[full output preserved — call retrieve_tool_output {{\"sha256\": \"{sha256}\"}}; \
         window large outputs with offset/limit (offset: the first line, counted from 1)]"
    )
}

fn embed_recovery_notice(content: String, notice: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(&content) {
        Ok(serde_json::Value::Object(mut map)) => {
            map.insert(
                "recoveryNotice".to_string(),
                serde_json::Value::String(notice.to_string()),
            );
            serde_json::to_string_pretty(&serde_json::Value::Object(map)).unwrap_or(content)
        }
        _ => format!("{content}\n{notice}"),
    }
}

/// Wall-clock budget for in-place auto-formatting in
/// [`maybe_enrich_file_tool_result`]. `runtime::auto_format` owns the child
/// process and kills it on timeout, so a misconfigured or wedged formatter does
/// not leak a worker thread/subprocess or stall every write/edit indefinitely.
/// 5 s is generous for any single-file format.
const AUTO_FORMAT_BUDGET_MS: u64 = 5_000;

/// Resolve the file that post-write enrichment should inspect/format.
///
/// Keep this path calculation in terms of the original tool input instead of
/// reparsing the raw JSON result: `write_file` can return large `content`, and
/// the enrichment hot path only needs the target path. The precedence mirrors
/// `file_tools`: an absolute path is already anchored; otherwise a configured
/// workspace root wins, then an execution cwd, then the historical process-cwd
/// relative path.
fn enrichment_target_path(ctx: &ToolContext, input: &serde_json::Value) -> Option<PathBuf> {
    let input_path = input.get("path").and_then(|v| v.as_str())?;
    Some(resolve_file_tool_path(ctx, Path::new(input_path)))
}

fn resolve_file_tool_path(ctx: &ToolContext, path: &Path) -> PathBuf {
    if path.is_absolute() {
        return file_tools::resolve_for_boundary_check(path);
    }

    if let Some(root) = ctx.workspace_root.as_deref() {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        return file_tools::resolve_for_boundary_check(&root.join(path));
    }

    if let Some(cwd) = ctx.cwd.as_deref() {
        return file_tools::resolve_for_boundary_check(&cwd.join(path));
    }

    file_tools::resolve_for_boundary_check(path)
}

#[derive(Default)]
struct FileEnrichment {
    notices: Vec<String>,
    reformatted: bool,
    format_restore_failed: bool,
}

fn maybe_enrich_file_tool_result(
    ctx: &ToolContext,
    tool_name: &str,
    input: &Value,
    raw_output: String,
) -> String {
    enrich_file_tool_result_with_formatter(ctx, tool_name, input, raw_output, |path| {
        auto_format::format_file_with_timeout(path, Duration::from_millis(AUTO_FORMAT_BUDGET_MS))
    })
}

fn enrich_file_tool_result_with_formatter(
    ctx: &ToolContext,
    tool_name: &str,
    input: &Value,
    raw_output: String,
    mut format_file: impl FnMut(&str) -> Option<FormatOutcome>,
) -> String {
    let paths = match tool_name {
        "write_file" | "edit_file" => enrichment_target_path(ctx, input).into_iter().collect(),
        core_types::tool_names::APPLY_PATCH => patched_file_paths(&raw_output),
        _ => return raw_output,
    };
    let mut enrichment = FileEnrichment::default();
    for path in paths {
        enrich_written_file(ctx, &path.to_string_lossy(), &mut enrichment, &mut format_file);
    }
    fold_enrichment_into_output(raw_output, &enrichment)
}

/// The files a successful `apply_patch` left on disk (`files[].filePath`,
/// deletions excluded): its own envelope says which, so no patch is re-read.
fn patched_file_paths(raw_output: &str) -> Vec<std::path::PathBuf> {
    let Some(envelope) = runtime::result_envelope(raw_output) else {
        return Vec::new();
    };
    envelope
        .get("files")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|file| file.get("kind").and_then(serde_json::Value::as_str) != Some("delete"))
        .filter_map(|file| file.get("filePath").and_then(serde_json::Value::as_str))
        .map(std::path::PathBuf::from)
        .collect()
}

/// Auto-format one file a tool just wrote.
fn enrich_written_file(
    ctx: &ToolContext,
    path: &str,
    enrichment: &mut FileEnrichment,
    format_file: impl FnOnce(&str) -> Option<FormatOutcome>,
) {
    let target = Path::new(path);
    if auto_format::formatter_for_path(target).is_some() {
        let written = std::fs::read(target);
        let refresh_observation = match format_file(path) {
            Some(FormatOutcome::Finished(result)) => {
                let changed = written.is_ok_and(|bytes| std::fs::read(target).ok() != Some(bytes));
                enrichment.reformatted |= changed;
                if changed {
                    enrichment.notices.push(format!(
                        "[auto-format] {result}: it changed the file, so the text on disk is not the text sent — {} it before you {} it",
                        core_types::tool_names::CoreTool::Read.wire(),
                        core_types::tool_names::CoreTool::Edit.wire(),
                    ));
                } else {
                    enrichment.notices.push(format!("[auto-format] {result}"));
                }
                true
            }
            Some(FormatOutcome::TimedOut { formatter, budget }) => {
                // The child group has stopped, but the formatter may have
                // already overwritten the tool's write. Restore those bytes
                // atomically and skip the write when they still match.
                let restored = written.and_then(|bytes| {
                    if std::fs::read(target).is_ok_and(|on_disk| on_disk == bytes) {
                        return Ok(());
                    }
                    runtime::file_ops::replace_file_atomic(target, &bytes)
                });
                let status = match &restored {
                    Ok(()) => "File left as sent.".to_string(),
                    Err(error) => {
                        enrichment.format_restore_failed = true;
                        file_tools::forget_file_observation(&ctx.file_reads, path);
                        format!(
                            "Could not restore the written file ({error}). {} the file before editing it.",
                            core_types::tool_names::CoreTool::Read.wire(),
                        )
                    }
                };
                enrichment.notices.push(format!(
                    "[format-timeout] {formatter} timed out after {} ms. {status}",
                    budget.as_millis(),
                ));
                restored.is_ok()
            }
            None => false,
        };
        if refresh_observation {
            // A rewrite changes the disk observation made by the write tool.
            file_tools::record_file_observation(&ctx.file_reads, path);
        }
    }
}

/// Attach file enrichment (auto-format feedback) to a tool's `raw_output`
/// without breaking JSON-shaped results.
///
/// `write_file`/`edit_file` return a JSON object whose fields the TUI
/// formatters read (`filePath`, `content`, `structuredPatch`) to render the
/// diff header and line counts. Appending the text as a raw trailer made the
/// whole string stop being valid JSON, so the renderer fell back to a plain
/// string and drew a phantom `? · +0 -0` even though the edit succeeded. When
/// the output is a JSON object we fold the feedback into a `toolFeedback`
/// field — the output stays parseable for the renderer while the model still
/// sees the formatter's text. Non-object output (e.g. an error
/// already shaped as text) falls back to the readable text trailer.
fn fold_enrichment_into_output(raw_output: String, enrichment: &FileEnrichment) -> String {
    if enrichment.notices.is_empty() {
        return raw_output;
    }
    let enrichment_text = enrichment.notices.join("\n");
    match serde_json::from_str::<serde_json::Value>(&raw_output) {
        Ok(serde_json::Value::Object(mut map)) => {
            map.insert(
                "toolFeedback".to_string(),
                Value::String(enrichment_text),
            );
            if enrichment.reformatted {
                map.insert("reformatted".to_string(), Value::Bool(true));
            }
            if enrichment.format_restore_failed {
                map.insert("formatRestoreFailed".to_string(), Value::Bool(true));
            }
            serde_json::to_string(&Value::Object(map)).unwrap_or(raw_output)
        }
        _ => format!("{raw_output}\n\n{enrichment_text}"),
    }
}

fn dispatch_tool_inner(
    ctx: &ToolContext,
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
) -> Result<ToolExecutionResult, ToolError> {
    if let Some(mcp) = ctx.mcp_passthrough() {
        if mcp.covers(name) {
            maybe_enforce_permission_check(enforcer, name, input)?;
            return mcp.dispatch(name, input).map_err(ToolError::Execution);
        }
    }

    if let Some(result) = computer_tools::dispatch_result(ctx, enforcer, name, input) {
        return result;
    }

    if let Some(result) = bash_tools::dispatch_result(ctx, enforcer, name, input) {
        return result;
    }

    for dispatch in BUILTIN_DISPATCHERS {
        if let Some(result) = dispatch(ctx, enforcer, name, input) {
            return result.map(ToolExecutionResult::from);
        }
    }
    Err(ToolError::NotFound(name.to_owned()))
}

fn dispatch_worktree_family(
    _ctx: &ToolContext,
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
) -> Option<Result<String, ToolError>> {
    dispatch_worktree(enforcer, name, input)
}

fn dispatch_plan_mode_v2_family(
    _ctx: &ToolContext,
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
) -> Option<Result<String, ToolError>> {
    dispatch_plan_mode_v2(enforcer, name, input)
}

fn dispatch_workflow_family(
    ctx: &ToolContext,
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
) -> Option<Result<String, ToolError>> {
    dispatch_workflow(
        enforcer,
        name,
        input,
        ctx.active_model().as_deref(),
        ctx.active_model_pinned(),
        ctx.helper_model(),
        ctx.turn_agent_policy().and_then(|policy| policy.user_named_model),
        &ctx.handed_on().without_a_stop(),
        ctx.session_id().as_deref(),
        ctx.registry_handle(),
        ctx.mcp_passthrough(),
        // The spawning session's mode: the enforcer's live mode where one
        // exists, else the foreground mode the TUI records on the context —
        // workflow agents are clamped to it like every other spawn.
        enforcer
            .map(PermissionEnforcer::active_mode)
            .or_else(|| ctx.session_permission_mode()),
    )
}

fn dispatch_worktree(
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
) -> Option<Result<String, ToolError>> {
    match name {
        "EnterWorktree" => Some(
            maybe_enforce_permission_check(enforcer, name, input).and_then(|()| {
                from_value::<worktree_tools::EnterWorktreeInput>(input)
                    .and_then(|input| worktree_tools::run_enter_worktree(&input))
            }),
        ),
        "ExitWorktree" => Some(
            maybe_enforce_permission_check(enforcer, name, input).and_then(|()| {
                from_value::<worktree_tools::ExitWorktreeInput>(input)
                    .and_then(|input| worktree_tools::run_exit_worktree(&input))
            }),
        ),
        _ => None,
    }
}

fn dispatch_plan_mode_v2(
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
) -> Option<Result<String, ToolError>> {
    match name {
        "ExitPlanModeV2" => Some(
            maybe_enforce_permission_check(enforcer, name, input).and_then(|()| {
                from_value::<plan_mode_v2::ExitPlanModeV2Input>(input)
                    .and_then(plan_mode_v2::run_exit_plan_mode_v2)
            }),
        ),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_workflow(
    enforcer: Option<&PermissionEnforcer>,
    name: &str,
    input: &Value,
    parent_model: Option<&str>,
    parent_model_pinned: bool,
    helper_model: Option<crate::HelperModel>,
    named_model: Option<&'static str>,
    handed_on: &crate::HandedOn,
    parent_session_id: Option<&str>,
    registry: Option<std::sync::Arc<crate::AgentRegistry>>,
    mcp_passthrough: Option<crate::registry::McpPassthrough>,
    parent_permission_mode: Option<runtime::PermissionMode>,
) -> Option<Result<String, ToolError>> {
    match name {
        // `run_workflow` parses the raw value itself (it accepts both
        // `{spec, input}` and a bare spec, and tolerates stringified JSON),
        // so the dispatcher hands the `Value` through untouched.
        "Workflow" => Some(
            maybe_enforce_permission_check(enforcer, name, input).and_then(|()| {
                workflow_tools::run_workflow(
                    input,
                    parent_model,
                    parent_model_pinned,
                    helper_model,
                    named_model,
                    handed_on,
                    parent_session_id,
                    registry,
                    mcp_passthrough,
                    enforcer,
                    parent_permission_mode,
                )
            }),
        ),
        "WorkflowValidate" => Some(
            maybe_enforce_permission_check(enforcer, name, input)
                .and_then(|()| workflow_tools::validate_workflow(input)),
        ),
        "WorkflowLibrary" => Some(
            maybe_enforce_permission_check(enforcer, name, input)
                .and_then(|()| workflow_tools::run_workflow_library(input)),
        ),
        "WorkflowRuns" => Some(
            maybe_enforce_permission_check(enforcer, name, input)
                .and_then(|()| workflow_tools::run_workflow_runs(input)),
        ),
        "WorkflowSkillProject" => Some(
            maybe_enforce_permission_check(enforcer, name, input)
                .and_then(|()| workflow_tools::run_workflow_skill_project(input)),
        ),
        _ => None,
    }
}

pub(crate) fn maybe_enforce_permission_check(
    enforcer: Option<&PermissionEnforcer>,
    tool_name: &str,
    input: &Value,
) -> Result<(), ToolError> {
    if let Some(enforcer) = enforcer {
        enforce_permission_check(enforcer, tool_name, input)?;
    }
    Ok(())
}

/// The one line a core tool's call gets back when a field the wire names
/// differently (`file_path`, the handler's `path`) is still missing after the
/// table read every spelling models send: what is missing, what was sent that
/// the tool has no field for, and the shape to send, under the names the model
/// is shown — so the next call is right (t-96186). A missing field the wire
/// names as the handler does is the handler's to explain (Grep's `pattern`
/// says which tool lists files instead). `None` lets the call through.
fn wrong_shape(spec: &crate::ToolSpec, input: &Value) -> Option<ToolError> {
    use core_types::tool_names::{field_to_wire, wire_tool_name, CoreTool};
    use std::fmt::Write as _;

    CoreTool::of(spec.name)?;
    let sent = input.as_object();
    let missing: Vec<&str> = spec
        .input_schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|field| sent.is_none_or(|sent| !sent.contains_key(*field)))
        .collect();
    if !missing.iter().any(|field| field_to_wire(spec.name, field) != *field) {
        return None;
    }
    let missing: Vec<String> = missing
        .iter()
        .map(|field| format!("`{}`", field_to_wire(spec.name, field)))
        .collect();
    let declared = spec.input_schema.get("properties").and_then(Value::as_object);
    let strangers: Vec<String> = sent
        .into_iter()
        .flat_map(serde_json::Map::keys)
        .filter(|key| declared.is_none_or(|declared| !declared.contains_key(*key)))
        .map(|key| format!("`{key}`"))
        .collect();
    let tool = wire_tool_name(spec.name);
    let mut line = format!("missing {}", missing.join(", "));
    if !strangers.is_empty() {
        let _ = write!(line, "; {tool} has no {}", strangers.join(", "));
    }
    let _ = write!(line, ". {tool} takes {}", shape_line(&spec.wire_definition().input_schema));
    Some(ToolError::InvalidInput(line))
}

/// A refused call to a tool whose schema the model was never shown, with the
/// input that tool takes on the end of the refusal.
///
/// A deferred tool is advertised by name alone, so a model either looks its
/// schema up first — a whole request, every time — or guesses. A guess that
/// misses is refused in the handler's words (``missing field `to` ``), which
/// name one field and not the shape, and the lookup follows anyway. Saying the
/// shape here makes the guess safe to try: right, it costs nothing; wrong, the
/// next call is right, which is all the lookup would have bought. Every
/// deferred tool gets this from its own schema — no tool is named here, and
/// none needs a hint written for it in the prompt.
///
/// Only a refusal the call's shape explains is touched ([`shape_is_off`]). A
/// well-formed call the handler refuses for its own reasons keeps the
/// handler's words alone, and a tool on the wire is left to its own schema,
/// which the model already holds.
fn with_the_shape_it_takes(
    spec: Option<&crate::ToolSpec>,
    input: &Value,
    error: ToolError,
) -> ToolError {
    let ToolError::InvalidInput(message) = &error else {
        return error;
    };
    let Some(spec) = spec.filter(|spec| crate::registry::is_deferred_tool(spec.name)) else {
        return error;
    };
    if !shape_is_off(&spec.input_schema, input) {
        return error;
    }
    let tool = core_types::tool_names::wire_tool_name(spec.name);
    ToolError::InvalidInput(format!(
        "{}. {tool} takes {}",
        message.trim_end_matches('.'),
        shape_line(&spec.wire_definition().input_schema)
    ))
}

/// Whether `input` visibly departs from `schema`: it is not an object, it
/// leaves out a field the schema requires, or — where the schema admits no
/// others — it carries a field the schema does not declare.
fn shape_is_off(schema: &Value, input: &Value) -> bool {
    let Some(sent) = input.as_object() else {
        return true;
    };
    let leaves_one_out = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|field| !sent.contains_key(field));
    let closed = schema.get("additionalProperties").and_then(Value::as_bool) == Some(false);
    let declared = schema.get("properties").and_then(Value::as_object);
    let carries_a_stranger = closed
        && sent
            .keys()
            .any(|key| declared.is_none_or(|declared| !declared.contains_key(key)));
    leaves_one_out || carries_a_stranger
}

/// A schema as one line a model reads at a glance:
/// `{"file_path": string, "limit"?: integer}`, `?` on what may be left out.
fn shape_line(schema: &Value) -> String {
    match schema.get("type").and_then(Value::as_str) {
        Some("object") => {
            let required: Vec<&str> = schema
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let fields: Vec<String> = schema
                .get("properties")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(field, field_schema)| {
                    let optional = if required.contains(&field.as_str()) { "" } else { "?" };
                    format!("\"{field}\"{optional}: {}", shape_line(field_schema))
                })
                .collect();
            format!("{{{}}}", fields.join(", "))
        }
        Some("array") => format!("[{}]", schema.get("items").map_or_else(String::new, shape_line)),
        Some(scalar) => scalar.to_string(),
        None => "value".to_string(),
    }
}

pub(crate) fn from_value<T: for<'de> Deserialize<'de>>(input: &Value) -> Result<T, ToolError> {
    serde_json::from_value(input.clone()).map_err(|e| ToolError::InvalidInput(e.to_string()))
}

pub(crate) fn to_pretty_json<T: serde::Serialize>(value: T) -> Result<String, ToolError> {
    Ok(serde_json::to_string_pretty(&value)?)
}

/// Current wall-clock time as a Unix epoch seconds string.
///
/// Renamed from `iso8601_now` (code-review-2026-05): the previous name
/// implied an ISO-8601 timestamp but the returned value was always a
/// raw epoch-seconds string. Callers stamp this into JSON fields like
/// `sentAt` / `scheduledAt` where a stable numeric ordering is all
/// that matters — switching to a true ISO timestamp would change every
/// downstream consumer's parse expectations, so the safer fix is to
/// align the name with the actual format.
pub(crate) fn epoch_seconds_now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string()
}

#[cfg(test)]
mod patched_file_paths_tests {
    use super::patched_file_paths;
    use std::path::PathBuf;

    #[test]
    fn lists_written_files_and_skips_deleted_ones() {
        let output = r#"{"summary":"Success.","files":[{"filePath":"/w/a.rs","kind":"update"},{"filePath":"/w/b.rs","kind":"delete"},{"filePath":"/w/c.rs","kind":"add"}]}"#;

        let paths = patched_file_paths(output);

        assert_eq!(paths, vec![PathBuf::from("/w/a.rs"), PathBuf::from("/w/c.rs")]);
    }
}

#[cfg(test)]
mod auto_format_guard_tests {
    use super::{enrichment_target_path, FileEnrichment};
    use crate::context::ToolContext;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_path(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "zo-tools-{name}-{}-{unique}",
            std::process::id()
        ))
    }

    #[test]
    fn enrichment_target_resolves_relative_path_against_tool_cwd() {
        let cwd = unique_temp_path("enrich-cwd");
        std::fs::create_dir_all(&cwd).expect("create cwd");
        let ctx = crate::tests::tool_context_outside_cwd_windows().with_cwd(cwd.clone());
        let input = serde_json::json!({ "path": "src/lib.rs" });

        let target = enrichment_target_path(&ctx, &input).expect("target path");

        assert_eq!(
            target,
            cwd.canonicalize()
                .expect("canonical cwd")
                .join("src/lib.rs"),
            "file-tool enrichment must follow the tool cwd/workspace root, not the process cwd"
        );
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn enrichment_target_keeps_file_tool_workspace_root_precedence() {
        let workspace = unique_temp_path("enrich-workspace");
        let cwd = unique_temp_path("enrich-other-cwd");
        std::fs::create_dir_all(&workspace).expect("create workspace");
        std::fs::create_dir_all(&cwd).expect("create cwd");
        let mut ctx = crate::tests::tool_context_outside_cwd_windows().with_workspace_root(workspace.clone());
        ctx.cwd = Some(cwd.clone());
        let input = serde_json::json!({ "path": "relative.rs" });

        let target = enrichment_target_path(&ctx, &input).expect("target path");

        assert_eq!(
            target,
            workspace
                .canonicalize()
                .expect("canonical workspace")
                .join("relative.rs"),
            "enrichment should mirror file_tools: workspace_root wins before cwd"
        );
        let _ = std::fs::remove_dir_all(&workspace);
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn enrichment_target_normalizes_missing_segments_like_file_tools() {
        let workspace = unique_temp_path("enrich-normalized-workspace");
        std::fs::create_dir_all(&workspace).expect("create workspace");
        let ctx = crate::tests::tool_context_outside_cwd_windows().with_workspace_root(workspace.clone());
        let input = serde_json::json!({ "path": "missing_dir/../relative.rs" });

        let target = enrichment_target_path(&ctx, &input).expect("target path");

        assert_eq!(
            target,
            workspace
                .canonicalize()
                .expect("canonical workspace")
                .join("relative.rs"),
            "enrichment must normalize `..` even when an intermediate path segment is missing"
        );
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn recovery_notice_embedding_keeps_json_parseable() {
        let raw = r#"{"filePath":"/tmp/a.rs","content":"body"}"#.to_string();
        let notice = super::recovery_notice(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        );

        let enriched = super::embed_recovery_notice(raw, &notice);
        let value: serde_json::Value = serde_json::from_str(&enriched)
            .expect("compressed-only artifact notice must not corrupt JSON output");

        assert_eq!(
            value.get("filePath").and_then(|value| value.as_str()),
            Some("/tmp/a.rs")
        );
        assert_eq!(
            value.get("recoveryNotice").and_then(|value| value.as_str()),
            Some(notice.as_str())
        );
    }

    /// Regression: enriching a JSON tool result must keep it parseable as a
    /// JSON object so the TUI diff/write formatters can still read `filePath`,
    /// `content`, and `structuredPatch`. The old text-trailer form produced a
    /// non-JSON string and surfaced a phantom `? · +0 -0` even on a real edit.
    #[test]
    fn enrichment_preserves_json_object_for_renderer() {
        let raw = r#"{"filePath":"/tmp/a.rs","content":"line1\nline2","structuredPatch":[]}"#;
        let enriched = super::fold_enrichment_into_output(
            raw.to_string(),
            &FileEnrichment {
                notices: vec!["[auto-format] formatted".to_string()],
                ..FileEnrichment::default()
            },
        );
        let value: serde_json::Value =
            serde_json::from_str(&enriched).expect("enriched output must stay valid JSON");
        assert_eq!(
            value.get("filePath").and_then(|v| v.as_str()),
            Some("/tmp/a.rs"),
            "renderer fields survive enrichment"
        );
        assert_eq!(
            value.get("toolFeedback").and_then(|v| v.as_str()),
            Some("[auto-format] formatted"),
            "model still receives the enrichment text"
        );
    }

    /// Non-JSON output (e.g. an already-stringified error) falls back to the
    /// readable text trailer rather than being dropped.
    #[test]
    fn enrichment_falls_back_to_text_for_non_json() {
        let enriched = super::fold_enrichment_into_output(
            "plain text result".to_string(),
            &FileEnrichment {
                notices: vec!["[auto-format] formatted".to_string()],
                ..FileEnrichment::default()
            },
        );
        assert!(enriched.contains("plain text result"));
        assert!(enriched.contains("[auto-format] formatted"));
    }

    fn seed_observed_file(ctx: &ToolContext, path: &std::path::Path, contents: &str) {
        std::fs::write(path, contents).expect("seed an existing file");
        crate::file_tools::record_file_observation(&ctx.file_reads, &path.to_string_lossy());
    }

    fn run_file_tool_with_formatter(
        ctx: &ToolContext,
        name: &str,
        input: &serde_json::Value,
        format_file: impl FnMut(&str) -> Option<runtime::auto_format::FormatOutcome>,
    ) -> String {
        let raw = super::dispatch_tool_inner(ctx, None, name, input).expect("file tool succeeds");
        super::enrich_file_tool_result_with_formatter(ctx, name, input, raw.text, format_file)
    }

    #[test]
    fn a_write_the_formatter_changed_says_so_and_not_as_sent() {
        use runtime::auto_format::{FormatOutcome, FormatResult, Formatter};
        use runtime::context_compression::compress_tool_output;
        use std::fs;
        use std::path::Path;

        let root = tempfile::tempdir().expect("create temp dir");
        let messy = root.path().join("messy.rs");
        let tidy = root.path().join("tidy.rs");
        let ctx = crate::tests::tool_context_outside_cwd_windows();
        for path in [&messy, &tidy] {
            seed_observed_file(&ctx, path, "fn old() {}\n");
        }

        let sent_messy = "fn   new( ){let x=1;}\n";
        let sent_tidy = "fn new() {\n    let x = 1;\n}\n";
        let [messy_shown, tidy_shown] = [(&messy, sent_messy), (&tidy, sent_tidy)].map(|(path, sent)| {
            let input = serde_json::json!({ "path": path, "content": sent });
            let result = run_file_tool_with_formatter(&ctx, "write_file", &input, |path| {
                if Path::new(path).file_name() == messy.file_name() {
                    fs::write(path, sent_tidy).expect("fake formatter rewrites the first file");
                }
                Some(FormatOutcome::Finished(FormatResult {
                    formatter: Formatter::Rustfmt,
                    success: true,
                    message: None,
                }))
            });
            compress_tool_output(&result, "write_file", None).content
        });

        assert_eq!(fs::read_to_string(&messy).expect("read first file"), sent_tidy);
        assert!(messy_shown.contains("[auto-format] Formatted with rustfmt"), "{messy_shown}");
        assert!(messy_shown.contains("Read it before you Edit it"), "{messy_shown}");
        assert!(messy_shown.contains("before the formatter changed the file⟩"), "{messy_shown}");
        assert!(!messy_shown.contains("as sent⟩"), "{messy_shown}");

        assert_eq!(fs::read_to_string(&tidy).expect("read second file"), sent_tidy);
        assert!(tidy_shown.contains("[auto-format] Formatted with rustfmt"), "{tidy_shown}");
        assert!(tidy_shown.contains("+⟨3 lines as sent⟩"), "{tidy_shown}");
        assert!(!tidy_shown.contains("changed the file"), "{tidy_shown}");
    }

    #[test]
    fn a_failed_timeout_restore_reports_the_error_instead_of_as_sent() {
        use runtime::auto_format::{FormatOutcome, Formatter};
        use runtime::context_compression::compress_tool_output;
        use std::fs;

        let root = tempfile::tempdir().expect("create temp dir");
        let file = root.path().join("restore-fails.rs");
        let ctx = crate::tests::tool_context_outside_cwd_windows();
        seed_observed_file(&ctx, &file, "fn old() {}\n");

        let input = serde_json::json!({ "path": file, "content": "fn new() {}\n" });
        let output = run_file_tool_with_formatter(&ctx, "write_file", &input, |path| {
            fs::remove_file(path).expect("remove file after write");
            fs::create_dir(path).expect("replace the file with a directory");
            Some(FormatOutcome::TimedOut {
                formatter: Formatter::Rustfmt,
                budget: std::time::Duration::from_millis(super::AUTO_FORMAT_BUDGET_MS),
            })
        });

        assert_eq!(
            ctx.file_reads.lock().expect("file reads").check(&file),
            runtime::FileFreshness::NeverRead,
            "the read registry must forget an unverified file",
        );
        let shown = compress_tool_output(&output, "write_file", None).content;
        assert!(shown.contains("[format-timeout]"), "{shown}");
        assert!(shown.contains("Could not restore the written file"), "{shown}");
        assert!(shown.contains("written before the formatter timed out⟩"), "{shown}");
        assert!(!shown.contains("as sent"), "{shown}");
    }

    #[cfg(unix)]
    #[test]
    fn enrich_restores_the_sent_file_after_formatter_timeout() {
        use nix::sys::stat::Mode;
        use runtime::auto_format::{FormatOutcome, Formatter};
        use runtime::context_compression::wire_tool_output;
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};

        let root = tempfile::tempdir().expect("create temp dir");
        let ctx = crate::tests::tool_context_outside_cwd_windows()
            .with_workspace_root(root.path().to_path_buf());
        let write = root.path().join("slow-write.rs");
        let edit = root.path().join("slow-edit.rs");
        let patched_name = "slow-patch.rs";
        let patch = root.path().join(patched_name);
        let old = "fn old() {}";
        let sent = "fn   slow( ){let x=1;}\n";
        let formatted = "fn slow() {}\n";
        seed_observed_file(&ctx, &edit, &format!("{old}\n"));

        let script = root.path().join("slowfmt");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nfor target do :; done\nprintf '%s' '{formatted}' > \"$target\"\n: > \"$target.wait\"\n"
            ),
        )
        .expect("write slow formatter");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod slow formatter");

        let budget = Duration::from_millis(50);
        for (tool, target, input) in [
            ("write_file", &write, serde_json::json!({ "path": write, "content": sent })),
            (
                "edit_file",
                &edit,
                serde_json::json!({ "path": edit, "old_string": old, "new_string": sent.trim_end() }),
            ),
            (
                core_types::tool_names::APPLY_PATCH,
                &patch,
                serde_json::json!({ "input": format!("*** Begin Patch\n*** Add File: {patched_name}\n+{sent}*** End Patch") }),
            ),
        ] {
            // The shell rewrites the file and blocks opening the pipe without
            // a reader. Start the budget after the rewrite, independent of load.
            nix::unistd::mkfifo(&target.with_extension("rs.wait"), Mode::S_IRUSR | Mode::S_IWUSR)
                .expect("create pipe for the blocked formatter");
            let output = run_file_tool_with_formatter(&ctx, tool, &input, |path| {
                assert_eq!(fs::read_to_string(path).expect("read just-written file"), sent);
                let mut saw_rewrite = false;
                let outcome = runtime::auto_format::format_file_with_command_timeout(
                    path,
                    Formatter::Rustfmt,
                    script.to_str().expect("UTF-8 formatter path"),
                    budget,
                    || {
                        let arming = Instant::now();
                        while arming.elapsed() < Duration::from_millis(super::AUTO_FORMAT_BUDGET_MS) {
                            if fs::read(path).is_ok_and(|bytes| bytes == formatted.as_bytes()) {
                                saw_rewrite = true;
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    },
                );
                assert!(saw_rewrite, "{tool}: the formatter must rewrite the file before its budget starts");
                assert_eq!(
                    outcome,
                    Some(FormatOutcome::TimedOut { formatter: Formatter::Rustfmt, budget }),
                );
                outcome
            });

            assert_eq!(
                fs::read_to_string(target).expect("read target"),
                sent,
                "{tool}: timeout must restore the bytes the tool wrote",
            );
            assert_eq!(
                ctx.file_reads.lock().expect("file reads").check(target),
                runtime::FileFreshness::Fresh,
                "{tool}: the read registry must know the restored file",
            );
            let envelope = runtime::result_envelope(&output).expect("file result envelope");
            assert!(!envelope["reformatted"].as_bool().unwrap_or_default(), "{tool}");
            assert_ne!(envelope["formatRestoreFailed"].as_bool(), Some(true), "{tool}");
            let shown = wire_tool_output(&output, tool, false);
            assert!(shown.contains("[format-timeout]"), "{shown}");
            assert!(shown.contains("File left as sent"), "{shown}");
            assert!(!shown.contains("[auto-format]"), "{shown}");
        }
    }

    /// Regression: a `read_file` result larger than the 30k ceiling must stay
    /// valid JSON on the wire — not a JSON envelope cut mid-string. The old path
    /// char-truncated the envelope (`chars().take(30_000)`), storing invalid
    /// JSON, which then made the wire compressor fail-open. This reproduces the
    /// truncation dispatch does and then the wire seam, asserting both.
    ///
    /// r27 changed what "not cut mid-string" is achieved BY: the envelope is no
    /// longer exempt from the cap, its `content` FIELD is shortened and the
    /// envelope re-serialized. What the wire hands over is that stored text
    /// itself, never a second, shorter view of it.
    #[test]
    fn an_oversized_read_file_stays_valid_json_and_goes_out_as_it_is_stored() {
        use runtime::context_compression::wire_tool_output;
        use runtime::file_ops::{ReadFileOutput, TextFilePayload};
        use runtime::{truncate_tool_output, TruncationConfig};
        use std::fmt::Write as _;

        // A code file whose deep bodies push the envelope well past the 30k
        // ceiling.
        let mut content = String::new();
        for n in 0..400 {
            let _ = writeln!(content, "fn item_{n}() {{");
            for _ in 0..12 {
                content.push_str("        let _ = deep_body_line_that_is_fairly_long();\n");
            }
            content.push_str("}\n");
        }
        let total_lines = content.lines().count();
        let envelope = serde_json::to_string(&ReadFileOutput {
            kind: "text".to_string(),
            file: TextFilePayload {
                file_path: "/tmp/big.rs".to_string(),
                content,
                num_lines: total_lines,
                start_line: 1,
                total_lines,
                notice: None,
                content_truncated: false,
                original_content_chars: None,
                neighbours: Vec::new(),
            },
        })
        .expect("serialize read_file envelope");
        assert!(
            envelope.chars().count() > 30_000,
            "fixture must exceed the truncation ceiling"
        );

        // Truncation caps the envelope's BODY, never the envelope, so the
        // stored JSON stays parseable.
        let truncated =
            truncate_tool_output(&envelope, "read_file", &TruncationConfig::default());
        assert!(
            truncated.was_truncated,
            "an over-cap read_file body must be shortened"
        );
        let parsed: serde_json::Value = serde_json::from_str(&truncated.content)
            .expect("stored read_file output must remain valid JSON");
        assert_eq!(parsed["file"]["contentTruncated"], serde_json::json!(true));
        let body = parsed["file"]["content"].as_str().expect("content field");
        assert!(body.chars().count() <= 30_000);
        assert!(body.starts_with("fn item_0() {"), "the head survives");
        assert!(body.ends_with("}\n"), "the tail survives");

        // Wire seam: because the stored JSON is valid, the compressor can parse
        // it, and the model reads the stored text instead of the envelope.
        let wired = wire_tool_output(&truncated.content, "read_file", false);
        let preview: String = wired.chars().take(200).collect();
        assert!(wired.starts_with("[file] /tmp/big.rs · lines 1-"), "the envelope is unwrapped: {preview}");
        assert!(wired.ends_with(body), "the stored text goes out whole: {preview}");
        assert!(
            wired.contains("re-read a narrower window"),
            "the wire view must still tell the model how to get the rest"
        );
    }

    fn extract_notice_sha(content: &str) -> String {
        let marker = "{\"sha256\": \"";
        let start = content
            .find(marker)
            .map(|idx| idx + marker.len())
            .expect("recovery notice sha marker present");
        content[start..start + 64].to_string()
    }

    #[test]
    fn over_cap_bash_dispatch_returns_digest_and_recovery_notice() {
        let artifact_dir = unique_temp_path("bash-digest-artifacts");
        std::fs::create_dir_all(&artifact_dir).expect("create artifact dir");
        // The bash call spawns from the process cwd, which the tests that
        // move it change only while they hold `env_lock` (t-47231).
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ctx = crate::ToolContext::new();
        let command = "i=0; while [ $i -lt 1200 ]; do printf 'stdout-line-%04d detail detail detail\n' \"$i\"; i=$((i+1)); done; printf 'stderr-tail failure detail\n' >&2; exit 1";
        let input = serde_json::json!({ "command": command, "timeout": 20 });

        let content = super::execute_tool_with_context_and_artifact_dir(
            &ctx,
            None,
            "bash",
            &input,
            Some(&artifact_dir),
        )
        .expect("bash dispatch succeeds even with nonzero command exit");

        assert!(content.starts_with("[bash]"));
        assert!(content.contains("stdout-line-0000"));
        assert!(content.contains("stdout-line-1199"));
        assert!(content.contains("stderr-tail failure detail"));
        assert!(content.contains("middle elided:"));
        assert!(content.contains("retrieve_tool_output"));
        let sha = extract_notice_sha(&content);
        assert!(artifact_dir.join(sha).exists(), "artifact notice must resolve");
    }

    /// A run is as long as the text the model reads of it, not as the JSON
    /// that carries the text.
    #[test]
    fn a_run_whose_text_fits_the_cap_is_kept_whole() {
        use runtime::context_compression::wire_tool_output;

        let artifact_dir = unique_temp_path("bash-text-fits");
        // The bash call spawns from the process cwd, which the tests that
        // move it change only while they hold `env_lock` (t-47231).
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ctx = crate::ToolContext::new();
        let command = "i=0; while [ $i -lt 2400 ]; do printf '\"row\" %04d\\n' \"$i\"; i=$((i+1)); done";
        let input = serde_json::json!({ "command": command, "timeout": 20000 });

        let content = super::execute_tool_with_context_and_artifact_dir(
            &ctx,
            None,
            "bash",
            &input,
            Some(&artifact_dir),
        )
        .expect("bash dispatch succeeds");
        let _ = std::fs::remove_dir_all(&artifact_dir);

        let cap = super::global_truncation_config().limit_for("bash");
        assert!(content.chars().count() > cap, "the envelope is past the cap: {}", content.len());
        let run: runtime::BashCommandOutput =
            serde_json::from_str(&content).expect("the result is still the run's own");
        assert_eq!(run.stdout.lines().count(), 2400, "with every line");
        let shown = wire_tool_output(&content, "bash", false);
        assert!(shown.chars().count() <= cap && shown.contains("\"row\" 0650\n"), "{shown}");
        assert!(!shown.contains("retrieve_tool_output"), "nothing is missing from it");
    }

    /// The shell has the ceiling of every other tool, counted in characters.
    #[test]
    fn a_run_is_cut_where_every_other_result_is() {
        use runtime::context_compression::wire_tool_output;

        let artifact_dir = unique_temp_path("bash-common-ceiling");
        // The bash call spawns from the process cwd, which the tests that
        // move it change only while they hold `env_lock` (t-47231).
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ctx = crate::ToolContext::new();
        let shown = |row: &str, rows: usize| {
            let command = format!("i=0; while [ $i -lt {rows} ]; do printf '{row} %04d\\n' \"$i\"; i=$((i+1)); done");
            let input = serde_json::json!({ "command": command, "timeout": 20000 });
            let content = super::execute_tool_with_context_and_artifact_dir(&ctx, None, "bash", &input, Some(&artifact_dir))
                .expect("bash dispatch succeeds");
            wire_tool_output(&content, "bash", false)
        };
        let cap = super::global_truncation_config().limit_for("read_file");
        for row in ["a line of a long web page", "긴 웹 페이지에서 읽은 글 가운데 한 줄 더"] {
            let rows = (cap - 100) / (row.chars().count() + 6);
            let (fits, over) = (shown(row, rows), shown(row, rows + 60));
            assert_eq!(fits.lines().filter(|line| line.starts_with(row)).count(), rows, "{fits}");
            assert!(!fits.contains("retrieve_tool_output"), "nothing is missing from it: {fits}");
            assert!(over.chars().count() < cap + 500 && over.contains("retrieve_tool_output"), "{over}");
        }
        let _ = std::fs::remove_dir_all(&artifact_dir);
    }

    /// A test log whose fold fits is not cut, and the fold still leaves lines
    /// out: the model is told where the log is.
    #[test]
    fn a_long_test_log_the_model_reads_folded_can_be_asked_for() {
        use runtime::context_compression::wire_tool_output;

        let artifact_dir = unique_temp_path("folded-test-log");
        // The bash call spawns from the process cwd, which the tests that
        // move it change only while they hold `env_lock` (t-47231).
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ctx = crate::ToolContext::new();
        // Under the cap as text, over it as JSON.
        let command = "echo 'running 1330 tests'; i=0; while [ $i -lt 1330 ]; do printf 'test pass_%04d ... ok\n' \"$i\"; i=$((i+1)); done; echo 'test result: ok. 1330 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s'";

        let content = super::execute_tool_with_context_and_artifact_dir(
            &ctx,
            None,
            "bash",
            &serde_json::json!({ "command": command, "timeout": 20000 }),
            Some(&artifact_dir),
        )
        .expect("bash dispatch succeeds");

        let run: runtime::BashCommandOutput =
            serde_json::from_str(&content).expect("the result is still the run's own");
        assert_eq!(run.stdout.lines().count(), 1332);
        let shown = wire_tool_output(&content, "bash", false);
        assert!(shown.contains("1330 passed tests collapsed") && !shown.contains("pass_0700"), "{shown}");
        let log = std::fs::read_to_string(artifact_dir.join(extract_notice_sha(&shown)))
            .expect("the notice resolves");
        let _ = std::fs::remove_dir_all(&artifact_dir);
        assert!(log.contains("test pass_0700 ... ok\n"), "{log}");
    }

    /// What was cut can be asked for by line: a run is kept as what it printed,
    /// not as the JSON that carried it, and a read is read again.
    #[test]
    fn a_cut_result_is_kept_as_lines() {
        let folder = unique_temp_path("kept-as-lines");
        let kept_in = folder.join("artifacts");
        std::fs::create_dir_all(&folder).expect("folder");
        let kept = |content: &str| {
            std::fs::read_to_string(kept_in.join(extract_notice_sha(content))).expect("the notice resolves")
        };
        // The bash call spawns from the process cwd, which the tests that
        // move it change only while they hold `env_lock` (t-47231).
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ctx = crate::ToolContext::new();
        let ask = |tool: &str, input: serde_json::Value| {
            super::execute_tool_with_context_and_artifact_dir(&ctx, None, tool, &input, Some(&kept_in))
                .expect("the tool succeeds")
        };

        // Each stream fits in memory, so no spill holds them; both pass the cap.
        let command = "i=0; while [ $i -lt 1000 ]; do printf 'out %04d detail\n' \"$i\"; printf 'err %04d detail\n' \"$i\" >&2; i=$((i+1)); done";
        let run = kept(&ask("bash", serde_json::json!({ "command": command, "timeout": 20000 })));
        let lines: Vec<&str> = run.lines().collect();
        assert_eq!((lines.len(), lines[449]), (2001, "out 0449 detail"));
        assert_eq!((lines[1000], lines[1001]), ("── stderr ──", "err 0000 detail"));

        // The read starts past the file's first line, where a kept copy of it
        // would count its lines as no one else does.
        let path = folder.join("rows.txt");
        let rows: Vec<String> = (1..=2_600).map(|n| format!("row {n:04} of a file")).collect();
        std::fs::write(&path, rows.join("\n")).expect("rows");
        let read = |window: serde_json::Value| {
            let content = ask("read_file", window);
            assert!(!content.contains("retrieve_tool_output"), "one way back: {content}");
            serde_json::from_str::<runtime::ReadFileOutput>(&content).expect("a read").file
        };
        let cut = read(serde_json::json!({ "path": path, "offset": 701 }));
        assert!(cut.content_truncated && cut.start_line == 701);
        assert!(cut.notice.is_some_and(|note| note.contains("re-read a narrower window with offset/limit")));
        let again = read(serde_json::json!({ "path": path, "offset": 1200, "limit": 2 }));
        assert_eq!(again.content.trim_end(), "row 1200 of a file\nrow 1201 of a file");
        assert_eq!(std::fs::read_dir(&kept_in).expect("the store").count(), 1, "the run alone is kept");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_cut_task_log_is_kept_as_lines() {
        use std::fmt::Write as _;
        let store = unique_temp_path("task-log");
        let tasks = runtime::task_registry::TaskRegistry::new_in_memory();
        let task = tasks.create_background_process("a long run", None, Some("s"));
        let log = (1..=2_000).fold(String::new(), |mut log, n| {
            let _ = writeln!(log, "row {n} of a long run");
            log
        });
        tasks.append_output(&task.task_id, &log).expect("the task takes output");
        let ctx = crate::tests::tool_context_outside_cwd_windows().with_tasks(tasks);
        ctx.set_session_id("s");

        let content = super::execute_tool_with_context_and_artifact_dir(
            &ctx,
            None,
            "TaskOutput",
            &serde_json::json!({ "task_id": task.task_id }),
            Some(&store),
        )
        .expect("the task has output");
        let kept = std::fs::read_to_string(store.join(extract_notice_sha(&content)));
        let _ = std::fs::remove_dir_all(&store);

        assert_eq!(kept.expect("the notice resolves").lines().nth(999), Some("row 1000 of a long run"));
    }

    /// An answer past the cap is not kept a second time: the numbers of its
    /// header are those of the text the first id names.
    #[test]
    fn a_cut_answer_of_a_kept_output_is_asked_for_by_the_id_it_came_from() {
        use std::fmt::Write as _;
        let store = unique_temp_path("kept-once");
        let kept_again = unique_temp_path("kept-again");
        let _env = crate::tests::EnvGuard::set(crate::artifacts::ARTIFACT_STORE_ENV, &store.to_string_lossy());
        let rows = (1..=2_000).fold(String::new(), |mut rows, n| {
            let _ = writeln!(rows, "row {n} of a long output");
            rows
        });
        let id = crate::artifacts::keep_cut_output(Some(&store), &rows).expect("the output is kept");

        let content = super::execute_tool_with_context_and_artifact_dir(
            &crate::ToolContext::new(),
            None,
            "retrieve_tool_output",
            &serde_json::json!({ "sha256": id }),
            Some(&kept_again),
        )
        .expect("the output is there");
        let _ = std::fs::remove_dir_all(&store);

        assert!(content.starts_with(&format!("[artifact {}…] lines 1-2000 of 2000\nrow 1 of", &id[..12])), "{content}");
        assert!(content.contains("output middle elided"), "{content}");
        assert!(!kept_again.exists() && !content.contains("[full output preserved"), "{content}");
    }

    /// A read whose text fits is not told that a rest was kept: its envelope is
    /// past the cap only by the quotes and line breaks JSON writes twice.
    #[test]
    fn a_read_that_was_not_cut_does_not_say_it_was() {
        let folder = unique_temp_path("read-text-fits");
        std::fs::create_dir_all(&folder).expect("folder");
        let path = folder.join("rows.txt");
        std::fs::write(&path, "\"row\" \"and\" \"x\"\n".repeat(1_700)).expect("rows");
        let ctx = crate::tests::tool_context_outside_cwd_windows();

        let content = super::execute_tool_with_context_and_artifact_dir(
            &ctx,
            None,
            "read_file",
            &serde_json::json!({ "path": path }),
            Some(&folder.join("artifacts")),
        )
        .expect("the read succeeds");
        let _ = std::fs::remove_dir_all(&folder);

        let cap = super::global_truncation_config().limit_for("read_file");
        assert!(content.chars().count() > cap, "the envelope is past the cap: {}", content.len());
        let read: runtime::ReadFileOutput = serde_json::from_str(&content).expect("a read");
        assert_eq!(read.file.content.lines().count(), 1_700);
        assert!(!content.contains("retrieve_tool_output"), "nothing was withheld");
    }

    /// A result that was only made shorter for the wire lost nothing, so no
    /// copy of it is kept and the model is told of none. 176,964 of the 185,127
    /// files kept in the 30 days to 2026-12-24 were such copies, each written
    /// to the disk before the result went out, and no one was told their ids.
    #[test]
    fn a_result_that_was_not_cut_leaves_no_file() {
        use runtime::context_compression::wire_tool_output;

        let artifact_dir = unique_temp_path("bash-small-artifacts");
        // The bash call spawns from the process cwd, which the tests that
        // move it change only while they hold `env_lock` (t-47231).
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ctx = crate::ToolContext::new();
        let input = serde_json::json!({ "command": "echo waited", "timeout": 20000 });

        let content = super::execute_tool_with_context_and_artifact_dir(
            &ctx,
            None,
            "bash",
            &input,
            Some(&artifact_dir),
        )
        .expect("bash dispatch succeeds");

        assert!(content.contains("waited"));
        assert!(
            !content.contains("retrieve_tool_output"),
            "nothing was cut, so there is nothing to ask for: {content}"
        );
        let model_view = wire_tool_output(&content, "bash", false);
        assert!(
            !model_view.contains("retrieve_tool_output"),
            "nor does the wire's view say so: {model_view}"
        );
        assert!(!artifact_dir.exists(), "and no copy is kept");
    }

    #[test]
    fn over_cap_cargo_test_bash_model_view_keeps_failures_and_recovery_notice() {
        use runtime::context_compression::wire_tool_output;

        let artifact_dir = unique_temp_path("cargo-test-bash-artifacts");
        std::fs::create_dir_all(&artifact_dir).expect("create artifact dir");
        // The bash call spawns from the process cwd, which the tests that
        // move it change only while they hold `env_lock` (t-47231).
        let _guard = crate::tests::env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ctx = crate::ToolContext::new();
        let command = "echo 'running 1401 tests'; i=0; while [ $i -lt 1400 ]; do printf 'test pass_%04d ... ok\n' \"$i\"; i=$((i+1)); done; printf 'test fail_case ... FAILED\n\nfailures:\n\n---- fail_case stdout ----\nthread '\''fail_case'\'' panicked at crates/demo.rs:42:9:\nexpected true\n\nfailures:\n    fail_case\n\ntest result: FAILED. 1400 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'; exit 1";
        let input = serde_json::json!({ "command": command, "timeout": 20 });

        let session_content = super::execute_tool_with_context_and_artifact_dir(
            &ctx,
            None,
            "bash",
            &input,
            Some(&artifact_dir),
        )
        .expect("bash dispatch succeeds even with failing tests");
        let model_view = wire_tool_output(&session_content, "bash", false);

        assert!(model_view.contains("test result: FAILED. 1400 passed; 1 failed"));
        assert!(model_view.contains("failures:"));
        assert!(model_view.contains("---- fail_case stdout ----"));
        assert!(model_view.contains("retrieve_tool_output"));
        let summary = model_view.find("test result: FAILED").expect("summary kept");
        let failure = model_view.find("---- fail_case stdout ----").expect("failure detail kept");
        assert!(summary < failure, "summary should lead failure details");
        let digest_body = model_view
            .split("[full output preserved")
            .next()
            .unwrap_or(&model_view);
        let cargo_section_start = digest_body.find("[cargo test]").expect("cargo digest marker kept");
        let summary_in_cargo_digest = summary - cargo_section_start;
        assert!(
            summary_in_cargo_digest < digest_body[cargo_section_start..].chars().count() / 2,
            "summary should land in the cargo digest front half"
        );
        if let Some(pass_noise) = model_view.find("test pass_0000 ... ok") {
            assert!(summary < pass_noise, "summary must precede passing noise");
        }
        let sha = extract_notice_sha(&model_view);
        assert!(artifact_dir.join(sha).exists(), "artifact notice must resolve");
    }

    /// A tool FAILURE took an early return that skipped the cap and the
    /// artifact seal a success gets, and the historical wire compression
    /// deliberately passes errors through verbatim — so an oversized error had
    /// no upper bound anywhere and rode every later request until a full
    /// compaction. `read_image` embeds the requested path in its failure, which
    /// makes an unbounded error reachable from ordinary input.
    #[test]
    fn oversized_tool_error_is_capped_and_kept_recoverable() {
        let artifact_dir = unique_temp_path("tool-error-artifacts");
        std::fs::create_dir_all(&artifact_dir).expect("create artifact dir");
        let ctx = crate::tests::tool_context_outside_cwd_windows();
        let huge_path = format!("/nonexistent-zo-test/{}.png", "p".repeat(40_000));
        let input = serde_json::json!({ "path": huge_path });

        let error = super::execute_tool_with_context_and_artifact_dir(
            &ctx,
            None,
            "read_image",
            &input,
            Some(&artifact_dir),
        )
        .expect_err("read_image on a missing path must fail");

        let text = error.to_string();
        let length = text.chars().count();
        // The cap bounds the message; `to_string` adds the variant's short
        // Display prefix ("execution error: ") on top of it.
        assert!(
            length <= super::MAX_TOOL_ERROR_CHARS + 32,
            "an oversized tool error must be capped, got {length} chars"
        );
        assert!(
            text.contains("retrieve_tool_output"),
            "a capped error must say how to recover the full text: {text}"
        );
        assert!(
            text.starts_with("execution error: read_image:"),
            "the head of the error must survive so the failure is still legible: {text}"
        );
        // The whole point of keeping a tail is that the cause lands at the end.
        // Drop the tail slice and the head assertion above still passes, so this
        // is the only thing pinning it.
        assert!(
            text.contains("(os error"),
            "the tail must survive so the actual cause is still readable: {text}"
        );
        let sha = extract_notice_sha(&text);
        let stored = std::fs::read_to_string(artifact_dir.join(sha))
            .expect("the full error must be recoverable from the artifact store");
        assert!(
            stored.chars().count() > length,
            "the artifact must hold more than the capped message"
        );
        let _ = std::fs::remove_dir_all(&artifact_dir);
    }

    /// An error that already fits must come back untouched — same variant, same
    /// bytes, and no artifact written for it.
    #[test]
    fn ordinary_tool_error_is_left_exactly_as_it_was() {
        let artifact_dir = unique_temp_path("tool-error-small");
        std::fs::create_dir_all(&artifact_dir).expect("create artifact dir");
        let ctx = crate::tests::tool_context_outside_cwd_windows();
        let input = serde_json::json!({ "path": "/nonexistent-zo-test/missing.png" });

        let error = super::execute_tool_with_context_and_artifact_dir(
            &ctx,
            None,
            "read_image",
            &input,
            Some(&artifact_dir),
        )
        .expect_err("read_image on a missing path must fail");

        let text = error.to_string();
        assert!(matches!(error, crate::error::ToolError::Execution(_)));
        assert!(
            !text.contains("retrieve_tool_output"),
            "a small error must not advertise recovery: {text}"
        );
        assert_eq!(
            std::fs::read_dir(&artifact_dir)
                .expect("read artifact dir")
                .count(),
            0,
            "a small error must not write an artifact"
        );
        let _ = std::fs::remove_dir_all(&artifact_dir);
    }

    /// `bound_tool_output_text` is the seam an out-of-band SUCCESS result (the
    /// main session's MCP path) reaches instead of `finish_successful_tool_output`.
    /// It has to do the same three things: cap, store, and point at the store.
    #[test]
    fn out_of_band_tool_output_is_capped_stored_and_recoverable() {
        let artifact_dir = unique_temp_path("out-of-band-output");
        std::fs::create_dir_all(&artifact_dir).expect("create artifact dir");
        let text = format!("HEAD-ROW{}TAIL-ROW", "x".repeat(200_000));

        let bounded = super::bound_tool_output_text(
            text.clone(),
            "mcp__atlassian__getJiraIssue",
            Some(&artifact_dir),
        );

        assert!(bounded.chars().count() <= 30_000 + super::recovery_notice("x").chars().count() + 64);
        assert!(bounded.starts_with("HEAD-ROW"), "the head survives");
        assert!(bounded.contains("TAIL-ROW"), "the tail survives");
        assert!(bounded.contains("output middle elided"));
        assert!(bounded.contains("retrieve_tool_output"));
        let sha = extract_notice_sha(&bounded);
        assert_eq!(
            std::fs::read_to_string(artifact_dir.join(&sha)).ok().as_deref(),
            Some(text.as_str()),
            "the advertised sha must actually resolve to the full result"
        );
        let _ = std::fs::remove_dir_all(&artifact_dir);
    }

    /// A result under the cap is returned unchanged and writes nothing: the cap
    /// must cost nothing on the 96.6% of MCP results that already fit.
    #[test]
    fn out_of_band_tool_output_under_the_cap_is_byte_identical() {
        let artifact_dir = unique_temp_path("out-of-band-small");
        std::fs::create_dir_all(&artifact_dir).expect("create artifact dir");
        let text = "{\n  \"content\": [ { \"type\": \"text\", \"text\": \"two rows\" } ]\n}".to_string();

        let bounded =
            super::bound_tool_output_text(text.clone(), "mcp__srv__do", Some(&artifact_dir));

        assert_eq!(bounded, text);
        assert_eq!(
            std::fs::read_dir(&artifact_dir).expect("read artifact dir").count(),
            0,
            "a small result must not write an artifact"
        );
        let _ = std::fs::remove_dir_all(&artifact_dir);
    }

    /// Boundary table for the cap itself. The cap is a ceiling on the WHOLE
    /// replacement — marker and recovery notice included — not just on the
    /// slices it keeps, and both ends of the original must survive.
    #[test]
    fn error_cap_boundaries_hold_for_ascii_and_multibyte() {
        let artifact_dir = unique_temp_path("tool-error-boundaries");
        std::fs::create_dir_all(&artifact_dir).expect("create artifact dir");
        let cap = super::MAX_TOOL_ERROR_CHARS;

        for (label, total) in [
            ("under", cap - 1),
            ("exact", cap),
            ("over-by-one", cap + 1),
            ("far-over", cap * 9),
        ] {
            for (kind, unit) in [("ascii", "x"), ("multibyte", "\u{ac00}")] {
                let filler = unit.repeat(total - 8);
                let text = format!("HEAD{filler}TAIL");
                assert_eq!(text.chars().count(), total, "{label}/{kind} setup");

                let bounded = super::bound_tool_error_text(text.clone(), Some(&artifact_dir));
                let length = bounded.chars().count();

                if total <= cap {
                    assert_eq!(bounded, text, "{label}/{kind} must pass through untouched");
                    continue;
                }
                assert!(
                    length <= cap,
                    "{label}/{kind} must not exceed the cap, got {length}"
                );
                assert!(
                    bounded.starts_with("HEAD"),
                    "{label}/{kind} must keep the head"
                );
                assert!(
                    bounded.contains("TAIL"),
                    "{label}/{kind} must keep the tail"
                );
                assert!(
                    bounded.contains("characters of this error omitted"),
                    "{label}/{kind} must say that it cut"
                );
                assert!(
                    bounded.contains("retrieve_tool_output"),
                    "{label}/{kind} must stay recoverable"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&artifact_dir);
    }
}

#[cfg(test)]
mod whole_output_tests {
    use super::{shell_run, under_the_first_line};

    /// A fold of a cut run opens on how the run ended, the file holding all of
    /// it and the tool that reads it (t-115139 Z1); a fold of anything else is
    /// left as it is.
    #[test]
    fn a_fold_of_a_run_says_how_it_ended_and_where_the_whole_output_is() {
        let envelope = serde_json::json!({
            "stdout": "head", "stderr": "", "rawOutputPath": "/tmp/zo-bash-raw/1-2-3.log", "interrupted": false,
            "returnCodeInterpretation": "exit_code:101",
        })
        .to_string();
        let folded = "[digest] fast-model read 468 lines (16716 chars) of bash output and kept 12 verbatim; ⋯ marks omitted runs.\n# README";
        let named = under_the_first_line(folded.to_string(), shell_run("bash", &envelope).as_ref());
        assert_eq!(
            named.lines().next(),
            Some("[bash] exit: exit_code:101 · output cut in the middle — whole output: /tmp/zo-bash-raw/1-2-3.log — Read it with offset/limit"),
            "{named}"
        );
        assert!(named.ends_with(folded), "{named}");
        assert_eq!(shell_run("grep_search", &envelope), None);
        assert_eq!(under_the_first_line(folded.to_string(), None), folded);
        let fit = serde_json::json!({ "stdout": "short", "stderr": "", "rawOutputPath": null, "interrupted": false }).to_string();
        assert_eq!(under_the_first_line(folded.to_string(), shell_run("bash", &fit).as_ref()), format!("[bash]\n{folded}"));
    }
}
