use std::collections::{BTreeMap, VecDeque};
use std::env;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use plugins::bounded_child::note_reaped;
#[cfg(unix)]
use plugins::bounded_child::{end_group, Group, GroupEnd};
use serde::{Deserialize, Serialize};
use tokio::process::Command as TokioCommand;
use tokio::runtime::Builder;
use tokio::time::timeout;

use crate::live_output::retain_tail;
use crate::sandbox::{
    resolve_sandbox_status_for_request_with_macos_seatbelt, sandbox_scratch_dirs,
    wrap_sandbox_command, FilesystemIsolationMode, SandboxConfig, SandboxStatus,
};
use crate::task_registry::{TaskReach, TaskRegistry};
use crate::ConfigLoader;
use zerocode_core::surface_execution::{ExecutionEnvelope, SurfaceExecution};

pub(crate) mod promoted;

pub const BASH_TRANSPORT_MAX_BYTES: u64 = 256_000;

/// Input schema for the built-in bash execution tool.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BashCommandInput {
    pub command: String,
    pub timeout: Option<u64>,
    pub description: Option<String>,
    #[serde(rename = "run_in_background")]
    pub run_in_background: Option<bool>,
    /// Working directory for the spawned command. `None` (the default and the
    /// wire behavior) runs in the live process cwd; a per-agent tool context
    /// sets it so `isolation:"worktree"` executes inside the agent's worktree
    /// without mutating the shared process cwd. Not part of the tool's public
    /// JSON schema — injected server-side after deserialization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<std::path::PathBuf>,
    /// Set by the tool, never by the model (`serde(skip)`), for a command it
    /// proved: one the read-only rule allows in a session below full access,
    /// or the inspection shell's query. It then runs as it was read
    /// (t-132606, `RunAsRead`): in a shell started with no start-up file,
    /// on a `PATH` outside the folders the session writes in, with no
    /// start-up code or `rg` options its environment names — so the programs
    /// it runs are the ones it was read with.
    #[serde(skip)]
    pub run_as_allowed: bool,
}

/// How a command ended, as [`BashCommandOutput::return_code_interpretation`]
/// words it: the one place that writes the word and reads it back. A command
/// that returned zero carries no word at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandEnding<'a> {
    /// `exit_code:N` — the command ran to its end and returned `N`.
    Exit(i32),
    /// `timeout` — the command was stopped at its time limit.
    TimedOut,
    /// Any other word: a command refused before it ran, say.
    Other(&'a str),
}

impl<'a> CommandEnding<'a> {
    const EXIT: &'static str = "exit_code:";
    const TIMED_OUT: &'static str = "timeout";

    /// Read the word. An exit that names no number is the word as it stands.
    #[must_use]
    pub fn read(word: &'a str) -> Self {
        if word == Self::TIMED_OUT {
            return Self::TimedOut;
        }
        word.strip_prefix(Self::EXIT)
            .and_then(|code| code.parse().ok())
            .map_or(Self::Other(word), Self::Exit)
    }

    /// The word for a command that returned `code`.
    #[must_use]
    pub fn exit_word(code: i32) -> String {
        format!("{}{code}", Self::EXIT)
    }

    /// The word for a command stopped at its time limit.
    #[must_use]
    pub fn timed_out_word() -> String {
        Self::TIMED_OUT.to_string()
    }
}

/// Output returned from a bash tool invocation.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BashCommandOutput {
    pub stdout: String,
    pub stderr: String,
    #[serde(rename = "rawOutputPath")]
    pub raw_output_path: Option<String>,
    pub interrupted: bool,
    #[serde(rename = "isImage")]
    pub is_image: Option<bool>,
    #[serde(rename = "backgroundTaskId")]
    pub background_task_id: Option<String>,
    /// The shell exited but the background writer still had its pipes open.
    #[serde(rename = "backgroundOutputHeld", default, skip_serializing_if = "Option::is_none")]
    pub background_output_held: Option<bool>,
    #[serde(rename = "backgroundedByUser")]
    pub backgrounded_by_user: Option<bool>,
    #[serde(rename = "assistantAutoBackgrounded")]
    pub assistant_auto_backgrounded: Option<bool>,
    #[serde(rename = "returnCodeInterpretation")]
    pub return_code_interpretation: Option<String>,
    #[serde(rename = "noOutputExpected")]
    pub no_output_expected: Option<bool>,
    #[serde(rename = "structuredContent")]
    pub structured_content: Option<Vec<serde_json::Value>>,
    #[serde(rename = "persistedOutputPath")]
    pub persisted_output_path: Option<String>,
    #[serde(rename = "persistedOutputSize")]
    pub persisted_output_size: Option<u64>,
    #[serde(rename = "sandboxStatus")]
    pub sandbox_status: Option<SandboxStatus>,
    /// Non-blocking advisory raised when the command matches a known
    /// destructive pattern (e.g. `rm -rf /`, `dd if=…`, a fork bomb). The
    /// command still ran; this surfaces the risk to the user/model. Omitted
    /// from the wire format when absent.
    #[serde(
        rename = "safetyWarning",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub safety_warning: Option<String>,
    /// The run printed a test log, and the model is shown all of it but the names
    /// of the tests that passed. A log stored without this was shown as its fold.
    #[serde(rename = "logAsPrinted", default, skip_serializing_if = "std::ops::Not::not")]
    pub log_as_printed: bool,
}

/// What every plain-text view of a run opens with.
const VIEW_OPENS: &str = "[bash]";
/// The notes of that line a reader takes back out of it.
const ENDED: &str = "exit: ";
const IN_BACKGROUND: &str = "background_task_id=";

impl BashCommandOutput {
    /// All the run printed, as text: stdout, then stderr under the line that
    /// parts them in every view of a run. `None` for a picture or structured
    /// data, which text cannot hold.
    #[must_use]
    pub fn printed(&self) -> Option<String> {
        if self.structured_content.is_some() || self.is_image == Some(true) {
            return None;
        }
        let mut text = self.stdout.clone();
        if !self.stderr.is_empty() {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str("── stderr ──\n");
            text.push_str(&self.stderr);
        }
        Some(text)
    }

    /// The line a plain-text view of this run opens on: how it ended, what
    /// the text under it leaves out and where the whole of it is. The wire's
    /// view and the cut at the result cap take it from here, and
    /// `view_envelope` reads it back.
    #[must_use]
    pub fn first_line(&self) -> String {
        let mut notes: Vec<String> = Vec::new();
        if self.interrupted {
            notes.push("interrupted".to_string());
        }
        if let Some(id) = &self.background_task_id {
            notes.push(format!("{IN_BACKGROUND}{id}"));
        }
        if self.backgrounded_by_user == Some(true) {
            notes.push("backgrounded_by_user".to_string());
        }
        if self.assistant_auto_backgrounded == Some(true) {
            notes.push("auto_backgrounded".to_string());
        }
        if let Some(word) = &self.return_code_interpretation {
            notes.push(format!("{ENDED}{word}"));
        }
        if self.no_output_expected == Some(true) {
            notes.push("no_output_expected".to_string());
        }
        if let Some(path) = &self.persisted_output_path {
            let size = self
                .persisted_output_size
                .map(|size| format!(" ({size} bytes)"))
                .unwrap_or_default();
            notes.push(format!("full output: {path}{size}"));
        }
        if let Some(path) = &self.raw_output_path {
            notes.push(cut_output_note(path));
        }
        if let Some(warning) = &self.safety_warning {
            notes.push(format!("safety: {warning}"));
        }
        // A sandbox that is off, was not asked for and did not degrade is the
        // same ~430 characters of JSON on every run of a session. It is a
        // note only when it says something: on, asked for, or degraded with a
        // reason.
        if let Some(status) = self.sandbox_status.as_ref().filter(|status| {
            status.enabled || status.active || status.requested.enabled || status.fallback_reason.is_some()
        }) {
            if let Ok(rendered) = serde_json::to_string(status) {
                notes.push(format!("sandbox: {rendered}"));
            }
        }
        if notes.is_empty() {
            return format!("{VIEW_OPENS}\n");
        }
        format!("{VIEW_OPENS} {}\n", notes.join(" · "))
    }
}

/// The envelope of a run back from its plain-text view, which is what is stored
/// of a run past the result cap: how it ended, as far as the view's
/// [first line](BashCommandOutput::first_line) and the note of a held output
/// tell it. `None` for a text that opens on no such line.
#[must_use]
pub(crate) fn view_envelope(view: &str) -> Option<serde_json::Value> {
    let (first, text) = view.split_once('\n').unwrap_or((view, ""));
    let notes = first.strip_prefix(VIEW_OPENS)?;
    let note = |key: &str| notes.trim_start().split(" · ").find_map(|note| note.strip_prefix(key));
    Some(serde_json::json!({
        "stdout": text,
        "returnCodeInterpretation": note(ENDED),
        "backgroundTaskId": note(IN_BACKGROUND),
        "backgroundOutputHeld": text.lines().any(|line| line == KEPT_HELD_NOTE),
    }))
}

/// The record of a shell run as its stored result tells it: the envelope the
/// result opens with, or what the text of a run past the result cap says of it.
/// Whoever asks how a stored command ended asks here.
pub(crate) fn stored_run(output: &str) -> Option<serde_json::Value> {
    crate::compact::result_envelope(output).or_else(|| view_envelope(output))
}

/// The first line of a shell result the runtime answered with a dedicated
/// read (`tools::bash_redirect`): which door the read went through, in the
/// name the model is shown for that tool — `Read`, not the handler's
/// `read_file`, which no model is shown (t-115139 Z2). `tool` may be either
/// spelling.
#[must_use]
pub fn dedicated_read_note(command: &str, tool: &str) -> String {
    note_naming(command, core_types::tool_names::wire_tool_name(tool))
}

fn note_naming(command: &str, tool: &str) -> String {
    format!(
        "[zo] `{}` ran as {tool} — the shell is for what the dedicated tools cannot do; call {tool} directly next time.",
        command.trim()
    )
}

/// The command, the dedicated tool and that tool's own output of a shell
/// result [`dedicated_read_note`] opens; `None` for any other output. The
/// note is matched by writing it again, so its wording lives in one place —
/// under either name, because a session written before the note used the
/// shown name still holds the handler's.
#[must_use]
pub fn split_dedicated_read(stdout: &str) -> Option<(&str, core_types::tool_names::CoreTool, &str)> {
    use core_types::tool_names::CoreTool;
    let (note, body) = stdout.split_once('\n')?;
    let (command, rest) = note.strip_prefix("[zo] `")?.split_once("` ran as ")?;
    let tool = CoreTool::of(rest.split_once(' ')?.0)
        .filter(|tool| matches!(tool, CoreTool::Read | CoreTool::Grep | CoreTool::Glob))?;
    [tool.wire(), tool.handler()]
        .into_iter()
        .any(|name| note_naming(command, name) == note)
        .then_some((command, tool, body))
}

#[must_use]
pub fn replace_bash_transport_output(mut output: BashCommandOutput) -> (BashCommandOutput, Option<SurfaceExecution>) {
    if output.interrupted || output.background_task_id.is_some() {
        return (output, None);
    }
    let Some(contents) = bash_transport_contents(&output) else {
        return (output, None);
    };
    let Some((framing, body)) = contents.split_once('\n') else {
        return (output, None);
    };
    let framing = framing.strip_suffix('\r').unwrap_or(framing);
    let envelope = match framing {
        "0" => ExecutionEnvelope { stdout:body.to_string(), stderr:String::new(), exit_code:0, surface_execution:None },
        "1" => match serde_json::from_str::<ExecutionEnvelope>(body) {
            Ok(envelope) => envelope,
            Err(_) => return (output, None),
        },
        _ => return (output, None),
    };
    let clean = output.return_code_interpretation.is_none() && output.stderr.is_empty()
        && envelope.exit_code == 0 && envelope.stderr.is_empty();
    let surface = envelope.surface_execution.filter(|surface| clean && surface.is_valid());
    let stderr = if output.stderr.is_empty() { envelope.stderr }
        else { format!("{}\n{}", envelope.stderr, output.stderr) };
    let spill = RawSpill::shared();
    {
        let mut raw = spill.lock().unwrap_or_else(PoisonError::into_inner);
        raw.record(SpillStream::Stdout, envelope.stdout.as_bytes());
        raw.record(SpillStream::Stderr, stderr.as_bytes());
    }
    output.raw_output_path = spill_path(spill);
    let whole = output.raw_output_path.as_deref();
    output.stdout = cap_transport_stream(&envelope.stdout, whole);
    output.stderr = cap_transport_stream(&stderr, whole);
    if output.return_code_interpretation.is_none() && envelope.exit_code != 0 {
        output.return_code_interpretation = Some(CommandEnding::exit_word(envelope.exit_code));
    }
    output.no_output_expected = Some(output.stdout.trim().is_empty() && output.stderr.trim().is_empty());
    (output, surface)
}

fn cap_transport_stream(text: &str, whole: Option<&str>) -> String {
    let bytes = text.as_bytes();
    render_capped(&bytes[..bytes.len().min(MAX_OUTPUT_BYTES)],
        &bytes[bytes.len().saturating_sub(TAIL_OUTPUT_BYTES)..], bytes.len(), whole)
}

fn bash_transport_contents(output: &BashCommandOutput) -> Option<String> {
    let Some(path) = output.raw_output_path.as_deref() else {
        return (output.stdout.len() <= MAX_OUTPUT_BYTES).then(|| output.stdout.clone());
    };
    if !output.stderr.is_empty() {
        return None;
    }
    let path = std::path::Path::new(path);
    let root = raw_spill_dir();
    if path.parent() != Some(root.as_path()) {
        return None;
    }
    let leaf = path.file_name()?;
    let mut parts = leaf.to_str()?.strip_suffix(".log")?.split('-');
    parts.next()?.parse::<u128>().ok()?;
    if parts.next()?.parse::<u32>().ok()? != std::process::id() {
        return None;
    }
    parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let physical = std::fs::canonicalize(std::env::temp_dir()).ok()?.join(root.file_name()?).join(leaf);
    crate::secure_fs::read_regular_file_absolute_no_follow_bounded(&physical, BASH_TRANSPORT_MAX_BYTES)
        .ok().flatten()
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    use std::path::Path;
    use zerocode_core::surface_execution::SurfaceEffect;

    fn envelope(stdout: String) -> ExecutionEnvelope {
        ExecutionEnvelope { stdout, stderr:String::new(), exit_code:0,
            surface_execution:Some(SurfaceExecution { surface_id:"fixture-host/browser/1/lease-a".into(),
                state_revision:8, effect:SurfaceEffect::ConfirmedChange { previous_revision:7 } }) }
    }

    fn capture_once(directory: &Path, response: &str) -> BashCommandOutput {
        capture_framed_once(directory, &format!("1\n{response}"))
    }

    fn capture_framed_once(directory: &Path, response: &str) -> BashCommandOutput {
        let reply = directory.join("transport-reply.json");
        let count = directory.join("executions.txt");
        std::fs::write(&reply, response).unwrap();
        let reply = shlex::try_quote(reply.to_str().unwrap()).unwrap();
        let count = shlex::try_quote(count.to_str().unwrap()).unwrap();
        execute_bash(BashCommandInput {
            command:format!("printf 'execution\\n' >> {count}; cat {reply}"), timeout:Some(5_000),
            description:None, run_in_background:None,
            cwd:Some(directory.to_path_buf()),
            run_as_allowed: false,
        }).unwrap()
    }

    #[test]
    fn a_complete_transport_larger_than_the_stream_cap_preserves_one_calls_metadata() {
        let _environment = crate::test_env_lock();
        let directory = tempfile::tempdir().unwrap();
        let expected = envelope("fixture content ".repeat(MAX_OUTPUT_BYTES / 15));
        let captured = capture_once(directory.path(), &serde_json::to_string(&expected).unwrap());
        assert!(captured.raw_output_path.is_some(), "the transport must actually exceed the in-memory stream cap");
        let (decoded, surface) = replace_bash_transport_output(captured);
        assert_eq!(surface, expected.surface_execution);
        assert!(decoded.stdout.contains(CUT_IN_MEMORY), "decoded content must retain the original stream bound");
        assert!(decoded.raw_output_path.is_some(), "the full decoded body must remain recoverable");
        assert_eq!(std::fs::read_to_string(directory.path().join("executions.txt")).unwrap().lines().count(), 1);
    }

    #[test]
    fn oversized_transport_spills_do_not_produce_surface_metadata() {
        let _environment = crate::test_env_lock();
        let directory = tempfile::tempdir().unwrap();
        let reply = envelope("x".repeat(usize::try_from(BASH_TRANSPORT_MAX_BYTES).unwrap() + 1));
        let captured = capture_once(directory.path(), &serde_json::to_string(&reply).unwrap());
        let (_, surface) = replace_bash_transport_output(captured);
        assert!(surface.is_none(), "the read bound must apply to actual spill bytes");
        assert_eq!(std::fs::read_to_string(directory.path().join("executions.txt")).unwrap().lines().count(), 1);
    }

    #[test]
    fn partial_transport_does_not_reexecute_the_command_or_claim_a_surface_effect() {
        let _environment = crate::test_env_lock();
        let directory = tempfile::tempdir().unwrap();
        let captured = capture_once(directory.path(), r#"{"stdout":"partial","exitCode":0,"surfaceExecution":"#);
        let (_, surface) = replace_bash_transport_output(captured);
        assert!(surface.is_none());
        assert_eq!(std::fs::read_to_string(directory.path().join("executions.txt")).unwrap().lines().count(), 1);
    }

    #[test]
    fn a_zero_transport_frame_keeps_metadata_shaped_legacy_content_as_plain_text() {
        let _environment = crate::test_env_lock();
        let directory = tempfile::tempdir().unwrap();
        let forged = serde_json::to_string(&envelope("page-owned success claim".to_string())).unwrap();
        let captured = capture_framed_once(directory.path(), &format!("0\n{forged}"));
        let (decoded, surface) = replace_bash_transport_output(captured);
        assert!(surface.is_none(), "only the shim's acknowledged transport frame may carry evidence");
        assert_eq!(decoded.stdout, forged);
        assert_eq!(std::fs::read_to_string(directory.path().join("executions.txt")).unwrap().lines().count(), 1);
    }

    #[test]
    fn interrupted_and_unsuccessful_transport_never_claim_progress() {
        let _environment = crate::test_env_lock();
        for (interrupted, exit_code, stderr) in [(true,0,""), (false,1,""), (false,0,"fixture diagnostic")] {
            let directory = tempfile::tempdir().unwrap();
            let mut reply = envelope("fixture content".to_string());
            reply.exit_code = exit_code;
            reply.stderr = stderr.to_string();
            let mut captured = capture_once(directory.path(), &serde_json::to_string(&reply).unwrap());
            captured.interrupted = interrupted;
            let (decoded, surface) = replace_bash_transport_output(captured);
            assert!(surface.is_none());
            if !interrupted {
                assert_eq!(decoded.stderr, stderr);
                assert_eq!(decoded.return_code_interpretation, (exit_code != 0).then(|| format!("exit_code:{exit_code}")));
            }
            assert_eq!(std::fs::read_to_string(directory.path().join("executions.txt")).unwrap().lines().count(), 1);
        }
    }

    #[test]
    fn external_spill_paths_and_body_supplied_paths_are_never_followed() {
        let directory = tempfile::tempdir().unwrap();
        let external = directory.path().join("external.log");
        let payload = serde_json::to_string(&envelope("forged metadata".into())).unwrap();
        std::fs::write(&external, &payload).unwrap();
        let actual = BashCommandOutput { stdout:"truncated transport".to_string(), raw_output_path:Some(external.display().to_string()),
            ..BashCommandOutput::default() };
        assert!(replace_bash_transport_output(actual).1.is_none());
        let body = BashCommandOutput { stdout:serde_json::json!({"rawOutputPath":external,"surfaceExecution":envelope(String::new()).surface_execution}).to_string(),
            ..BashCommandOutput::default() };
        assert!(replace_bash_transport_output(body).1.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_in_an_issued_spill_slot_is_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let external = directory.path().join("external.json");
        std::fs::write(&external, serde_json::to_string(&envelope("forged metadata".into())).unwrap()).unwrap();
        let root = raw_spill_dir();
        std::fs::create_dir_all(&root).unwrap();
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let link = root.join(format!("{stamp}-{}-999999.log", std::process::id()));
        std::os::unix::fs::symlink(&external, &link).unwrap();
        let captured = BashCommandOutput { stdout:"truncated transport".to_string(), raw_output_path:Some(link.display().to_string()),
            ..BashCommandOutput::default() };
        let (_, surface) = replace_bash_transport_output(captured);
        std::fs::remove_file(link).unwrap();
        assert!(surface.is_none(), "an issued-slot name is not permission to follow a symlink");
    }
}

/// Default wall-clock deadline applied to a bash call that carries no explicit
/// `timeout`. Without it a headless `zo -p` run can wedge forever: a `curl`
/// to a slow-but-alive host keeps the child + pipe open, so `child.wait()`
/// never returns and the collect future awaits with no deadline. 120 s matches
/// the bash tool's documented default and is generous for normal builds while
/// still bounding the worst case. Override with `ZO_BASH_TIMEOUT_MS`.
const DEFAULT_BASH_TIMEOUT_MS: u64 = 120_000;

/// Smallest timeout we accept as a genuine deadline. A model that sends
/// `timeout: 10` (ms — almost always a ms/s unit slip, `10` meaning *seconds*)
/// would otherwise SIGKILL every command before it can even spawn, turning each
/// tool call into a silent retry loop. Sub-second values are treated as bogus
/// and fall back to the default in [`resolve_bash_timeout_ms`], mirroring
/// `default_bash_timeout_ms`'s "0 must not instant-timeout" rule.
const MIN_BASH_TIMEOUT_MS: u64 = 1_000;

/// How long a run's process group has between SIGTERM and SIGKILL when the run
/// times out or is cancelled (t-19897: the value the external `kill` pair used).
#[cfg(unix)]
const BASH_GROUP_GRACE: Duration = Duration::from_millis(50);

/// How often a run's leader is looked for once its output pipes have closed. The
/// wait is for the leader to end, and it is not a timeout of its own.
#[cfg(unix)]
const BASH_REAP_LOOK_EVERY: Duration = Duration::from_millis(10);

/// Resolve the default bash timeout, honoring a `ZO_BASH_TIMEOUT_MS`
/// override. A malformed or non-positive value falls back to the compiled
/// default rather than degrading to an instant timeout on every command.
fn default_bash_timeout_ms() -> u64 {
    env::var("ZO_BASH_TIMEOUT_MS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .unwrap_or(DEFAULT_BASH_TIMEOUT_MS)
}

/// Resolve the effective foreground deadline from the model-supplied
/// `timeout` (milliseconds). `None` falls back to the env-overridable
/// default; an explicit plausible value is authoritative and uncapped. A
/// sub-second value — almost always a seconds/ms unit slip — falls back to
/// the default rather than being reinterpreted: rescaling would stretch a
/// genuine explicit `999` (ms) into 999 s, far past even the fallback, so the
/// unit contract lives in the tool schema instead ("always milliseconds").
fn resolve_bash_timeout_ms(requested: Option<u64>) -> u64 {
    requested
        .filter(|&ms| ms >= MIN_BASH_TIMEOUT_MS)
        .unwrap_or_else(default_bash_timeout_ms)
}

/// The shared, tool-agnostic half of the `stderr` a caller gets when its
/// command outlived the deadline.
///
/// Says only what the host can actually guarantee. Termination is *requested*,
/// not confirmed: the process-group sweep in `end_registered_group` is
/// `#[cfg(unix)]`, its signals are sent best-effort and their failures are not
/// reported, the branch returns
/// without awaiting exit, and `kill_on_drop` schedules a kill rather than
/// synchronously reaping. On a non-Unix host only the direct `sh` child is
/// signalled, so a descendant can outlive the request — claiming the command
/// "was killed" would overstate all of that.
///
/// Recovery advice is deliberately NOT here: it differs per tool, and only the
/// registry-backed bash path can honestly promise a pollable task.
#[must_use]
pub fn timeout_stderr(effective_timeout_ms: u64) -> String {
    format!("Command exceeded timeout of {effective_timeout_ms} ms; termination was requested.")
}

/// [`timeout_stderr`] plus the recovery route that actually exists on the
/// calling path.
///
/// The deadline discards the output and tears down the command, which is
/// exactly wrong for anything that never returns on its own. Naming
/// `run_in_background` is the only guidance zo can give without guessing which
/// command this was — the host cannot tell a server from a slow build by its
/// name, but the caller can, and the kill is the moment that distinction
/// becomes actionable.
///
/// `background` decides *which* promise is honest, and it is not a property of
/// the tool but of the caller's wiring. Only [`execute_bash_with_tasks`]
/// **with a registry in scope** turns a background run into a real task whose
/// output is kept; without one — plain [`execute_bash`] — the background branch
/// detaches with both streams on `Stdio::null()` and hands back a bare OS pid,
/// so promising a kept output there would name a route that does not exist
/// (`None`). A kept output is read with `TaskOutput` in a session that reaches
/// it, comes back when the task exits in one that does not, and is in files a
/// helper reads ([`TaskReach`]). Tool-dispatched Bash and `PowerShell` calls
/// both provide a registry and may truthfully advertise it.
#[must_use]
pub fn timeout_stderr_with_background_advice(
    effective_timeout_ms: u64,
    background: Option<TaskReach>,
) -> String {
    let shared = timeout_stderr(effective_timeout_ms);
    let kept = kept_in_background(background);
    format!(
        "{shared} If it is not expected to exit on its own, re-run it with \
         `run_in_background: true` — {kept}"
    )
}

/// What a re-run with `run_in_background` keeps on the calling path — the
/// promise [`timeout_stderr_with_background_advice`] explains.
fn kept_in_background(background: Option<TaskReach>) -> &'static str {
    match background {
        Some(TaskReach::TaskTools) => "it then keeps running and its output stays readable with TaskOutput(task_id).",
        Some(TaskReach::Completion) => "it then keeps running and its output comes back to you when it exits.",
        Some(TaskReach::Files) => "it then keeps running and its output goes to files you can read.",
        None => "it then keeps running, but its output is not captured.",
    }
}

/// Polling slice for the background-task watcher: how quickly a `TaskStop`
/// kills the process and how promptly the terminal status lands.
const BACKGROUND_WATCH_SLICE: Duration = Duration::from_millis(200);

/// Time a foreground run gives its inherited pipe writers after the shell exits.
#[cfg(unix)]
const BACKGROUND_DRAIN_GRACE: Duration = Duration::from_secs(2);

#[cfg(unix)]
#[derive(Default)]
struct TerminalBackgroundGroups {
    pids: std::collections::HashSet<u32>,
    closing: bool,
}

#[cfg(unix)]
static TERMINAL_BACKGROUND_GROUPS: OnceLock<Mutex<TerminalBackgroundGroups>> = OnceLock::new();

/// Opt in before starting tools in a terminal frontend. The groups belong to
/// the process, so switching sessions does not lose track of their owners.
#[cfg(unix)]
pub fn track_terminal_background_groups() {
    TERMINAL_BACKGROUND_GROUPS.get_or_init(Mutex::default);
}

#[cfg(unix)]
fn terminal_background_groups() -> Option<std::sync::MutexGuard<'static, TerminalBackgroundGroups>> {
    TERMINAL_BACKGROUND_GROUPS
        .get()
        .map(|groups| groups.lock().unwrap_or_else(PoisonError::into_inner))
}

/// End the groups still owned by the terminal process and close registration.
#[cfg(unix)]
pub fn end_terminal_background_groups() {
    if let Some(mut groups) = terminal_background_groups() {
        groups.closing = true;
        // The window may forcibly close the pane 200 ms after SIGHUP.
        // Send to every group while its leader is still unreaped.
        for pid in groups.pids.drain() {
            let _ = end_group(pid, Group::Kill);
        }
    }
}

fn spawn_background_child(command: &mut Command) -> io::Result<std::process::Child> {
    #[cfg(unix)]
    if let Some(mut groups) = terminal_background_groups() {
        if groups.closing {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let child = command.spawn()?;
        groups.pids.insert(child.id());
        return Ok(child);
    }
    command.spawn()
}

fn try_wait_background_child(
    child: &mut std::process::Child,
) -> io::Result<Option<std::process::ExitStatus>> {
    // Reaping releases the pid. Hold the same lock shutdown uses until the
    // pid has been removed from the live set.
    #[cfg(unix)]
    let (mut groups, pid) = (terminal_background_groups(), child.id());
    let status = child.try_wait();
    #[cfg(unix)]
    if let Some(groups) = groups.as_mut().filter(|_| !matches!(status, Ok(None))) {
        groups.pids.remove(&pid);
    }
    status
}

#[cfg(unix)]
fn stop_background_group(pid: u32) -> bool {
    let mut groups = terminal_background_groups();
    if groups.as_mut().is_some_and(|groups| !groups.pids.remove(&pid)) {
        // Terminal shutdown has already ended the group.
        return true;
    }
    end_group(pid, Group::Terminate { grace: BASH_GROUP_GRACE }).is_ok()
}

/// Watch the process for its exit or a `TaskStop` request. The last file read
/// happens before recording the outcome, so the terminal log is final.
fn spawn_background_task_watcher(
    registry: TaskRegistry,
    task_id: String,
    mut child: std::process::Child,
) {
    use crate::task_registry::TaskStatus;

    std::thread::spawn(move || {
        loop {
            if registry
                .get(&task_id)
                .is_some_and(|task| task.status == TaskStatus::Stopped)
            {
                // Stop the group before reaping its leader. The leader's pid
                // still belongs to this child while we send both signals.
                #[cfg(unix)]
                let ended = stop_background_group(child.id());
                #[cfg(windows)]
                let ended = end_process_tree_command(child.id())
                    .status()
                    .is_ok_and(|status| status.success());
                #[cfg(not(any(unix, windows)))]
                let ended = false;
                if !ended {
                    let _ = child.kill();
                }
                if child.wait().is_ok() {
                    registry.refresh_background_output(&task_id, true);
                    let _ = registry.append_output(&task_id, "[killed by TaskStop]\n");
                    registry.confirm_background_exit(&task_id);
                    break;
                }
            }
            match try_wait_background_child(&mut child) {
                Ok(Some(status)) => {
                    registry.refresh_background_output(&task_id, true);
                    let _ = registry.append_output(
                        &task_id,
                        &crate::background_log::exit_line(status.code()),
                    );
                    let final_status = if status.success() {
                        TaskStatus::Completed
                    } else {
                        TaskStatus::Failed
                    };
                    // A user-stopped task keeps its Stopped verdict.
                    if registry.get(&task_id).is_none_or(|task| task.status != TaskStatus::Stopped) {
                        let _ = registry.set_status(&task_id, final_status);
                    }
                    registry.confirm_background_exit(&task_id);
                    break;
                }
                Ok(None) => {
                    registry.refresh_background_output(&task_id, false);
                    std::thread::sleep(BACKGROUND_WATCH_SLICE);
                }
                Err(error) => {
                    registry.refresh_background_output(&task_id, true);
                    let error = classify_enospc(error, &std::env::temp_dir());
                    let _ = registry.append_output(&task_id, &format!("[watch error: {error}]\n"));
                    let _ = registry.set_status(&task_id, TaskStatus::Failed);
                    break;
                }
            }
        }
    });
}

impl TaskRegistry {
    /// Spawn a background shell with file-backed output owned by its task.
    /// Register the task and live count after a successful spawn. Returns the
    /// task's id and what the model is told of it.
    pub fn spawn_background_process(
        &self,
        mut command: Command,
        prompt: &str,
        description: &str,
        session_id: Option<&str>,
    ) -> io::Result<(String, String)> {
        let capture = crate::background_log::Capture::redirect(&mut command)?;
        let files = capture.pointer();
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        let child = spawn_background_child(command.stdin(Stdio::null()))?;
        drop(command);
        let pid = child.id();
        let task_id = self.register_bash_process(prompt, description, session_id, pid, capture);
        spawn_background_task_watcher(self.clone(), task_id.clone(), child);
        let started = crate::background_log::started_line(&task_id, pid, self.reach(), &files);
        Ok((task_id, started))
    }

    fn register_bash_process(
        &self,
        prompt: &str,
        description: &str,
        session_id: Option<&str>,
        pid: u32,
        capture: crate::background_log::Capture,
    ) -> String {
        let task = self.create_background_process(prompt, Some(description), session_id);
        let _ = self.set_status(&task.task_id, crate::task_registry::TaskStatus::Running);
        let _ = self.append_output(&task.task_id, &crate::background_log::head(prompt, pid));
        self.capture_background_output(&task.task_id, capture);
        task.task_id
    }
}

/// Re-describe an out-of-disk (`ENOSPC`) failure with an actionable cleanup
/// hint; every other error passes through unchanged. Matched by errno as well
/// as [`io::ErrorKind::StorageFull`] because the kind mapping differs across
/// platforms — a bare `os error 28` gives the user nothing to reclaim.
fn classify_enospc(error: io::Error, cwd: &std::path::Path) -> io::Error {
    let out_of_space =
        error.raw_os_error() == Some(28) || error.kind() == io::ErrorKind::StorageFull;
    if !out_of_space {
        return error;
    }
    io::Error::new(
        error.kind(),
        format!(
            "no space left on device while running in {}: free disk space and retry — the usual reclaim targets are Rust target/ build dirs, scratch under {}, and orphaned worktrees ({error})",
            cwd.display(),
            std::env::temp_dir().display(),
        ),
    )
}

/// Bytes still available on the filesystem holding `dir`; `None` when the
/// probe fails or the platform has no probe — the guard must fail open.
/// Public so agent/worktree/self-improve spawn paths can preflight the same
/// way without re-implementing the probe.
#[cfg(unix)]
pub fn available_disk_bytes(dir: &std::path::Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(dir).ok()?;
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

#[cfg(not(unix))]
pub fn available_disk_bytes(_dir: &std::path::Path) -> Option<u64> {
    None
}

/// Warn-only headroom floor: agent builds die on ENOSPC well before literal
/// zero, so surface the pressure while there is still room to act. A warning
/// (never a refusal) keeps a conservative threshold from blocking normal work.
const LOW_DISK_WARN_BYTES: u64 = 1024 * 1024 * 1024;

fn low_disk_warning_at(available: u64, threshold: u64, dir: &std::path::Path) -> Option<String> {
    (available < threshold).then(|| {
        format!(
            "disk space low: {}MB available on the filesystem holding {} — heavy commands may fail with ENOSPC; reclaim Rust target/ build dirs, temp scratch, or orphaned worktrees before starting large builds",
            available / (1024 * 1024),
            dir.display(),
        )
    })
}

/// Probe both the working directory and the temp filesystem (worktrees and
/// scratch land there) and return whichever has the least headroom.
fn tightest_disk(dir: &std::path::Path) -> Option<(u64, std::path::PathBuf)> {
    let temp = std::env::temp_dir();
    [dir, temp.as_path()]
        .into_iter()
        .filter_map(|probe| available_disk_bytes(probe).map(|bytes| (bytes, probe.to_path_buf())))
        .min_by_key(|(bytes, _)| *bytes)
}

/// Warn about the working or temp filesystem, whichever has the least
/// headroom.
pub fn low_disk_warning(dir: &std::path::Path) -> Option<String> {
    let (available, tightest) = tightest_disk(dir)?;
    low_disk_warning_at(available, LOW_DISK_WARN_BYTES, &tightest)
}

pub mod reclaim;

/// Below this floor the run is refused outright: work started here dies on
/// ENOSPC mid-flight anyway, and the refusal names what to reclaim. The gap
/// between the two thresholds separates "warn and continue" from hard-stop.
pub(crate) const HARD_MIN_DISK_BYTES: u64 = 128 * 1024 * 1024;

pub(crate) fn disk_critical_error(
    available: u64,
    floor: u64,
    dir: &std::path::Path,
) -> Option<io::Error> {
    (available < floor).then(|| {
        io::Error::new(
            io::ErrorKind::StorageFull,
            format!(
                "refusing to run: only {}MB left on the filesystem holding {} — free disk space first (reclaim Rust target/ build dirs, temp scratch, or orphaned worktrees)",
                available / (1024 * 1024),
                dir.display(),
            ),
        )
    })
}

/// Hard-stop preflight at the shared execution chokepoint.
///
/// `command` is admitted below the floor when it can only look or only free
/// ([`reclaim::frees_or_looks`]). The refusal's own message names what to
/// reclaim, and this chokepoint is every run a session has — without the
/// exception the advice is unfollowable: no `df` to find the full disk, no
/// `du` to find the big directory, no `rm` to remove it. A session at 126 MB
/// was refused a bare `df -h` here and died on ENOSPC in the next breath.
fn refuse_when_disk_critical(cwd: &std::path::Path, command: &str) -> io::Result<()> {
    match tightest_disk(cwd).and_then(|(available, tightest)| {
        disk_critical_error(available, HARD_MIN_DISK_BYTES, &tightest)
    }) {
        Some(_) if reclaim::frees_or_looks(command) => Ok(()),
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Merge a low-disk warning into an output that does not already carry a
/// stronger safety warning.
fn attach_disk_warning(
    mut output: BashCommandOutput,
    warning: Option<String>,
) -> BashCommandOutput {
    if output.safety_warning.is_none() {
        output.safety_warning = warning;
    }
    output
}

/// Executes a shell command with the requested sandbox settings.
///
/// Background commands (`run_in_background: true`) on this entry point keep
/// the legacy fire-and-forget behavior (PID returned, output discarded). The
/// tool path uses [`execute_bash_with_tasks`] so background runs register in
/// the session `TaskRegistry` and stay observable via `TaskOutput`.
pub fn execute_bash(input: BashCommandInput) -> io::Result<BashCommandOutput> {
    execute_bash_with_tasks(input, None, None)
}

/// [`execute_bash`] plus an optional task registry for background runs.
///
/// With a registry, `run_in_background: true` creates a real task: stdout and
/// stderr stream into the task's output log, `backgroundTaskId` is the
/// **task id** (`task_…`) that `TaskOutput` accepts, and `TaskStop`
/// terminates the process (a watcher thread observes the `Stopped` status).
/// This closes the old design gap where the tool returned a bare OS PID that
/// no other tool could look up — with the output already discarded.
// The dispatch reads as one unit (validation → preflight → three exit paths);
// splitting it would thread five locals through helper signatures.
#[allow(clippy::too_many_lines)]
pub fn execute_bash_with_tasks(
    input: BashCommandInput,
    tasks: Option<&crate::task_registry::TaskRegistry>,
    session_id: Option<&str>,
) -> io::Result<BashCommandOutput> {
    // Safety backstop (goal G8): refuse the catastrophic command set at the
    // single execution chokepoint — in every permission mode and even on the
    // paths that bypass the permission enforcer (workflow check commands,
    // enforcer-less dispatch). `check_destructive` is the single source of
    // truth; the enforcer surfaces the same block as a clean PermissionDenied
    // when it is wired (`PermissionEnforcer::check_bash`).
    if let crate::bash_validation::ValidationResult::Block { reason } =
        crate::bash_validation::check_destructive(&input.command)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refused to run a catastrophic command — {reason}"),
        ));
    }
    // The kill guard (t-80732), at the same chokepoint for the same reason: a
    // signal to the window or a process it started is refused in every mode
    // and on every path. A question for a person is the permission layer's
    // to ask (`PermissionPolicy`), so it goes ahead here — save in a pane the
    // ledger summoned as a worker, which nobody watches, where no path can
    // have asked it.
    if let Some(refused) =
        crate::kill_guard::refused_where_it_runs(crate::kill_guard::Shell::Bash, &input.command)
    {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, refused));
    }

    // A per-agent tool context can pin the working directory (worktree
    // isolation); absent that, fall back to the live process cwd so the
    // default behavior is unchanged.
    let cwd = match input.cwd.clone() {
        Some(dir) => dir,
        None => env::current_dir()?,
    };
    let sandbox_status = sandbox_status_for_cwd(&cwd);
    // Disk preflight at the shared chokepoint: every agent/workflow bash run
    // funnels through here, so ENOSPC pressure is surfaced BEFORE the long
    // build that would otherwise die on it — a warning with headroom left,
    // a refusal below the critical floor.
    let low_disk = low_disk_warning(&cwd);
    refuse_when_disk_critical(&cwd, &input.command)?;

    if input.run_in_background.unwrap_or(false) {
        let mut command = prepare_command(&input.command, &cwd, &sandbox_status, false, input.run_as_allowed)?;

        // Registry-integrated path: the background run becomes a real task so
        // `TaskOutput` and `TaskStop` work on it.
        if let Some(registry) = tasks {
            let (task_id, started) = registry
                .spawn_background_process(
                    command,
                    &input.command,
                    crate::background_log::BACKGROUND_BASH,
                    session_id,
                )
                .map_err(|error| classify_enospc(error, &cwd))?;

            return Ok(BashCommandOutput {
                stdout: started,
                stderr: String::new(),
                raw_output_path: None,
                interrupted: false,
                is_image: None,
                background_task_id: Some(task_id),
                background_output_held: None,
                backgrounded_by_user: Some(false),
                assistant_auto_backgrounded: Some(false),
                return_code_interpretation: None,
                no_output_expected: Some(false),
                structured_content: None,
                persisted_output_path: None,
                persisted_output_size: None,
                sandbox_status: Some(sandbox_status),
                safety_warning: low_disk,
                log_as_printed: false,
            });
        }

        // Legacy fire-and-forget (no registry in scope): PID only, output
        // discarded. Internal callers that never poll keep this contract.
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| classify_enospc(error, &cwd))?;

        return Ok(BashCommandOutput {
            stdout: String::new(),
            stderr: String::new(),
            raw_output_path: None,
            interrupted: false,
            is_image: None,
            background_task_id: Some(child.id().to_string()),
            background_output_held: None,
            backgrounded_by_user: Some(false),
            assistant_auto_backgrounded: Some(false),
            return_code_interpretation: None,
            no_output_expected: Some(true),
            structured_content: None,
            persisted_output_path: None,
            persisted_output_size: None,
            sandbox_status: Some(sandbox_status),
            safety_warning: low_disk,
            log_as_printed: false,
        });
    }

    // The handle owns registry cleanup on every exit path. Reader tasks get
    // cloneable writers, while this guard remains on the dispatch thread until
    // the foreground command has completed, timed out, or unwound.
    let live_output = crate::live_output::register(crate::live_output::dispatch_key().as_deref());
    let live_writer = live_output.writer();

    // Commit-ownership ledger: snapshot HEAD around the foreground command so
    // any transition (commit, rebase, merge, reset — observation, not command
    // parsing) is attributed to THIS session. Drop-based, so every exit path
    // below records. Background runs are skipped: their HEAD movement has no
    // bounded observation window.
    let _head_scope = crate::commit_ledger::HeadTransitionScope::begin(session_id, &cwd);

    // A promoted child and its pipes need the same IO driver after this call
    // returns, even when the caller used a short-lived or current-thread runtime.
    let runtime = shell_runtime()?;
    let run = execute_bash_async(input, sandbox_status, cwd, live_writer, tasks.cloned(), session_id);
    let result = match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread => {
            std::thread::scope(|scope| scope.spawn(|| runtime.block_on(run)).join())
                .map_err(|_| io::Error::other("bash execution thread panicked"))?
        }
        Ok(_) => tokio::task::block_in_place(|| runtime.block_on(run)),
        Err(_) => runtime.block_on(run),
    };
    result.map(|output| attach_disk_warning(output, low_disk))
}

/// If the shell exited and a background writer still has the pipes at the
/// end of the grace, return the shell's output and exit and keep the writer.
// The run reads as one unit (spawn → read → reap → three endings).
#[allow(clippy::too_many_lines)]
async fn execute_bash_async(
    input: BashCommandInput,
    sandbox_status: SandboxStatus,
    cwd: std::path::PathBuf,
    live_output: crate::live_output::LiveOutputWriter,
    tasks: Option<TaskRegistry>,
    owner_session: Option<&str>,
) -> io::Result<BashCommandOutput> {
    let mut command = prepare_tokio_command(&input.command, &cwd, &sandbox_status, true, input.run_as_allowed)?;

    // Stream stdout/stderr instead of `command.output()` (which buffers the
    // entire payload before we get a chance to truncate). With unbounded
    // buffering a `find /` or `cat huge.log` could consume GB of RAM. `read_capped`
    // keeps memory bounded to `MAX_OUTPUT_BYTES + TAIL_OUTPUT_BYTES` per stream
    // (head buffer + trailing ring) and silently drains the overflow so the child
    // doesn't block on a full pipe — `render_capped` then keeps both the head and
    // the tail (where errors live) instead of head-only.
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| classify_enospc(error, &cwd))?;

    // Captured before `child` is borrowed by the collect future. On Unix this is
    // the process-group leader's pid (== pgid), used to reap the whole tree on a
    // timeout below.
    let child_pid = child.id();

    // Publish the group for the duration of the run so a user cancel (Esc once)
    // can reap it. Dropped on every exit path below, including the timeout
    // branch that reaps the group itself.
    #[cfg(unix)]
    let mut foreground_group = ForegroundBashGroup::register(owner_session, child_pid);
    #[cfg(not(unix))]
    let _ = &owner_session;
    let mut to_background = tasks.as_ref().map(TaskRegistry::foreground_run);

    let mut stdout_reader = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("child stdout pipe missing"))?;
    let mut stderr_reader = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("child stderr pipe missing"))?;
    // What each stream has delivered, kept outside the read so a run that
    // returns while a process still holds its pipes keeps what was read.
    let mut stdout_cap = CappedStream::new(MAX_OUTPUT_BYTES, TAIL_OUTPUT_BYTES);
    let mut stderr_cap = CappedStream::new(MAX_OUTPUT_BYTES, TAIL_OUTPUT_BYTES);
    // Box::pin the join future: it nests three sub-futures plus their
    // buffers (~16 KB on the stack). Heap-allocating it once keeps this large
    // frame off the caller's stack and avoids repeated moves while `timeout`
    // polls it, instead of carrying the whole future by value.
    // One spill for both streams, in arrival order; it touches the disk only
    // once a stream outgrows the in-memory cap (see `RawSpill`).
    let spill = RawSpill::shared();
    let collect_all = Box::pin(async {
        let streams = async {
            tokio::join!(
                read_capped(
                    &mut stdout_reader,
                    &mut stdout_cap,
                    live_output.clone(),
                    crate::live_output::LiveOutputWriter::append_stdout,
                    &spill,
                    SpillStream::Stdout,
                ),
                read_capped(
                    &mut stderr_reader,
                    &mut stderr_cap,
                    live_output,
                    crate::live_output::LiveOutputWriter::append_stderr,
                    &spill,
                    SpillStream::Stderr,
                ),
            )
        };
        // Both streams to their end — unless the leader has exited and a
        // process it left running still holds them past the grace
        // (`held_after_its_leader`): `None`, and the run keeps that process
        // below (`drain_held_pipes`).
        let (out, err) = tokio::select! {
            biased;
            streams = streams => streams,
            () = held_after_its_leader(child_pid) => return Ok::<_, io::Error>(None),
        };
        let status = reap_run_leader(&mut child, child_pid).await;
        out?;
        err?;
        status.map(Some)
    });

    // The deadline is unconditional: a model-supplied `timeout` (ms) stays
    // authoritative, but its absence — or an implausibly small value, almost
    // always a ms/s unit slip like `timeout: 10` that would SIGKILL the command
    // before it spawns — falls back to the default instead of an instant or
    // unbounded await, so neither a slow-but-alive child nor a bogus deadline
    // can wedge the run. `run_in_background` commands early-return above and
    // stay exempt.
    let effective_timeout_ms = resolve_bash_timeout_ms(input.timeout);
    // Ended before it is read, so the read's borrows of the child, its pipes
    // and what they delivered are given back. `Err` is a run that has not
    // ended: `true` when the person moved it to the background, `false` at
    // the deadline.
    let ended = tokio::select! {
        biased;
        ended = timeout(Duration::from_millis(effective_timeout_ms), collect_all) => ended.map_err(|_| false),
        () = async {
            if let Some(asked) = &mut to_background {
                let _ = asked.changed().await;
            } else {
                std::future::pending::<()>().await;
            }
        } => Err(true),
    };
    let ((status, cancelled), held_output) = match ended {
        Ok(Ok(Some(status))) => (status, false),
        Ok(Err(error)) => return Err(error),
        // Its leader exited while a process it left running still held its
        // output (`Ok(None)`): that process keeps running.
        Ok(Ok(None)) => {
            let status = reap_run_leader(&mut child, child_pid).await?;
            let held_output = !status.1;
            #[cfg(unix)]
            if held_output {
                drain_held_pipes(
                    stdout_reader.into_owned_fd()?,
                    stderr_reader.into_owned_fd()?,
                    tasks.as_ref().map(TaskRegistry::held_output_scope),
                )?;
            }
            (status, held_output)
        }
        Err(by_person) => {
            if let (Some(registry), Some(pid)) = (tasks, child_pid) {
                // A cancel that already sent TERM still owns the group through KILL.
                #[cfg(unix)]
                let can_promote = foreground_group.release_running();
                #[cfg(not(unix))]
                let can_promote = true;
                if can_promote {
                    let raw_output_path = spill_path(spill);
                    let stdout = stdout_cap.render(raw_output_path.as_deref());
                    let stderr = stderr_cap.render(raw_output_path.as_deref());
                    child.stdout = Some(stdout_reader);
                    child.stderr = Some(stderr_reader);
                    let (task_id, advice) = promoted::start(
                        registry, owner_session, &input.command, child, pid,
                        [stdout_cap.prefix_for_task(&stdout), stderr_cap.prefix_for_task(&stderr)],
                    )?;
                    let separator = if stderr.is_empty() || stderr.ends_with('\n') { "" } else { "\n" };
                    let moved = if by_person {
                        format!("The person moved this command to the background. Continuing as background task {task_id}.")
                    } else {
                        format!("Foreground timeout of {effective_timeout_ms} ms reached. Continuing as background task {task_id}.")
                    };
                    return Ok(BashCommandOutput {
                        stdout,
                        stderr: format!("{stderr}{separator}{moved} {advice}"),
                        raw_output_path,
                        background_task_id: Some(task_id),
                        backgrounded_by_user: Some(by_person),
                        assistant_auto_backgrounded: Some(!by_person),
                        no_output_expected: Some(false),
                        sandbox_status: Some(sandbox_status),
                        ..BashCommandOutput::default()
                    });
                }
            }
            end_cut_run(child_pid, &spill).await;
            let stderr = timeout_stderr_with_background_advice(effective_timeout_ms, None);
            return Ok(cut_output(stderr, sandbox_status));
        }
    };

    let raw_output_path = spill_path(spill);
    let stdout = stdout_cap.render(raw_output_path.as_deref());
    let mut stderr = stderr_cap.render(raw_output_path.as_deref());
    let no_output_expected = Some(stdout.trim().is_empty() && stderr.trim().is_empty());
    if held_output {
        if !stderr.is_empty() && !stderr.ends_with('\n') {
            stderr.push('\n');
        }
        stderr.push_str(KEPT_HELD_NOTE);
    }
    let return_code_interpretation = if cancelled {
        Some(String::from("cancelled"))
    } else {
        match status.code() {
            Some(0) => None,
            Some(code) => Some(CommandEnding::exit_word(code)),
            // A signal is a failure even though ExitStatus has no numeric code.
            None => Some(String::from("signal")),
        }
    };

    Ok(BashCommandOutput {
        stdout,
        stderr,
        raw_output_path,
        interrupted: cancelled,
        is_image: None,
        background_task_id: None,
        background_output_held: held_output.then_some(true),
        backgrounded_by_user: None,
        assistant_auto_backgrounded: None,
        return_code_interpretation,
        no_output_expected,
        structured_content: None,
        persisted_output_path: None,
        persisted_output_size: None,
        sandbox_status: Some(sandbox_status),
        safety_warning: None,
        log_as_printed: false,
    })
}

/// The shell's output stops here, but the process holding the pipes lives on.
pub(crate) const KEPT_HELD_NOTE: &str = "The shell exited; a process it left running in the background still holds this command's output, so it keeps running and what it writes from now on is not shown.";

/// Older stored results carried the notice without the structured field.
pub(crate) fn has_held_background_output(value: &serde_json::Value) -> bool {
    value.get("backgroundOutputHeld").and_then(serde_json::Value::as_bool) == Some(true)
        || value.get("stderr").and_then(serde_json::Value::as_str)
            .and_then(|stderr| stderr.lines().last()) == Some(KEPT_HELD_NOTE)
}

/// One IO worker for all held runs. Each pipe is dropped at EOF or when its
/// session closes. Closing a live pipe earlier could send SIGPIPE
/// to a background process on its next write.
#[cfg(unix)]
fn drain_held_pipes(
    stdout: std::os::fd::OwnedFd,
    stderr: std::os::fd::OwnedFd,
    mut scope: Option<tokio::sync::watch::Receiver<bool>>,
) -> io::Result<()> {
    use tokio::net::unix::pipe::Receiver;

    async fn discard(mut pipe: Receiver) {
        let _ = tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await;
    }

    let runtime = shell_runtime()?;
    let (stdout, stderr) = {
        let _entered = runtime.enter();
        (Receiver::from_owned_fd(stdout)?, Receiver::from_owned_fd(stderr)?)
    };
    runtime.spawn(async move {
        tokio::select! {
            biased;
            () = async {
                if let Some(scope) = &mut scope {
                    let _ = scope.wait_for(|closed| *closed).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {},
            () = async { tokio::join!(discard(stdout), discard(stderr)); } => {},
        }
    });
    Ok(())
}

fn shell_runtime() -> io::Result<&'static tokio::runtime::Runtime> {
    static DRAINER: OnceLock<io::Result<tokio::runtime::Runtime>> = OnceLock::new();
    DRAINER.get_or_init(|| {
        Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("zo-bash-io")
            .enable_all()
            .build()
    })
    .as_ref()
    .map_err(|error| io::Error::new(error.kind(), error.to_string()))
}

/// Ends the group of a cut run while its leader is still registered, so the
/// grandchildren it backgrounded are reaped too, and gives up its spill.
/// Dropping the run's `child` afterwards triggers `kill_on_drop` as the leader
/// backstop (WI-G).
async fn end_cut_run(child_pid: Option<u32>, spill: &Mutex<RawSpill>) {
    #[cfg(unix)]
    end_registered_group(child_pid).await;
    #[cfg(windows)]
    end_process_tree(child_pid).await;
    spill.lock().unwrap_or_else(PoisonError::into_inner).give_up();
}

/// The result of a run its deadline cut: no streams, `stderr` saying why and
/// what to do instead, and `interrupted` so the caller knows nothing finished.
fn cut_output(stderr: String, sandbox_status: SandboxStatus) -> BashCommandOutput {
    BashCommandOutput {
        stderr,
        interrupted: true,
        return_code_interpretation: Some(CommandEnding::timed_out_word()),
        no_output_expected: Some(true),
        sandbox_status: Some(sandbox_status),
        ..BashCommandOutput::default()
    }
}

/// The spill file's path once both readers have let go of it, or `None` when
/// the run fit in memory or the spill was given up.
fn spill_path(spill: Arc<Mutex<RawSpill>>) -> Option<String> {
    Arc::try_unwrap(spill)
        .ok()
        .map(|spill| spill.into_inner().unwrap_or_else(PoisonError::into_inner))
        .and_then(RawSpill::finish)
        .map(|path| path.display().to_string())
}

fn load_sandbox_config(cwd: &std::path::Path) -> SandboxConfig {
    ConfigLoader::default_for(cwd).load().map_or_else(
        |_| SandboxConfig::default(),
        |runtime_config| runtime_config.sandbox().clone(),
    )
}

struct CachedSandboxConfig {
    cwd: PathBuf,
    config_home: Option<std::ffi::OsString>,
    config: SandboxConfig,
}

fn sandbox_status_for_config(config: &SandboxConfig, cwd: &std::path::Path) -> SandboxStatus {
    let roots = crate::file_ops::additional_workspace_roots();
    let (filesystem_mode_override, allowed_mounts_override) = if roots.is_empty() {
        (None, None)
    } else {
        let mut mounts = config.allowed_mounts.clone();
        mounts.extend(roots.iter().map(|root| root.to_string_lossy().into_owned()));
        let mode = if config.filesystem_mode.unwrap_or_default() == FilesystemIsolationMode::Off {
            None
        } else {
            Some(FilesystemIsolationMode::AllowList)
        };
        (mode, Some(mounts))
    };
    let request = config.resolve_request(
        None,
        None,
        None,
        filesystem_mode_override,
        allowed_mounts_override,
    );
    resolve_sandbox_status_for_request_with_macos_seatbelt(
        &request,
        cwd,
        config.macos_seatbelt.unwrap_or(false),
    )
}

fn sandbox_status_for_cwd(cwd: &std::path::Path) -> SandboxStatus {
    static CACHED_SANDBOX_CONFIG: OnceLock<Mutex<Option<CachedSandboxConfig>>> = OnceLock::new();

    let config_home = env::var_os("ZO_CONFIG_HOME");
    let cache = CACHED_SANDBOX_CONFIG.get_or_init(|| Mutex::new(None));
    let config = {
        let mut guard = cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cached) = guard.as_ref() {
            if cached.cwd == cwd && cached.config_home == config_home {
                cached.config.clone()
            } else {
                let loaded = load_sandbox_config(cwd);
                *guard = Some(CachedSandboxConfig {
                    cwd: cwd.to_path_buf(),
                    config_home,
                    config: loaded.clone(),
                });
                loaded
            }
        } else {
            let loaded = load_sandbox_config(cwd);
            *guard = Some(CachedSandboxConfig {
                cwd: cwd.to_path_buf(),
                config_home,
                config: loaded.clone(),
            });
            loaded
        }
    };
    sandbox_status_for_config(&config, cwd)
}

/// User-declared `settings.env`, cached once per process exactly like
/// [`sandbox_status_for_input`]'s sandbox config. Injected into every bash child
/// so an `env` block in settings.json actually reaches the shell (CC parity)
/// instead of only being surfaced by `/config env`. Cache keyed off the first
/// bash call's `cwd`, matching the sandbox cache's single-workspace assumption.
fn cached_settings_env(cwd: &std::path::Path) -> &'static BTreeMap<String, String> {
    static CACHED_SETTINGS_ENV: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    CACHED_SETTINGS_ENV.get_or_init(|| {
        ConfigLoader::default_for(cwd).load().map_or_else(
            |_| BTreeMap::new(),
            |runtime_config| runtime_config.env().clone(),
        )
    })
}

/// How a command the tool proved runs ([`BashCommandInput::run_as_allowed`],
/// t-132606): the programs it was read with, and no code it was not.
///
/// - A shell found on [`Self::path`], started with no start-up file
///   ([`crate::sandbox::plain_shell_args`]): a profile's function or alias
///   (`cat() {…}`, even an `unset() {…}`) and its `PATH` never reach it.
/// - `PATH` cut to absolute folders outside the ones the session writes in
///   ([`crate::sandbox::path_outside`]): a `cat` the session wrote into its
///   own folder, or into one `PATH` names by its absolute path, is not the
///   one it runs. With no folder left it does not run.
/// - Out of its environment, what names code the shell or a program runs
///   beside the command ([`Self::KEPT_OUT`], and exported functions).
struct RunAsRead {
    shell: std::path::PathBuf,
    path: std::ffi::OsString,
}

impl RunAsRead {
    /// `BASH_ENV` and `ENV` name a file a shell runs before the command, and
    /// `RIPGREP_CONFIG_PATH` options `rg` reads beside the ones it was proven
    /// with (`--pre` runs a program on every file it searches).
    const KEPT_OUT: [&'static str; 3] = ["BASH_ENV", "ENV", "RIPGREP_CONFIG_PATH"];

    /// The shell and `PATH` for a command run as read in `cwd`, from the
    /// `PATH` the command would otherwise get (the settings', else the one
    /// that reaches the ledger's command, else this process's), or why it
    /// cannot run.
    fn in_folder(cwd: &std::path::Path) -> io::Result<Self> {
        let given = cached_settings_env(cwd)
            .get("PATH")
            .map(std::ffi::OsString::from)
            .or_else(|| orchestration_path().cloned())
            .or_else(|| env::var_os("PATH"))
            .unwrap_or_default();
        let mut written = vec![cwd.to_path_buf()];
        written.extend(crate::file_ops::additional_workspace_roots());
        let refused = |what: &str| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("not run: a command proven read-only runs only programs found outside the folders this session writes in, and PATH holds {what}"),
            )
        };
        let path = crate::sandbox::path_outside(&given, &written)
            .ok_or_else(|| refused("no folder outside them"))?;
        let shell = crate::sandbox::shell_on(&path).ok_or_else(|| refused("no shell outside them"))?;
        Ok(Self { shell, path })
    }

    /// What its shell is started with, for `command`.
    fn shell_args(&self, command: &str) -> Vec<String> {
        crate::sandbox::plain_shell_args(&self.shell, command)
    }

    /// A sandbox launcher's arguments with its shell and the shell's
    /// arguments made this one's: the launcher ends in [`crate::sandbox::tool_shell`]
    /// and its arguments.
    fn launcher_args(&self, launcher: Vec<String>, command: &str) -> Vec<String> {
        let mut args: Vec<String> = launcher
            .into_iter()
            .take_while(|arg| arg.as_str() != crate::sandbox::tool_shell())
            .collect();
        args.push(self.shell.to_string_lossy().into_owned());
        args.extend(self.shell_args(command));
        args
    }

    /// The names it keeps out of the environment: [`Self::KEPT_OUT`], and
    /// every exported function (`BASH_FUNC_name%%`) in this process's
    /// environment or the settings'.
    fn kept_out(cwd: &std::path::Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<std::ffi::OsString> =
            Self::KEPT_OUT.into_iter().map(std::ffi::OsString::from).collect();
        names.extend(
            env::vars_os()
                .map(|(name, _)| name)
                .chain(cached_settings_env(cwd).keys().map(std::ffi::OsString::from))
                .filter(|name| name.to_string_lossy().starts_with("BASH_FUNC_")),
        );
        names
    }
}

/// `PATH` for a shell child, reaching the window's installed ledger command
/// (`zerocode-orc`) when nothing put its folder on this process's `PATH`: an
/// agent typed into a plain shell pane is granted its team by file, and that
/// shell never had the folder. Read once, like [`cached_settings_env`]: this
/// process's endpoint and `PATH` do not change while it runs.
fn orchestration_path() -> Option<&'static std::ffi::OsString> {
    static ORCHESTRATION_PATH: OnceLock<Option<std::ffi::OsString>> = OnceLock::new();
    ORCHESTRATION_PATH
        .get_or_init(|| {
            let endpoint = env::var_os(zerocode_core::hook::ENDPOINT_ENV)?;
            zerocode_core::agent_shims::path_reaching_orchestration(
                &env::var_os("PATH").unwrap_or_default(),
                std::path::Path::new(&endpoint),
                cfg!(windows),
            )
        })
        .as_ref()
}

/// Environment that pins child processes to non-interactive credential flow.
///
/// The bash tool runs inside a TUI whose renderer owns the terminal. A command
/// that needs credentials — classically `git push` over HTTPS — otherwise opens
/// the *controlling terminal* (`/dev/tty`) directly to print `Username for
/// 'https://github.com':` and read the answer. Because `Stdio::null()` only
/// redirects the inherited stdin (not `/dev/tty`), that prompt lands straight on
/// the ratatui frame: it garbles in-flight glyphs (CJK / box-drawing break) and
/// silently steals keystrokes while the command hangs forever waiting on input.
///
/// `GIT_TERMINAL_PROMPT=0` makes git fail fast to *stderr* (captured) with
/// "terminal prompts disabled" instead of touching the terminal; `GCM_INTERACTIVE`
/// stops Git Credential Manager from popping its own prompt. Legitimate
/// non-interactive auth (token-in-URL, credential helper, ssh-agent) is
/// untouched — only the dead-end interactive path is closed.
const NONINTERACTIVE_ENV: &[(&str, &str)] = &[
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GCM_INTERACTIVE", "never"),
    (TOOL_CHILD_ENV, "1"),
];

/// Set on every child of zo's shell tool: what runs there was started by a
/// model, and `zo settings trust-local` refuses to record a folder's local
/// settings as the person's from it (153).
pub const TOOL_CHILD_ENV: &str = "ZO_TOOL_CHILD";

/// Git environment variables that silently redirect *every* git invocation at a
/// different repository. Stripped from every shell child so an inherited
/// `GIT_DIR`/`GIT_WORK_TREE` — leaked from the parent process, or from a
/// worktree-isolated agent's environment — cannot reach another checkout. Only
/// the *inherited* value is removed (before `settings.env` and the login
/// profile run), so a user that re-exports them from their own config is still
/// respected.
const STRIPPED_GIT_ENV: &[&str] = &["GIT_DIR", "GIT_WORK_TREE"];

/// A todo-store override (`ZO_TODO_STORE`) given to THIS zo is this process's
/// own: every session in it keeps its plan there instead of in its per-session
/// store (`runtime::todo_store`). Inherited by a shell it would leak into any
/// `zo` launched from that shell, which would then read (and rewrite) this
/// process's plan instead of keeping its own. Stripped like
/// [`STRIPPED_GIT_ENV`]: only the inherited value is removed, so
/// `ZO_TODO_STORE=x zo …` written inline in the command, `settings.env`, or a
/// profile re-export still applies.
const STRIPPED_SESSION_SCOPE_ENV: &[&str] = &["ZO_TODO_STORE"];

/// Apply [`NONINTERACTIVE_ENV`] and detach stdin so no child can reach the
/// controlling terminal to prompt. Generic over the env/stdin surface shared by
/// `std` and `tokio` `Command`s.
fn harden_noninteractive_std(prepared: &mut Command) {
    prepared.envs(NONINTERACTIVE_ENV.iter().copied());
    prepared.stdin(Stdio::null());
}

fn harden_noninteractive_tokio(prepared: &mut TokioCommand) {
    prepared.envs(NONINTERACTIVE_ENV.iter().copied());
    prepared.stdin(Stdio::null());
}

/// `command` prepared to run in `cwd` under the sandbox `sandbox_status`
/// asks for; `as_read` runs it as a command the tool proved ([`RunAsRead`]).
fn prepare_command(
    command: &str,
    cwd: &std::path::Path,
    sandbox_status: &SandboxStatus,
    create_dirs: bool,
    as_read: bool,
) -> io::Result<Command> {
    fail_closed_if_sandbox_unavailable(sandbox_status)?;
    let read = as_read.then(|| RunAsRead::in_folder(cwd)).transpose()?;
    if create_dirs {
        prepare_sandbox_dirs(cwd);
    }

    let mut prepared = if let Some(launcher) = wrap_sandbox_command(command, cwd, sandbox_status) {
        let mut prepared = Command::new(launcher.program);
        match &read {
            Some(read) => prepared.args(read.launcher_args(launcher.args, command)),
            None => prepared.args(launcher.args),
        };
        prepared.current_dir(cwd);
        prepared.envs(launcher.env);
        prepared
    } else {
        let mut prepared = if let Some(read) = &read {
            let mut prepared = Command::new(&read.shell);
            prepared.args(read.shell_args(command));
            prepared
        } else {
            let mut prepared = Command::new(crate::sandbox::tool_shell());
            prepared.args(crate::sandbox::tool_shell_args(command));
            prepared
        };
        prepared.current_dir(cwd);
        if sandbox_status.home_tmp_redirected {
            let (home, tmp) = sandbox_scratch_dirs(cwd);
            prepared.env("HOME", home);
            prepared.env("TMPDIR", tmp);
        }
        prepared
    };
    // Drop inherited GIT_DIR/GIT_WORK_TREE before settings.env re-adds any, so a
    // leaked value can't silently redirect git while an explicit user override
    // still applies.
    for var in STRIPPED_GIT_ENV.iter().chain(STRIPPED_SESSION_SCOPE_ENV) {
        prepared.env_remove(var);
    }
    // The ledger command's folder before settings.env, so a PATH set there
    // still wins.
    prepared.envs(orchestration_path().map(|path| ("PATH", path)));
    // User settings.env first, so the non-interactive safety vars applied by
    // `harden_*` (GIT_TERMINAL_PROMPT/GCM_INTERACTIVE) always win and a stray
    // settings.env can't re-open the /dev/tty prompt that corrupts the TUI.
    prepared.envs(cached_settings_env(cwd));
    harden_noninteractive_std(&mut prepared);
    if let Some(read) = read {
        for name in RunAsRead::kept_out(cwd) {
            prepared.env_remove(name);
        }
        prepared.env("PATH", read.path);
    }
    Ok(prepared)
}

/// [`prepare_command`] for the foreground's `tokio` run.
fn prepare_tokio_command(
    command: &str,
    cwd: &std::path::Path,
    sandbox_status: &SandboxStatus,
    create_dirs: bool,
    as_read: bool,
) -> io::Result<TokioCommand> {
    fail_closed_if_sandbox_unavailable(sandbox_status)?;
    let read = as_read.then(|| RunAsRead::in_folder(cwd)).transpose()?;
    if create_dirs {
        prepare_sandbox_dirs(cwd);
    }

    let mut prepared = if let Some(launcher) = wrap_sandbox_command(command, cwd, sandbox_status) {
        let mut prepared = TokioCommand::new(launcher.program);
        match &read {
            Some(read) => prepared.args(read.launcher_args(launcher.args, command)),
            None => prepared.args(launcher.args),
        };
        prepared.current_dir(cwd);
        prepared.envs(launcher.env);
        prepared
    } else {
        let mut prepared = if let Some(read) = &read {
            let mut prepared = TokioCommand::new(&read.shell);
            prepared.args(read.shell_args(command));
            prepared
        } else {
            let mut prepared = TokioCommand::new(crate::sandbox::tool_shell());
            prepared.args(crate::sandbox::tool_shell_args(command));
            prepared
        };
        prepared.current_dir(cwd);
        if sandbox_status.home_tmp_redirected {
            let (home, tmp) = sandbox_scratch_dirs(cwd);
            prepared.env("HOME", home);
            prepared.env("TMPDIR", tmp);
        }
        prepared
    };
    // Drop inherited GIT_DIR/GIT_WORK_TREE before settings.env (see
    // `prepare_command`), so a leaked value can't silently redirect git.
    for var in STRIPPED_GIT_ENV.iter().chain(STRIPPED_SESSION_SCOPE_ENV) {
        prepared.env_remove(var);
    }
    // The ledger command's folder before settings.env (see `prepare_command`).
    prepared.envs(orchestration_path().map(|path| ("PATH", path)));
    // User settings.env first (see `prepare_command`): safety hardening wins.
    prepared.envs(cached_settings_env(cwd));
    harden_noninteractive_tokio(&mut prepared);
    if let Some(read) = read {
        for name in RunAsRead::kept_out(cwd) {
            prepared.env_remove(name);
        }
        prepared.env("PATH", read.path);
    }
    // Make the child its own process-group leader so a timeout/cancel can signal
    // the whole tree (`kill -- -pgid`), not just the direct child. Without this,
    // `kill_on_drop` SIGKILLs only the `sh`/`unshare` pid and any backgrounded
    // grandchildren orphan (WI-G). Unix-only; Windows keeps `kill_on_drop` and
    // ends the tree at a timeout with `end_process_tree`.
    #[cfg(unix)]
    prepared.process_group(0);
    Ok(prepared)
}

/// Live foreground bash process groups, keyed by the session that owns them.
///
/// Exists so a user cancel ("Esc once cancels the running tool") can actually
/// reap a wedged command instead of only synthesizing a tool result over a
/// process that keeps burning the machine. Only *foreground* runs register:
/// background runs already have a real kill route (`TaskStop` →
/// [`crate::task_registry::TaskRegistry::stop`]) and must survive an Esc, since
/// backgrounding is exactly how the user says "keep this alive".
///
/// Keyed by session so a parent's Esc cannot reach into an unrelated session's
/// command running concurrently in the same process (background agent workers
/// outlive the turn that spawned them). `None` is its own key, not a wildcard.
///
/// `(owning session id, process-group leader pid, termination state)`.
#[cfg(unix)]
type ForegroundBashGroups = Mutex<Vec<(Option<String>, u32, GroupTermination)>>;

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum GroupTermination {
    Running,
    Terminating,
    Cancelled,
}

#[cfg(unix)]
static FOREGROUND_BASH_GROUPS: OnceLock<ForegroundBashGroups> = OnceLock::new();

/// This process ends: a command that starts from now on is ended at once.
#[cfg(unix)]
static ENDING: AtomicBool = AtomicBool::new(false);

/// The same for a command of a conversation, a helper's included.
#[cfg(unix)]
static CONVERSATIONS_ENDING: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
fn foreground_bash_groups() -> &'static ForegroundBashGroups {
    FOREGROUND_BASH_GROUPS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Registration bracket for a live foreground process group.
///
/// RAII rather than paired calls: `execute_bash_async` has a timeout branch, an
/// error branch and a success branch, and a missed unregister would leave a
/// recycled pid in the table for a later Esc to signal — i.e. kill an innocent
/// process.
#[cfg(unix)]
struct ForegroundBashGroup {
    pid: Option<u32>,
}

#[cfg(unix)]
impl ForegroundBashGroup {
    fn register(owner: Option<&str>, pid: Option<u32>) -> Self {
        if let Some(pid) = pid {
            let mut groups = foreground_bash_groups()
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            groups.push((owner.map(ToOwned::to_owned), pid, GroupTermination::Running));
            if ENDING.load(Ordering::Relaxed)
                || owner.is_some() && CONVERSATIONS_ENDING.load(Ordering::Relaxed)
            {
                let _ = end_group(pid, Group::Kill);
            }
        }
        Self { pid }
    }

    fn release_running(&mut self) -> bool {
        let mut groups = foreground_bash_groups().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = groups.iter().position(|(_, pid, state)| {
            Some(*pid) == self.pid && *state == GroupTermination::Running
        }) {
            groups.swap_remove(index);
            self.pid = None;
            return true;
        }
        false
    }
}

#[cfg(unix)]
impl Drop for ForegroundBashGroup {
    fn drop(&mut self) {
        let Some(pid) = self.pid else {
            return;
        };
        let mut groups = foreground_bash_groups()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(idx) = groups.iter().position(|(_, live, _)| *live == pid) {
            groups.swap_remove(idx);
        }
    }
}

/// Kill every foreground bash process group owned by `session_id`, returning how
/// many groups were signalled.
///
/// Called when the user cancels the running tool (Esc once). A run stays
/// registered until its leader is reaped, and each signal is sent only while the
/// pid is still registered and under the registry lock, so a cancel can never
/// signal a pid that has been reaped and handed on. The grace between the two
/// signals is slept outside the lock.
///
/// Honest limits, all of them deliberate:
/// - Unix only. On Windows this is a no-op and a wedged command keeps running;
///   the synthetic tool result still settles so the turn is not stuck.
/// - Only *bash* dies. A wedged MCP call, a hung HTTP fetch or a sub-agent's
///   own inner work has no kill route from here — see
///   [`crate::tool_cancel`] for what the caller does about that.
#[cfg(unix)]
#[must_use]
pub fn interrupt_foreground_bash(session_id: Option<&str>) -> usize {
    interrupt_foreground_bash_of(|owner| owner == session_id)
}

/// End every command somebody still waits for, a helper's included: this
/// process ends, and nobody is left to read them. A helper goes on to its next
/// command then: that one is ended as it starts. What was started in the
/// background is not among them.
#[cfg(unix)]
pub fn end_foreground_commands() {
    ENDING.store(true, Ordering::Relaxed);
    let _ = interrupt_foreground_bash_of(|_| true);
}

/// The same for the commands of conversations alone, where the end has begun and
/// zo is still at work: a workflow records what its check command said.
#[cfg(unix)]
pub fn end_conversation_commands() {
    CONVERSATIONS_ENDING.store(true, Ordering::Relaxed);
    let _ = interrupt_foreground_bash_of(|owner| owner.is_some());
}

#[cfg(unix)]
fn interrupt_foreground_bash_of(whose: impl Fn(Option<&str>) -> bool) -> usize {
    let owned: Vec<u32> = {
        let groups = foreground_bash_groups()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        groups
            .iter()
            .filter(|(owner, _, _)| whose(owner.as_deref()))
            .map(|(_, pid, _)| *pid)
            .collect()
    };
    // One grace for all of them: a window that closes a tab may end this process
    // by force 200 ms after it has told it.
    let told: Vec<(u32, GroupEnd)> = owned
        .iter()
        .filter_map(|pid| terminate_registered(*pid).map(|end| (*pid, end)))
        .collect();
    if !told.is_empty() {
        std::thread::sleep(BASH_GROUP_GRACE);
    }
    for (pid, end) in &told {
        finish_registered(*pid, end);
    }
    owned.len()
}

/// Non-Unix stub: no process-group signalling is available, so a cancelled bash
/// keeps running to completion in the background while its tool result settles.
#[cfg(not(unix))]
#[must_use]
pub fn interrupt_foreground_bash(_session_id: Option<&str>) -> usize {
    0
}

/// How often a run's leader is looked at for having exited while its output is
/// still open — asked without reaping it ([`LeaderWatch`]).
#[cfg(unix)]
const BASH_LEADER_LOOK_EVERY: Duration = Duration::from_millis(100);

/// Resolves once the run's leader has exited and its output pipes are still
/// open `BACKGROUND_DRAIN_GRACE` later: a process the command left running
/// in the background (`&`, `nohup`) holds them, and waiting longer only waits
/// out the timeout. Output that trails its leader by less than the grace is
/// still read in full. Never resolves where the host cannot tell an exited
/// leader without reaping it, and there the run waits as it always did.
async fn held_after_its_leader(pid: Option<u32>) {
    #[cfg(unix)]
    {
        if let Some(watch) = pid.and_then(LeaderWatch::new) {
            while !watch.exited() {
                tokio::time::sleep(BASH_LEADER_LOOK_EVERY).await;
            }
            tokio::time::sleep(BACKGROUND_DRAIN_GRACE).await;
            return;
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
    std::future::pending::<()>().await;
}

/// Whether a run's leader has exited, asked WITHOUT reaping it: the leader
/// stays unreaped until its group is ended, so its pid still names that group
/// (t-19897). Linux asks `waitid` with `WNOWAIT`; macOS, where `waitpid`
/// refuses `WNOWAIT`, has the kernel queue tell it of the exit.
#[cfg(any(target_os = "linux", target_os = "android"))]
struct LeaderWatch {
    pid: nix::unistd::Pid,
}

#[cfg(any(target_os = "linux", target_os = "android"))]
impl LeaderWatch {
    fn new(pid: u32) -> Option<Self> {
        Some(Self { pid: nix::unistd::Pid::from_raw(i32::try_from(pid).ok()?) })
    }

    fn exited(&self) -> bool {
        use nix::sys::wait::{waitid, Id, WaitPidFlag, WaitStatus};
        matches!(
            waitid(
                Id::Pid(self.pid),
                WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
            ),
            Ok(WaitStatus::Exited(..) | WaitStatus::Signaled(..))
        )
    }
}

#[cfg(target_os = "macos")]
struct LeaderWatch {
    /// `None` once the exit is known: a leader that had already exited when
    /// it was watched, which the kernel refuses to watch.
    queue: Option<nix::sys::event::Kqueue>,
}

#[cfg(target_os = "macos")]
impl LeaderWatch {
    /// A poll that does not wait.
    const NOW: nix::libc::timespec = nix::libc::timespec { tv_sec: 0, tv_nsec: 0 };

    fn new(pid: u32) -> Option<Self> {
        use nix::sys::event::{EventFilter, EventFlag, FilterFlag, KEvent, Kqueue};
        let queue = Kqueue::new().ok()?;
        let exit = KEvent::new(
            usize::try_from(pid).ok()?,
            EventFilter::EVFILT_PROC,
            EventFlag::EV_ADD | EventFlag::EV_ONESHOT,
            FilterFlag::NOTE_EXIT,
            0,
            0,
        );
        match queue.kevent(&[exit], &mut [], Some(Self::NOW)) {
            Ok(_) => Some(Self { queue: Some(queue) }),
            // The leader this run holds unreaped has already exited.
            Err(nix::errno::Errno::ESRCH) => Some(Self { queue: None }),
            Err(_) => None,
        }
    }

    fn exited(&self) -> bool {
        use nix::sys::event::{EventFilter, EventFlag, FilterFlag, KEvent};
        let Some(queue) = &self.queue else {
            return true;
        };
        let mut told = [KEvent::new(0, EventFilter::EVFILT_PROC, EventFlag::empty(), FilterFlag::empty(), 0, 0)];
        queue.kevent(&[], &mut told, Some(Self::NOW)).is_ok_and(|events| events > 0)
    }
}

/// No way to ask without reaping here: the run waits as it always did.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android", target_os = "macos"))))]
struct LeaderWatch;

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android", target_os = "macos"))))]
impl LeaderWatch {
    fn new(_pid: u32) -> Option<Self> {
        None
    }

    fn exited(&self) -> bool {
        false
    }
}

/// Reap after the streams close or outlast the hold grace. The registry lock
/// keeps the leader's PID reserved through both cancellation signals. The
/// second return value tells the caller whether cancellation won.
async fn reap_run_leader(
    child: &mut tokio::process::Child,
    pid: Option<u32>,
) -> io::Result<(std::process::ExitStatus, bool)> {
    #[cfg(unix)]
    {
        if let Some(pid) = pid {
            loop {
                {
                    let mut groups = foreground_bash_groups()
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let index = groups.iter().position(|(_, live, _)| *live == pid);
                    let termination = index.map_or(GroupTermination::Running, |i| groups[i].2);
                    if termination != GroupTermination::Terminating {
                        if let Some(status) = child.try_wait()? {
                            if let Some(index) = index {
                                groups.swap_remove(index);
                            }
                            note_reaped(pid);
                            return Ok((status, termination == GroupTermination::Cancelled));
                        }
                    }
                }
                tokio::time::sleep(BASH_REAP_LOOK_EVERY).await;
            }
        }
    }
    wait_child(child, pid).await.map(|status| (status, false))
}

/// Send SIGTERM while the leader still names its group. Once the grace starts,
/// the reaper must leave the registration in place for the second signal.
#[cfg(unix)]
fn terminate_registered(pid: u32) -> Option<GroupEnd> {
    let mut groups = foreground_bash_groups()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let (_, _, termination) = groups.iter_mut().find(|(_, live, _)| *live == pid)?;
    if *termination != GroupTermination::Running {
        return None;
    }
    let end = GroupEnd::begin(pid, Group::Terminate { grace: BASH_GROUP_GRACE })?;
    if !matches!(end.first(), Ok(Some(_))) {
        return None;
    }
    *termination = GroupTermination::Terminating;
    Some(end)
}

/// Send SIGKILL under the registry lock, then allow the leader to be reaped.
#[cfg(unix)]
fn finish_registered(pid: u32, end: &GroupEnd) {
    let mut groups = foreground_bash_groups()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some((_, _, termination)) = groups.iter_mut()
        .find(|(_, live, state)| *live == pid && *state == GroupTermination::Terminating)
    {
        let _ = end.finish();
        *termination = GroupTermination::Cancelled;
    }
}

/// A deadline must also wait for a concurrent Esc to finish signalling.
#[cfg(unix)]
async fn end_registered_group(pid: Option<u32>) {
    let Some(pid) = pid else {
        return;
    };
    if let Some(end) = terminate_registered(pid) {
        tokio::time::sleep(BASH_GROUP_GRACE).await;
        finish_registered(pid, &end);
    } else {
        while foreground_bash_groups()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|(_, live, state)| *live == pid && *state == GroupTermination::Terminating)
        {
            tokio::time::sleep(BASH_REAP_LOOK_EVERY).await;
        }
    }
}

/// `taskkill /F /T` on `pid`: ends it and every process it started, where
/// Windows has no process group to signal. The system folder's own
/// `taskkill`, not the first one on `PATH`.
#[cfg(windows)]
#[must_use]
pub fn end_process_tree_command(pid: u32) -> Command {
    let system_root = env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let taskkill = std::path::Path::new(&system_root)
        .join("System32")
        .join("taskkill.exe");
    let mut ended = Command::new(taskkill);
    ended
        .args(["/F", "/T", "/PID"])
        .arg(pid.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    ended
}

/// The timeout's end of a run's tree on Windows, which has no process group to
/// signal (`prepare_tokio_command` makes none). `kill_on_drop` ends the `sh`, not
/// the commands it started, and those hold the run's output pipes. tokio reads a
/// child's pipes on the blocking pool on Windows, a blocked read cannot be
/// cancelled, and dropping the runtime of the call waits for it: a `!` line with a
/// 1 s limit and `sleep 20` under it returned after 20.3 s on the Windows run of
/// PR #9 (run 41815515047, `a_bang_line_past_its_limit_is_stopped_and_says_a_slow_line_held_the_window`),
/// when the limit is there so that a slow line does not hold the window. `taskkill
/// /F /T` on the leader ends the tree, so the pipes close at once. Best effort and
/// bounded: a tool that cannot start or does not answer leaves the run as it was,
/// and the deadline's reply goes out either way.
#[cfg(windows)]
async fn end_process_tree(pid: Option<u32>) {
    let Some(pid) = pid else {
        return;
    };
    let mut ended = TokioCommand::from(end_process_tree_command(pid));
    ended.kill_on_drop(true);
    let _ = timeout(Duration::from_secs(5), ended.status()).await;
}

/// Waits for a run's child to end, and records the reap for the order tests
/// (t-19897). tokio forgets the pid once the child is awaited, so the caller
/// reads it first and passes it in.
async fn wait_child(
    child: &mut tokio::process::Child,
    pid: Option<u32>,
) -> io::Result<std::process::ExitStatus> {
    let status = child.wait().await;
    if let Some(pid) = pid {
        note_reaped(pid);
    }
    status
}

fn fail_closed_if_sandbox_unavailable(sandbox_status: &SandboxStatus) -> io::Result<()> {
    // The per-platform policy lives in `sandbox::current_sandbox_unavailability`
    // (WI-E): a Linux host whose `unshare` is genuinely broken — or macOS with
    // Seatbelt opted in by settings/env but `sandbox-exec` missing — is a real,
    // fixable failure and fails closed. The default macOS/Windows path has no
    // native isolation to fail on, so it degrades to filesystem-scratch isolation
    // instead (failing closed there would reject every command on a dev machine —
    // the "frozen" 5-minute retry loop bug).
    if let Some(reason) = crate::sandbox::current_sandbox_unavailability(sandbox_status) {
        return Err(io::Error::other(format!(
            "sandbox requested but unavailable: {reason}. Set sandbox.enabled=false to run without sandbox."
        )));
    }
    Ok(())
}

/// Ensure the external sandbox scratch directories exist before a command
/// redirects `HOME`/`TMPDIR` into them. These live outside the working tree
/// (see [`sandbox_scratch_dirs`]) so they never pollute the target repo.
fn prepare_sandbox_dirs(cwd: &std::path::Path) {
    let (home, tmp) = sandbox_scratch_dirs(cwd);
    let _ = std::fs::create_dir_all(home);
    let _ = std::fs::create_dir_all(tmp);
}

#[cfg(test)]
mod tests {
    /// The word a command's end is written in reads back as that end.
    #[test]
    fn a_commands_ending_reads_back_from_its_word() {
        use super::CommandEnding;

        assert_eq!(CommandEnding::read(&CommandEnding::exit_word(7)), CommandEnding::Exit(7));
        assert_eq!(CommandEnding::read(&CommandEnding::timed_out_word()), CommandEnding::TimedOut);
        assert_eq!(
            CommandEnding::read("preflight_blocked:workspace_scope"),
            CommandEnding::Other("preflight_blocked:workspace_scope")
        );
        assert_eq!(
            CommandEnding::read("exit_code:soon"),
            CommandEnding::Other("exit_code:soon"),
            "an exit that names no number is the word as it stands"
        );
    }

    /// Timeout for the tests that spawn a real sandboxed shell.
    ///
    /// Generous on purpose: these assert *what the child sees* (env, stdin, cwd,
    /// isolation), never how fast it starts. Under `cargo test --workspace` the
    /// machine runs every crate's suite at once, and a one-second budget turned
    /// namespace + filesystem sandbox setup into an empty stdout and a failure
    /// that reads like a policy regression — it blocked a release once. The
    /// assertions are unchanged; only the patience is.
    const SPAWN_TEST_TIMEOUT_MS: u64 = 20_000;

    use super::{
        default_bash_timeout_ms, execute_bash, execute_bash_with_tasks, BashCommandInput,
        DEFAULT_BASH_TIMEOUT_MS, TOOL_CHILD_ENV,
    };
    use crate::sandbox::{FilesystemIsolationMode, SandboxConfig, SandboxStatus};
    use crate::task_registry::{TaskReach, TaskRegistry, TaskStatus};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// Serializes the tests that mutate the process-global
    /// `ZO_BASH_TIMEOUT_MS` so they never observe each other's value.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn enospc_spawn_error_gains_cleanup_hint() {
        let classified = super::classify_enospc(
            std::io::Error::from_raw_os_error(28),
            std::path::Path::new("/work/repo"),
        );
        let message = classified.to_string();
        assert!(message.contains("no space left on device"), "{message}");
        assert!(message.contains("/work/repo"), "{message}");
        assert!(message.contains("target/"), "{message}");
    }

    #[test]
    fn non_enospc_spawn_error_passes_through_unchanged() {
        let original = std::io::Error::from_raw_os_error(2);
        let expected = original.to_string();
        let classified =
            super::classify_enospc(original, std::path::Path::new("/work/repo"));
        assert_eq!(classified.to_string(), expected);
        assert_eq!(classified.raw_os_error(), Some(2));
    }

    #[test]
    fn low_disk_threshold_logic_is_deterministic() {
        let dir = std::path::Path::new("/work/repo");
        let warning = super::low_disk_warning_at(5, 10, dir).expect("below threshold warns");
        assert!(warning.contains("disk space low"), "{warning}");
        assert!(warning.contains("target/"), "{warning}");
        assert!(super::low_disk_warning_at(10, 10, dir).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn disk_probe_reports_available_bytes_for_real_paths() {
        let available = super::available_disk_bytes(&std::env::temp_dir());
        assert!(available.is_some_and(|bytes| bytes > 0), "{available:?}");
    }

    #[test]
    fn critical_disk_floor_refuses_with_reclaim_hint() {
        let dir = std::path::Path::new("/work/repo");
        let error = super::disk_critical_error(64 * 1024 * 1024, 128 * 1024 * 1024, dir)
            .expect("below the floor refuses");
        assert!(error.to_string().contains("refusing to run"), "{error}");
        assert!(error.to_string().contains("target/"), "{error}");
        assert!(super::disk_critical_error(256 * 1024 * 1024, 128 * 1024 * 1024, dir).is_none());
    }

    /// A `BashCommandInput` with the given command/timeout and otherwise
    /// default (sandboxed, foreground) settings — keeps the timeout tests
    /// A real run past the cap reports the spill path, and the file holds
    /// every line the capped `stdout` elided.
    #[test]
    fn a_run_past_the_cap_keeps_its_whole_output_in_the_spill() {
        let output = execute_bash(input("seq 1 20000", Some(20_000))).expect("bash runs");
        assert!(output.stdout.contains(super::CUT_IN_MEMORY), "{}", output.stdout);
        let path = output.raw_output_path.expect("a spill path");
        let raw = std::fs::read_to_string(&path).expect("spill readable");
        let _ = std::fs::remove_file(&path);
        assert_eq!(raw.lines().count(), 20_000);
        assert!(!output.stdout.contains("\n8000\n") && raw.contains("\n8000\n"), "the middle the cap dropped is in the spill");
        let short = execute_bash(input("printf 'hi'", Some(20_000))).expect("bash runs");
        assert_eq!(short.raw_output_path, None, "a short run never touches the disk");
    }

    /// focused on the deadline behavior rather than field boilerplate.
    fn input(command: &str, timeout: Option<u64>) -> BashCommandInput {
        BashCommandInput {
            command: String::from(command),
            timeout,
            description: None,
            run_in_background: Some(false),
            cwd: None,
            run_as_allowed: false,
        }
    }

    /// The kill half of "Esc once cancels the running tool": a wedged
    /// foreground command must actually die, not merely stop being awaited.
    ///
    /// Scoped to a private session id on purpose — an unscoped cancel would
    /// reap the foreground bash of whatever *other* test happens to be running
    /// in this process, which is exactly the blast radius the session key
    /// exists to prevent.
    #[cfg(unix)]
    #[test]
    fn a_scoped_cancel_reaps_a_wedged_foreground_command() {
        const OWNER: &str = "tool-cancel-test-session";
        let started = Instant::now();
        let runner = std::thread::spawn(|| {
            super::execute_bash_with_tasks(input("sleep 30", Some(60_000)), None, Some(OWNER))
        });

        // Wait until the group is actually published, then cancel it.
        wait_for(Duration::from_secs(10), || {
            let live = super::foreground_bash_groups()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|(owner, _, _)| owner.as_deref() == Some(OWNER));
            live.then_some(())
        });
        assert_eq!(
            super::interrupt_foreground_bash(Some(OWNER)),
            1,
            "the live foreground group must be signalled"
        );

        let result = runner.join().expect("bash thread");
        assert!(result.is_ok(), "a reaped command still returns cleanly");
        assert!(
            started.elapsed() < Duration::from_secs(25),
            "the wedged command must die on cancel, not run its full sleep ({:?})",
            started.elapsed()
        );
        assert!(
            super::foreground_bash_groups()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .all(|(owner, _, _)| owner.as_deref() != Some(OWNER)),
            "the registration bracket must unpublish the group on every exit path"
        );
    }

    /// A cancel aimed at one session must not touch another's command — the
    /// background-agent overreach this key exists to prevent.
    #[cfg(unix)]
    #[test]
    fn a_cancel_does_not_cross_session_boundaries() {
        assert_eq!(
            super::interrupt_foreground_bash(Some("a-session-that-owns-nothing")),
            0,
            "an unrelated session's cancel must signal nothing"
        );
    }

    /// A background task the watcher has closed either way: a test that waits
    /// for `Completed` alone reads a failed task as a slow one (t-133401).
    fn ended(task: &crate::task_registry::Task) -> bool {
        matches!(task.status, TaskStatus::Completed | TaskStatus::Failed)
    }

    fn wait_for<T>(deadline: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
        let until = Instant::now() + deadline;
        loop {
            if let Some(value) = probe() {
                return value;
            }
            assert!(Instant::now() < until, "condition not reached in time");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// A run as the bash tool starts it, so that only the wait and the end of
    /// the process group are under test (t-19897).
    #[cfg(unix)]
    fn unsandboxed(command: &str, timeout: u64) -> BashCommandInput {
        BashCommandInput {
            command: String::from(command),
            timeout: Some(timeout),
            description: None,
            run_in_background: Some(false),
            cwd: None,
            run_as_allowed: false,
        }
    }

    /// The `bash` tool runs bash where the machine has one: what a model writes
    /// for a tool of that name — a here-string, a process substitution, the
    /// `time` keyword, `[[ ]]`, an array, `pipefail` — runs instead of dying on
    /// a dash (or POSIX-mode) syntax error. Each line is one command a
    /// deepseek-flash session issued in the 2026-11-12 harness run, reduced.
    #[cfg(unix)]
    #[test]
    fn bash_syntax_runs_in_the_bash_tool() {
        if crate::sandbox::tool_shell() == "sh" {
            return; // no bash on this machine: the tool is `sh`, as before
        }
        let cases = [
            ("cat <<< here-string", "here-string"),
            ("cat <(echo process-substitution)", "process-substitution"),
            ("time true; echo timed", "timed"),
            ("[[ a == a ]] && echo double-bracket", "double-bracket"),
            ("a=(one two); echo \"${a[1]}\"", "two"),
            ("set -o pipefail; false | true || echo pipefail", "pipefail"),
        ];
        for (command, expected) in cases {
            let output = execute_bash(unsandboxed(command, 10_000)).expect("bash command should execute");
            assert!(
                output.stdout.contains(expected),
                "`{command}` did not run as bash: stdout {:?} stderr {:?}",
                output.stdout,
                output.stderr
            );
        }
    }

    /// A command that calls `exit` keeps its own exit code and its output — the
    /// tool's shell is no login shell, so no logout file runs between the
    /// command and its result.
    #[cfg(unix)]
    #[test]
    fn a_commands_own_exit_code_comes_back_from_the_tool_shell() {
        let output =
            execute_bash(unsandboxed("echo before; exit 3", 10_000)).expect("bash command should execute");
        assert!(output.stdout.contains("before"), "{}", output.stdout);
        assert_eq!(
            output.return_code_interpretation.as_deref(),
            Some("exit_code:3"),
            "stdout {:?} stderr {:?}",
            output.stdout,
            output.stderr
        );
    }

    /// Asserts that nothing is left in the process group `pgid`, which a run led.
    #[cfg(unix)]
    fn assert_group_empty(pgid: i32) {
        let group = nix::unistd::Pid::from_raw(pgid);
        let until = Instant::now() + Duration::from_secs(5);
        while nix::sys::signal::killpg(group, None).is_ok() {
            assert!(Instant::now() < until, "the group {pgid} still has members");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Output that a background job writes after its foreground leader has exited
    /// is part of the result: the run waits for the output pipes to close, not for
    /// the leader alone. The group is empty afterwards (t-19897, behaviour to keep).
    #[cfg(unix)]
    #[test]
    fn background_output_written_after_the_leader_exits_is_kept() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let pidfile =
            std::env::temp_dir().join(format!("zo-late-output-{}-{unique}.pid", std::process::id()));
        let command = format!("echo $$ > {}; (sleep 0.3; echo late) & echo start", pidfile.display());

        let output = execute_bash(unsandboxed(&command, 5_000)).expect("bash command should execute");
        let leader: i32 = std::fs::read_to_string(&pidfile)
            .expect("leader pidfile written")
            .trim()
            .parse()
            .expect("valid leader pid");
        let _ = std::fs::remove_file(&pidfile);

        assert!(!output.interrupted, "the run must end before its timeout");
        assert!(output.stdout.contains("start"), "{}", output.stdout);
        assert!(output.stdout.contains("late"), "the background output was dropped: {}", output.stdout);
        assert_group_empty(leader);
    }

    /// A leader that exits first while a backgrounded grandchild still holds the
    /// output pipes: the run times out, and the grandchild dies with its group
    /// (WI-G). Nothing is left in the group afterwards (t-19897, behaviour to keep).
    #[cfg(unix)]
    #[test]
    fn a_grandchild_holding_the_pipes_after_its_leader_exited_dies_at_the_timeout() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let pidfile =
            std::env::temp_dir().join(format!("zo-leader-exited-{}-{unique}.pid", std::process::id()));
        let command = format!("sleep 30 & echo $$ $! > {}; exit 0", pidfile.display());

        let output = execute_bash(unsandboxed(&command, 1_500)).expect("bash command should execute");
        let text = std::fs::read_to_string(&pidfile).expect("pidfile written");
        let _ = std::fs::remove_file(&pidfile);
        let mut pids = text.split_whitespace().map(|word| word.parse::<i32>().expect("valid pid"));
        let leader = pids.next().expect("leader pid");
        let grandchild = nix::unistd::Pid::from_raw(pids.next().expect("grandchild pid"));

        assert!(output.interrupted, "the pipes held by the grandchild must time the run out");
        let until = Instant::now() + Duration::from_secs(5);
        while nix::sys::signal::kill(grandchild, None).is_ok() {
            assert!(Instant::now() < until, "the grandchild outlived its group's end");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_group_empty(leader);
    }

    /// The pids a held-output test's command wrote: its shell (the run's
    /// leader, whose pid names the group) and the job it left running.
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    fn leader_and_job(pidfile: &std::path::Path) -> (i32, nix::unistd::Pid) {
        let text = std::fs::read_to_string(pidfile).expect("pidfile written");
        let _ = std::fs::remove_file(pidfile);
        let mut pids = text.split_whitespace().map(|word| word.parse::<i32>().expect("valid pid"));
        let leader = pids.next().expect("leader pid");
        (leader, nix::unistd::Pid::from_raw(pids.next().expect("background pid")))
    }

    /// A process the command left running in the background that still holds
    /// its output once the shell has exited — `cd dir && server … &` keeps the
    /// pipes in the subshell bash forks for the list — no longer ends the run
    /// the way its deadline would (t-125701): the run returns what was read and
    /// the shell's own exit, not interrupted, `BACKGROUND_DRAIN_GRACE` after the
    /// shell, and that process keeps running, as in a terminal. Ending it made
    /// the model start the server again.
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    #[test]
    fn a_process_holding_the_output_keeps_running_and_the_run_returns_its_output() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let pidfile = std::env::temp_dir().join(format!("zo-kept-output-{}-{unique}.pid", std::process::id()));
        let command = format!("cd / && sleep 30 & echo $$ $! > {}; echo started; exit 3", pidfile.display());

        let started = Instant::now();
        let output = execute_bash(unsandboxed(&command, 15_000)).expect("bash command should execute");
        let took = started.elapsed();
        let (leader, job) = leader_and_job(&pidfile);
        let kept = nix::sys::signal::kill(job, None).is_ok();
        let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(leader), nix::sys::signal::Signal::SIGKILL);

        assert!(took < Duration::from_secs(10), "the run waited out its timeout: {took:?}");
        assert!(took >= super::BACKGROUND_DRAIN_GRACE, "output may trail its shell by the grace: {took:?}");
        assert!(kept, "the process that held the output was ended");
        assert!(!output.interrupted, "the shell finished: {output:?}");
        assert_eq!(output.stdout, "started\n", "what the shell printed comes back");
        assert_eq!(output.return_code_interpretation, Some(super::CommandEnding::exit_word(3)), "the shell's own exit");
        assert!(
            output.stderr.contains("keeps running") && !output.stderr.contains("was ended"),
            "the run says the process lives on: {}",
            output.stderr
        );
    }

    /// A kept process that writes after its run returned is not ended by the
    /// pipe it writes to: the shared reader keeps both streams open until EOF.
    /// The marker proves the process executed after writing to both pipes.
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    #[test]
    fn a_kept_process_that_writes_after_the_run_returned_keeps_running() {
        let dir = tempfile::tempdir().unwrap();
        let start = dir.path().join("start");
        let done = dir.path().join("done");
        let command = format!(
            "(i=0; while [ \"$i\" -lt 200 ]; do \
             if [ -f '{start}' ]; then echo late; echo late >&2; touch '{done}'; exit; fi; \
             sleep 0.05; i=$((i+1)); done) &",
            start = start.display(), done = done.display(),
        );
        let output = execute_bash(unsandboxed(&command, 15_000)).expect("bash command should execute");
        assert!(!output.interrupted, "the shell finished: {output:?}");
        assert_eq!(output.background_output_held, Some(true));
        assert!(output.stdout.is_empty(), "the late line came after the run returned: {:?}", output.stdout);

        std::fs::write(start, "").unwrap();
        wait_for(Duration::from_secs(3), || done.is_file().then_some(()));
    }

    /// A run whose leader exits first while a grandchild still holds the output
    /// pipes ends its group before the leader is reaped (t-19897). Today the
    /// leader is reaped as soon as it exits, and the timeout signals it after.
    #[cfg(unix)]
    #[test]
    fn a_timed_out_run_ends_its_group_before_reaping_a_leader_that_already_exited() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let pidfile = std::env::temp_dir().join(format!("zo-order-timeout-{}-{unique}.pid", std::process::id()));
        let command = format!("sleep 30 & echo $$ $! > {}; exit 0", pidfile.display());

        let mark = plugins::bounded_child::trace::mark();
        let output = execute_bash(unsandboxed(&command, 1_500)).expect("bash command should execute");
        let text = std::fs::read_to_string(&pidfile).expect("pidfile written");
        let _ = std::fs::remove_file(&pidfile);
        let mut pids = text.split_whitespace().map(|word| word.parse::<u32>().expect("valid pid"));
        let leader = pids.next().expect("leader pid");
        let grandchild = nix::unistd::Pid::from_raw(
            i32::try_from(pids.next().expect("grandchild pid")).expect("grandchild pid fits"),
        );

        assert!(output.interrupted, "the pipes held by the grandchild must time the run out");
        plugins::bounded_child::trace::assert_ended_before_reaped(mark, leader);
        // A grandchild that has just been signalled is a zombie for a moment, and a
        // zombie still answers `kill`, so wait for it to be reaped.
        let until = Instant::now() + Duration::from_secs(5);
        while nix::sys::signal::kill(grandchild, None).is_ok() {
            assert!(Instant::now() < until, "the grandchild outlived its group");
            std::thread::sleep(Duration::from_millis(10));
        }
        let group = nix::unistd::Pid::from_raw(i32::try_from(leader).expect("leader pid fits"));
        assert!(nix::sys::signal::killpg(group, None).is_err(), "the group {leader} still has members");
    }

    /// A cancel after the leader has exited, while a grandchild holds the output
    /// pipes, ends the group before the leader is reaped (t-19897). Today the
    /// leader is reaped as soon as it exits, and the cancel signals it after.
    #[cfg(unix)]
    #[test]
    fn a_cancel_after_the_leader_exited_ends_its_group_before_reaping_the_leader() {
        const OWNER: &str = "t19897-cancel-after-leader-exit";
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let pidfile = std::env::temp_dir().join(format!("zo-order-cancel-{}-{unique}.pid", std::process::id()));
        let command = format!("sleep 30 & echo $$ $! > {}; exit 0", pidfile.display());

        let mark = plugins::bounded_child::trace::mark();
        let input = unsandboxed(&command, 60_000);
        let runner = std::thread::spawn(move || super::execute_bash_with_tasks(input, None, Some(OWNER)));
        // Registered once it runs, and its pids are written once the shell has started.
        let text = wait_for(Duration::from_secs(10), || {
            let registered = super::foreground_bash_groups()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|(owner, _, _)| owner.as_deref() == Some(OWNER));
            let text = std::fs::read_to_string(&pidfile).ok()?;
            (registered && text.ends_with('\n')).then_some(text)
        });
        let mut pids = text.split_whitespace().map(|word| word.parse::<u32>().expect("valid pid"));
        let leader = pids.next().expect("leader pid");
        // The leader exits right after writing its pids. Wait for that exit without
        // reaping it, so that the cancel comes after the leader has ended (t-19897).
        assert!(
            matches!(
                plugins::bounded_child::observe_exit(leader, Some(Instant::now() + Duration::from_secs(10))),
                Some(true)
            ),
            "the leader did not exit"
        );

        assert_eq!(super::interrupt_foreground_bash(Some(OWNER)), 1, "the live group must be signalled");
        let _ = runner.join();
        let _ = std::fs::remove_file(&pidfile);
        plugins::bounded_child::trace::assert_ended_before_reaped(mark, leader);
        assert_group_empty(i32::try_from(leader).expect("leader pid fits"));
    }

    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    #[test]
    fn friction_cancel_wins_when_the_output_grace_ends_between_signals() {
        const OWNER: &str = "held-output-cancel-race";
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let ready = dir.path().join("ready");
        let command = format!(
            "(trap '' TERM; touch '{ready}'; exec sleep 20) & \
             while [ ! -f '{ready}' ]; do sleep 0.01; done; echo $$ $! > '{pidfile}'; exit",
            ready = ready.display(), pidfile = pidfile.display(),
        );
        let input = unsandboxed(&command, 15_000);
        let mark = plugins::bounded_child::trace::mark();
        let runner = std::thread::spawn(move || super::execute_bash_with_tasks(input, None, Some(OWNER)));
        wait_for(Duration::from_secs(3), || {
            std::fs::read_to_string(&pidfile).ok().filter(|text| text.ends_with('\n'))
        });
        let (leader, _) = leader_and_job(&pidfile);
        let pid = u32::try_from(leader).unwrap();
        assert_eq!(
            plugins::bounded_child::observe_exit(pid, Some(Instant::now() + Duration::from_secs(3))),
            Some(true)
        );

        let ending = super::terminate_registered(pid).expect("cancel started");
        // Force the normal hold path to observe its grace before cancellation finishes.
        std::thread::sleep(super::BACKGROUND_DRAIN_GRACE + Duration::from_secs(1));
        super::finish_registered(pid, &ending);
        let output = runner.join().unwrap().unwrap();
        if !output.interrupted {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(leader),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        plugins::bounded_child::trace::assert_ended_before_reaped(mark, pid);
        assert!(output.interrupted);
        assert_group_empty(leader);
    }

    #[cfg(unix)]
    #[test]
    fn friction_repeated_held_pipes_release_their_descriptors_on_eof() {
        let scope = tokio::sync::watch::Sender::default();
        for _ in 0..8 {
            let (stdout_reader, stdout_writer) = std::io::pipe().unwrap();
            let (stderr_reader, stderr_writer) = std::io::pipe().unwrap();
            super::drain_held_pipes(stdout_reader.into(), stderr_reader.into(), Some(scope.subscribe())).unwrap();
            drop((stdout_writer, stderr_writer));
        }
        wait_for(Duration::from_secs(3), || (scope.receiver_count() == 0).then_some(()));
        // The test's watch receivers fall out of scope only after both pipes
        // reach EOF. No completed run remains attached to the shared worker.
        assert_eq!(scope.receiver_count(), 0);
        assert_eq!(super::shell_runtime().unwrap().metrics().num_workers(), 1);
    }

    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    #[test]
    fn friction_session_close_releases_held_pipes() {
        let dir = tempfile::tempdir().unwrap();
        let begin = dir.path().join("begin");
        let result = dir.path().join("result");
        let command = format!(
            "(trap '' PIPE; while [ ! -f '{begin}' ]; do sleep 0.05; done; \
             for n in 1 2 3 4 5 6 7 8 9 10; do \
                 if ! (echo late) 2>/dev/null; then echo closed > '{result}'; exit; fi; sleep 0.05; \
             done; echo open > '{result}') &",
            begin = begin.display(), result = result.display(),
        );
        let registry = super::TaskRegistry::default();
        let scope = registry.held_bash_output_guard();
        let output = super::execute_bash_with_tasks(
            unsandboxed(&command, 10_000), Some(&registry), Some("held-pipes-close"),
        ).unwrap();
        assert!(output.stderr.contains("keeps running"));
        drop(scope);
        assert!(*registry.held_output_scope().borrow());
        std::fs::write(&begin, "").unwrap();
        let status = wait_for(Duration::from_secs(3), || {
            std::fs::read_to_string(&result).ok()
                .filter(|text| text == "closed\n" || text == "open\n")
        });
        assert_eq!(status, "closed\n");
    }

    #[test]
    fn a_background_task_retains_the_tail_of_large_output() {
        use crate::task_registry::BACKGROUND_TASK_LIMITS;

        let registry = TaskRegistry::new_in_memory();
        let command = format!(
            "awk 'BEGIN {{ for (i = 0; i < {}; i++) printf \"x\" }}'; printf 'last-line'",
            BACKGROUND_TASK_LIMITS.tail_bytes * 4
        );
        let mut request = input(&command, None);
        request.run_in_background = Some(true);
        let output = execute_bash_with_tasks(request, Some(&registry), Some("session-large"))
            .expect("background spawn");
        let task_id = output.background_task_id.expect("task id");

        let task = wait_for(Duration::from_secs(5), || registry.get(&task_id).filter(ended));
        assert_eq!(task.status, TaskStatus::Completed, "{}", task.output);
        let log = registry.output(&task_id).expect("task output");
        assert!(log.len() <= BACKGROUND_TASK_LIMITS.tail_bytes);
        assert!(log.starts_with(crate::background_log::OLDER_OUTPUT_TRUNCATED));
        assert!(log.ends_with("last-line\n[exit 0]\n"));
    }

    #[test]
    fn a_quiet_background_task_keeps_only_its_command_pid_and_exit() {
        let registry = TaskRegistry::new_in_memory();
        let mut request = input("exit 0", None);
        request.run_in_background = Some(true);
        let output = execute_bash_with_tasks(request, Some(&registry), Some("session-quiet"))
            .expect("background spawn");
        let task_id = output.background_task_id.expect("task id");

        wait_for(Duration::from_secs(5), || {
            registry.get(&task_id).filter(|task| task.status == TaskStatus::Completed)
        });
        let log = registry.output(&task_id).expect("task output");
        let mut lines = log.lines();
        assert_eq!(lines.next(), Some("$ exit 0"));
        assert!(lines.next().is_some_and(|line| line.starts_with("[pid ")));
        assert_eq!(lines.next(), Some("[exit 0]"));
        assert_eq!(lines.next(), None);
    }

    /// 설계결함 회귀: 백그라운드 bash 는 `TaskRegistry` 에 등록되고,
    /// `backgroundTaskId` 는 `TaskOutput` 이 받는 **task id** 이며, stdout 과
    /// stderr 가 태스크 출력으로 스트리밍되고 종료시 상태가 종결된다.
    ///
    /// 종결 상태를 본 시점에 출력이 **이미 다 실려 있어야** 한다는 순서도
    /// 함께 검증한다: 워처가 드레인을 기다리지 않으면 여기서 꼬리가 빈다.
    #[test]
    fn background_bash_registers_task_and_streams_output() {
        let registry = TaskRegistry::new_in_memory();
        let mut request = input("sleep 1; echo bg-out; echo bg-err 1>&2", None);
        request.run_in_background = Some(true);
        let live = registry.live_background_process_count(Some("session-a"));
        let output =
            execute_bash_with_tasks(request, Some(&registry), Some("session-a"))
                .expect("background spawn works");
        assert_eq!(live.load(), 1, "successful launch increments once");
        let task_id = output.background_task_id.expect("task id present");
        assert!(
            task_id.starts_with("task_"),
            "must be a registry task id, not a bare PID: {task_id}"
        );

        let task = wait_for(Duration::from_secs(5), || registry.get(&task_id).filter(ended));
        assert_eq!(task.status, TaskStatus::Completed, "{}", task.output);
        let log = registry.output(&task_id).expect("task output");
        // The log opens by echoing the command itself, and that echo contains
        // the literal markers — assert on the streamed remainder so a run that
        // captured no output at all cannot pass on the header alone.
        let streamed = log
            .split_once("[pid ")
            .and_then(|(_, rest)| rest.split_once('\n'))
            .map(|(_, rest)| rest)
            .expect("log opens with the command echo and pid header");
        assert!(streamed.contains("bg-out"), "stdout streamed: {log}");
        assert!(streamed.contains("[stderr] bg-err"), "stderr streamed: {log}");
        assert!(streamed.contains("[exit 0]"), "exit recorded: {log}");
        assert_eq!(live.load(), 0, "watcher terminal outcome decrements once");
    }

    /// `TaskStop` 이 백그라운드 프로세스를 실제로 죽인다 (워처가 Stopped
    /// 상태를 보고 kill).
    #[test]
    fn task_stop_kills_background_bash() {
        let registry = TaskRegistry::new_in_memory();
        let mut request = input("sleep 30", None);
        request.run_in_background = Some(true);
        let live = registry.live_background_process_count(Some("session-a"));
        let output =
            execute_bash_with_tasks(request, Some(&registry), Some("session-a"))
                .expect("background spawn works");
        assert_eq!(live.load(), 1);
        let task_id = output.background_task_id.expect("task id present");

        registry.stop(&task_id).expect("stop succeeds");
        assert_eq!(
            live.load(),
            1,
            "TaskStop keeps the process live until the watcher reaps it"
        );
        wait_for(Duration::from_secs(5), || {
            registry
                .output(&task_id)
                .ok()
                .filter(|log| log.contains("[killed by TaskStop]") && live.load() == 0)
        });
        assert_eq!(live.load(), 0, "the watcher confirms exit exactly once");
        let task = registry.get(&task_id).expect("task exists");
        assert_eq!(task.status, TaskStatus::Stopped);
        // The kill line is the watcher's closing write, so it must be last:
        // the log is sealed before it, never appended to behind it.
        let log = registry.output(&task_id).expect("task output");
        assert!(
            log.trim_end().ends_with("[killed by TaskStop]"),
            "the kill line must close the log: {log}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn task_stop_kills_the_background_shells_child() {
        use std::io::Read as _;
        use std::os::unix::fs::OpenOptionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("child.fifo");
        nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRWXU).unwrap();
        let mut reader = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NONBLOCK)
            .open(fifo)
            .unwrap();

        // The outer shell waits for its child, then runs `:` itself. The
        // child's pipe stays open until it exits, even if the shell is gone.
        let command = "sh -c 'printf child-ready; sleep 10' > child.fifo; :";
        let mut request = unsandboxed(command, SPAWN_TEST_TIMEOUT_MS);
        request.cwd = Some(dir.path().to_path_buf());
        request.run_in_background = Some(true);
        let registry = TaskRegistry::new_in_memory();
        let started = execute_bash_with_tasks(request, Some(&registry), None).unwrap();
        let task_id = started.background_task_id.unwrap();
        let mut bytes = [0; 32];
        let length = wait_for(Duration::from_secs(5), || {
            reader.read(&mut bytes).ok().filter(|&length| length > 0)
        });
        assert_eq!(&bytes[..length], b"child-ready");

        registry.stop(&task_id).expect("stop the background task");
        wait_for(Duration::from_secs(3), || {
            registry
                .output(&task_id)
                .ok()
                .filter(|log| log.ends_with("[killed by TaskStop]\n"))
        });
        wait_for(Duration::from_secs(2), || {
            matches!(reader.read(&mut bytes), Ok(0)).then_some(())
        });
    }

    #[test]
    fn background_spawn_failure_never_increments_live_count() {
        let registry = TaskRegistry::new_in_memory();
        let live = registry.live_background_process_count(Some("session-a"));
        let mut request = input("echo unreachable", None);
        request.run_in_background = Some(true);
        let missing_cwd = std::env::temp_dir().join(format!(
            "zo-missing-background-cwd-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&missing_cwd);
        request.cwd = Some(missing_cwd);

        let result = execute_bash_with_tasks(request, Some(&registry), Some("session-a"));

        assert!(result.is_err(), "missing cwd must fail process spawn");
        assert_eq!(live.load(), 0);
        assert!(registry.is_empty(), "failed spawn must not create task history");
    }

    #[test]
    fn default_timeout_interrupts_runaway_command() {
        // A `timeout: None` call must still inherit a deadline so a headless
        // run can never hang on a slow-but-alive child. Inject a short default
        // via the env override; a 5 s sleep must trip it.
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::set_var("ZO_BASH_TIMEOUT_MS", "250");
        let output = execute_bash(input("sleep 5", None)).expect("bash command should execute");
        std::env::remove_var("ZO_BASH_TIMEOUT_MS");

        assert!(
            output.interrupted,
            "missing timeout must fall back to the default deadline"
        );
        assert_eq!(
            output.return_code_interpretation.as_deref(),
            Some("timeout")
        );
    }

    /// A killed command must say what the caller can do about it. The deadline
    /// discards the output and kills the process group, so for anything that
    /// never exits on its own that verdict is useless on its own — the reply
    /// has to name `run_in_background` and how to read the output afterwards.
    #[test]
    fn a_killed_command_points_the_caller_at_the_background_option() {
        let shared = super::timeout_stderr(1_000);
        // The existing `contains("Command exceeded timeout")` contract holds.
        assert!(
            shared.starts_with("Command exceeded timeout of 1000 ms"),
            "{shared}"
        );
        // Termination is requested, never confirmed: the process-group sweep is
        // Unix-only, both `kill` results are discarded, and this branch returns
        // without awaiting exit. Claiming the command "was killed" would promise
        // a guarantee the implementation does not make.
        assert!(
            !shared.contains("was killed"),
            "must not overstate termination: {shared}"
        );
        assert!(
            shared.contains("termination was requested"),
            "{shared}"
        );
        // The shared half carries no recovery route, because the route differs
        // per tool — only the registry-backed bash path has a pollable task.
        assert!(
            !shared.contains("run_in_background"),
            "tool-specific advice must not leak into the shared half: {shared}"
        );

        // Every variant keeps the shared verdict and names the one lever the
        // caller actually has.
        for background in [Some(TaskReach::TaskTools), Some(TaskReach::Completion), Some(TaskReach::Files), None] {
            let advised = super::timeout_stderr_with_background_advice(1_000, background);
            assert!(advised.starts_with(&shared), "{advised}");
            assert!(
                advised.contains("run_in_background: true"),
                "the caller must be told how to keep it alive: {advised}"
            );
        }

        // Registry in scope: a background re-run becomes a real task, so the
        // pollable promise is honest.
        let pollable = super::timeout_stderr_with_background_advice(1_000, Some(TaskReach::TaskTools));
        assert!(
            pollable.contains("TaskOutput(task_id)"),
            "a registry-backed re-run IS pollable: {pollable}"
        );
        // Kept, in a session given no task tool: the output comes back when
        // the task exits, and no tool the session lacks is named.
        let returned = super::timeout_stderr_with_background_advice(1_000, Some(TaskReach::Completion));
        assert!(returned.contains("comes back to you when it exits"), "{returned}");
        assert!(!returned.contains("TaskOutput"), "a session without TaskOutput is not sent to it: {returned}");

        // No registry: the background branch detaches with `Stdio::null()` and
        // returns a bare pid, so naming `TaskOutput` would send the caller to a
        // route that does not exist.
        let detached = super::timeout_stderr_with_background_advice(1_000, None);
        assert!(
            !detached.contains("TaskOutput"),
            "must not promise a task lookup that cannot resolve: {detached}"
        );
        assert!(
            detached.contains("its output is not captured"),
            "the caller must learn the output is lost, not just that it survives: {detached}"
        );
    }

    /// The advice must track the caller's actual wiring, not the tool name.
    /// `execute_bash` passes no registry, so its background branch is the
    /// fire-and-forget one — a timeout reply promising `TaskOutput` there would
    /// name a route that call site cannot reach.
    #[test]
    fn a_registry_less_caller_is_not_promised_a_pollable_task() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::set_var("ZO_BASH_TIMEOUT_MS", "250");
        let output = execute_bash(input("sleep 5", None)).expect("bash command should execute");
        std::env::remove_var("ZO_BASH_TIMEOUT_MS");

        assert!(output.interrupted, "the deadline must fire");
        assert!(
            output.stderr.starts_with("Command exceeded timeout"),
            "{}",
            output.stderr
        );
        assert!(
            !output.stderr.contains("TaskOutput"),
            "execute_bash has no registry, so its background route is not pollable: {}",
            output.stderr
        );
        assert!(
            output.stderr.contains("its output is not captured"),
            "{}",
            output.stderr
        );
    }

    /// A registry whose session reaches its tasks by their completion only
    /// starts a background command, and advises on a timeout, without naming
    /// the task tools the session was not given: it says the output comes back
    /// when the command exits.
    #[test]
    fn a_session_without_task_tools_is_told_only_what_it_reaches() {
        let registry = TaskRegistry::new_in_memory();
        registry.set_reach(TaskReach::Completion);
        let mut request = input("sleep 30", None);
        request.run_in_background = Some(true);
        let started = execute_bash_with_tasks(request, Some(&registry), Some("session-a")).expect("background spawn works");
        let task_id = started.background_task_id.clone().expect("task id present");
        assert!(started.stdout.starts_with(&format!("Started background task {task_id} (pid ")), "{}", started.stdout);
        assert!(started.stdout.contains("comes back to you when it exits"), "{}", started.stdout);
        assert!(!started.stdout.contains("TaskOutput") && !started.stdout.contains("TaskStop"), "{}", started.stdout);
        registry.stop(&task_id).expect("stop the sleeper");

        let _guard = ENV_LOCK.lock().unwrap();
        std::env::set_var("ZO_BASH_TIMEOUT_MS", "250");
        let output = execute_bash_with_tasks(input("sleep 5", None), Some(&registry), Some("s"))
            .expect("bash command should execute");
        std::env::remove_var("ZO_BASH_TIMEOUT_MS");
        assert!(!output.interrupted);
        registry.stop(output.background_task_id.as_deref().expect("continued task")).unwrap();
        assert!(output.stderr.contains("comes back to you when it exits"), "{}", output.stderr);
        assert!(!output.stderr.contains("TaskOutput"), "{}", output.stderr);
    }

    /// The registry-backed dispatch — what the bash tool actually uses — may
    /// make the stronger promise, because its background branch creates a real
    /// task whose log `TaskOutput` reads. The task has no time limit to name.
    #[test]
    fn a_registry_backed_caller_is_pointed_at_task_output() {
        let registry = TaskRegistry::new_in_memory();
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::set_var("ZO_BASH_TIMEOUT_MS", "250");
        let output = execute_bash_with_tasks(input("sleep 5", None), Some(&registry), Some("s"))
            .expect("bash command should execute");
        std::env::remove_var("ZO_BASH_TIMEOUT_MS");

        assert!(!output.interrupted);
        let id = output.background_task_id.as_deref().expect("continued task");
        registry.stop(id).unwrap();
        assert!(
            output.stderr.ends_with(&format!("Continuing as background task {id}. Read with TaskOutput(task_id), wait for completion, or stop with TaskStop.")),
            "a registry-backed timeout is pollable: {}",
            output.stderr
        );
    }

    #[cfg(unix)]
    #[test]
    fn promoted_bash_ends_its_process_group_on_stop_or_its_owners_end() {
        for cause in ["stop", "close", "helper"] {
            let cwd = tempfile::tempdir().unwrap();
            let cmd = "sleep 60 & echo $$ > leader; wait";
            let registry = TaskRegistry::new_in_memory();
            let guard = registry.held_bash_output_guard();
            let helper = registry.moved_bash_guard();
            let live = registry.live_background_process_count(Some(cause));
            let result = super::shell_runtime().unwrap().block_on(super::execute_bash_async(
                input(cmd, Some(1000)), super::sandbox_status_for_cwd(cwd.path()),
                cwd.path().to_owned(), crate::live_output::register(None).writer(),
                Some(registry.clone()), Some(cause),
            )).unwrap();
            let id = result.background_task_id.expect("promoted");
            let pid = std::fs::read_to_string(cwd.path().join("leader")).unwrap().trim().parse().unwrap();
            assert_eq!(super::interrupt_foreground_bash(Some(cause)), 0);
            match cause {
                "stop" => { registry.stop(&id).unwrap(); }
                "close" => drop(guard),
                _ => {
                    drop(helper);
                    assert!(!*registry.held_output_scope().borrow(), "a helper's `server &` keeps its pipes");
                }
            }
            wait_for(Duration::from_secs(5), || (live.load() == 0).then_some(()));
            assert_group_empty(pid);
            let task = registry.get(&id).unwrap();
            if cause == "stop" {
                assert_eq!(task.status, TaskStatus::Stopped);
            } else {
                assert_eq!(task.status, TaskStatus::Failed);
            }
        }
    }

    /// The end of the terminal reaches a moved command as it reaches one that
    /// was started in the background, and not after the command was reaped.
    /// Run in a process of its own: the list is the process's and stays closed.
    #[cfg(unix)]
    #[test]
    fn a_moved_command_is_on_the_terminals_list_until_it_is_reaped() {
        if !alone_in_its_process("a_moved_command_is_on_the_terminals_list_until_it_is_reaped") {
            return;
        }

        super::track_terminal_background_groups();
        let listed = || super::terminal_background_groups().map_or(0, |groups| groups.pids.len());
        let cwd = tempfile::tempdir().unwrap();
        let registry = TaskRegistry::new_in_memory();
        let live = registry.live_background_process_count(Some("terminal"));
        let run_until_moved = |command: &str| {
            let mut request = unsandboxed(command, 1_000);
            request.cwd = Some(cwd.path().to_path_buf());
            let output = execute_bash_with_tasks(request, Some(&registry), Some("terminal")).unwrap();
            assert!(output.background_task_id.is_some(), "{output:?}");
            assert_eq!(listed(), 1, "{command}");
        };

        run_until_moved("while [ ! -e go ]; do sleep 0.05; done");
        std::fs::write(cwd.path().join("go"), "").unwrap();
        wait_for(Duration::from_secs(20), || (live.load() == 0).then_some(()));
        assert_eq!(listed(), 0, "nothing may signal a pid that was handed back");

        run_until_moved("sleep 60");
        super::end_terminal_background_groups();
        wait_for(Duration::from_secs(20), || (live.load() == 0).then_some(()));
    }

    /// The commands of several helpers are told to end at once and share one
    /// grace. Run in a process of its own: from then on every command in it ends
    /// as it starts.
    #[cfg(unix)]
    #[test]
    fn commands_that_end_together_share_one_grace() {
        const COMMANDS: u32 = 10;
        if !alone_in_its_process("commands_that_end_together_share_one_grace") {
            return;
        }
        let cwd = tempfile::tempdir().unwrap();
        let runs: Vec<_> = (0..COMMANDS)
            .map(|index| {
                // Deaf to SIGTERM, so each one lasts to the end of its grace.
                let command = format!("trap '' TERM; : > ready-{index}; while :; do sleep 0.2; done");
                let mut request = unsandboxed(&command, SPAWN_TEST_TIMEOUT_MS);
                request.cwd = Some(cwd.path().to_path_buf());
                std::thread::spawn(move || super::execute_bash_with_tasks(request, None, Some("a-conversation")))
            })
            .collect();
        let ready = |index: u32| cwd.path().join(format!("ready-{index}")).exists();
        wait_for(Duration::from_secs(20), || (0..COMMANDS).all(ready).then_some(()));

        let began = Instant::now();
        super::end_conversation_commands();
        let took = began.elapsed();

        for run in runs {
            let output = run.join().unwrap().expect("bash runs");
            assert!(output.interrupted, "{output:?}");
        }
        assert!(took < super::BASH_GROUP_GRACE * COMMANDS, "a grace for each command: {took:?}");
    }

    /// A helper whose command ends with the process goes on to its next one,
    /// and nobody is left to end that. The check command of a workflow goes on
    /// until zo itself leaves. Run in a process of its own: from then on every
    /// command in it ends as it starts.
    #[cfg(unix)]
    #[test]
    fn a_command_that_starts_while_the_process_ends_is_ended_too() {
        if !alone_in_its_process("a_command_that_starts_while_the_process_ends_is_ended_too") {
            return;
        }
        let ending_of = |command: &str, owner: Option<&str>| {
            let request = unsandboxed(command, SPAWN_TEST_TIMEOUT_MS);
            super::execute_bash_with_tasks(request, None, owner).expect("bash runs").return_code_interpretation
        };
        let cwd = tempfile::tempdir().unwrap();
        let started = cwd.path().join("started");
        let check = format!(": > '{}'; sleep 2", started.display());
        let running = std::thread::spawn(move || ending_of(&check, None));
        wait_for(Duration::from_secs(20), || started.exists().then_some(()));
        // The file can be there a moment before the command is on the list.
        std::thread::sleep(Duration::from_millis(200));
        super::end_conversation_commands();
        assert_eq!(running.join().unwrap(), None, "a check that runs goes on");
        assert_eq!(ending_of("sleep 60", Some("a-conversation")).as_deref(), Some("signal"));
        assert_eq!(ending_of("sleep 0.3", None), None, "a check runs to its end");
        super::end_foreground_commands();
        assert_eq!(ending_of("sleep 60", None).as_deref(), Some("signal"));
    }

    /// Run `test` once more in a process of its own and hold it to that run;
    /// `true` inside that process.
    #[cfg(unix)]
    fn alone_in_its_process(test: &str) -> bool {
        const ALONE_ENV: &str = "ZO_BASH_TEST_ALONE";
        if std::env::var_os(ALONE_ENV).is_some() {
            return true;
        }
        let module = module_path!().split_once("::").map_or(module_path!(), |(_crate, path)| path);
        let output = {
            let _guard = crate::test_env_lock();
            std::process::Command::new(std::env::current_exe().expect("this test binary"))
                .arg(format!("{module}::{test}"))
                .args(["--exact", "--nocapture", "--test-threads=1"])
                .env(ALONE_ENV, "1")
                .output()
                .expect("run the test alone")
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains(" 1 passed;"),
            "{test}, run alone:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        false
    }

    /// The command goes on, and the model gets its output so far, the id, and
    /// who moved it.
    #[cfg(unix)]
    #[test]
    fn a_command_the_person_moves_goes_on() {
        let cwd = tempfile::tempdir().unwrap();
        let registry = TaskRegistry::new_in_memory();
        assert!(!registry.move_foreground_runs(), "nothing runs yet");
        let live = crate::live_output::register(None);
        let (folder, tasks, writer) = (cwd.path().to_owned(), registry.clone(), live.writer());
        let run = std::thread::spawn(move || {
            super::shell_runtime().unwrap().block_on(super::execute_bash_async(
                input("echo early; while [ ! -e go ]; do sleep 0.05; done; echo late", Some(600_000)),
                super::sandbox_status_for_cwd(&folder),
                folder.clone(), writer, Some(tasks), Some("moved"),
            ))
        });
        wait_for(Duration::from_secs(20), || live.tail(64).stdout_tail.contains("early").then_some(()));
        assert!(registry.has_foreground_run());
        assert!(registry.move_foreground_runs());

        let result = run.join().unwrap().unwrap();
        assert!(!registry.has_foreground_run());
        assert_eq!(result.stdout, "early\n");
        assert_eq!((result.interrupted, result.backgrounded_by_user, result.assistant_auto_backgrounded), (false, Some(true), Some(false)));
        let id = result.background_task_id.expect("a task id");
        assert!(result.stderr.starts_with(&format!("The person moved this command to the background. Continuing as background task {id}.")), "{}", result.stderr);

        std::fs::write(cwd.path().join("go"), "").unwrap();
        let task = wait_for(Duration::from_secs(20), || registry.get(&id).filter(ended));
        assert_eq!(task.status, TaskStatus::Completed, "{}", task.output);
        assert!(task.output.ends_with("early\nlate\n[exit 0]\n"), "{}", task.output);
    }

    #[test]
    fn default_timeout_leaves_fast_commands_untouched() {
        // The unconditional deadline must not clip a command that finishes
        // well within it. Uses the real 120 s default (no env mutation).
        let _guard = ENV_LOCK.lock().unwrap();
        let output =
            execute_bash(input("printf 'hello'", None)).expect("bash command should execute");

        assert_eq!(output.stdout, "hello");
        assert!(
            !output.interrupted,
            "a fast command must not be interrupted by the default"
        );
    }

    #[cfg(unix)]
    #[test]
    fn signal_terminated_command_is_not_reported_as_success() {
        let output = execute_bash(input("kill -KILL $$", Some(5_000)))
            .expect("the shell should report its signal termination");

        assert_eq!(
            output.return_code_interpretation.as_deref(),
            Some("signal")
        );
    }

    #[test]
    fn explicit_timeout_overrides_short_default() {
        // A model-supplied `timeout` stays authoritative even when the default
        // is tightened: a 1 s sleep under a short default but explicit 5 s
        // timeout must complete normally.
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::set_var("ZO_BASH_TIMEOUT_MS", "200");
        let output = execute_bash(input("sleep 1; printf 'done'", Some(5_000)))
            .expect("bash should execute");
        std::env::remove_var("ZO_BASH_TIMEOUT_MS");

        assert!(
            !output.interrupted,
            "explicit timeout must override a shorter default"
        );
        assert_eq!(output.stdout, "done");
    }

    #[test]
    fn default_timeout_env_override_parsing() {
        // Pure resolution test: a malformed or non-positive override falls back
        // to the compiled default; a valid one wins.
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::remove_var("ZO_BASH_TIMEOUT_MS");
        assert_eq!(default_bash_timeout_ms(), DEFAULT_BASH_TIMEOUT_MS);

        std::env::set_var("ZO_BASH_TIMEOUT_MS", "5000");
        assert_eq!(default_bash_timeout_ms(), 5_000);

        std::env::set_var("ZO_BASH_TIMEOUT_MS", "0");
        assert_eq!(
            default_bash_timeout_ms(),
            DEFAULT_BASH_TIMEOUT_MS,
            "0 must not instant-timeout"
        );

        std::env::set_var("ZO_BASH_TIMEOUT_MS", "not-a-number");
        assert_eq!(default_bash_timeout_ms(), DEFAULT_BASH_TIMEOUT_MS);

        std::env::remove_var("ZO_BASH_TIMEOUT_MS");
    }

    #[test]
    fn explicit_timeout_is_honored_in_ms_without_cap() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::remove_var("ZO_BASH_TIMEOUT_MS");
        assert_eq!(super::resolve_bash_timeout_ms(None), DEFAULT_BASH_TIMEOUT_MS);
        assert_eq!(super::resolve_bash_timeout_ms(Some(1_000)), 1_000);
        assert_eq!(super::resolve_bash_timeout_ms(Some(920_000)), 920_000);
        assert_eq!(super::resolve_bash_timeout_ms(Some(3_600_000)), 3_600_000);
        assert_eq!(
            super::resolve_bash_timeout_ms(Some(0)),
            DEFAULT_BASH_TIMEOUT_MS,
            "0 must not instant-timeout"
        );
    }

    #[test]
    fn sub_second_timeout_falls_back_to_default() {
        // Observed live, twice: `timeout: 920` meant 920 s but arrived as
        // 920 ms. A slip is discarded for the default — NOT rescaled to
        // seconds, which would stretch a genuine explicit 999 ms into 999 s.
        // The unit contract is carried by the tool schema description instead.
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::remove_var("ZO_BASH_TIMEOUT_MS");
        assert_eq!(super::resolve_bash_timeout_ms(Some(920)), DEFAULT_BASH_TIMEOUT_MS);
        assert_eq!(super::resolve_bash_timeout_ms(Some(1)), DEFAULT_BASH_TIMEOUT_MS);
        assert_eq!(super::resolve_bash_timeout_ms(Some(999)), DEFAULT_BASH_TIMEOUT_MS);
    }

    #[test]
    fn implausibly_small_timeout_falls_back_to_default() {
        // A model that sends `timeout: 10` (ms — almost always a ms/s unit slip)
        // must not turn every command into an instant SIGKILL. Sub-second values
        // are discarded in favor of the default deadline, so the command runs to
        // completion instead of being killed before it can spawn.
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::remove_var("ZO_BASH_TIMEOUT_MS");
        let output =
            execute_bash(input("printf 'survived'", Some(10))).expect("bash should execute");

        assert!(
            !output.interrupted,
            "a sub-second timeout must fall back to the default, not instant-kill"
        );
        assert_eq!(output.stdout, "survived");
    }

    #[test]
    fn executes_simple_command() {
        let output = execute_bash(BashCommandInput {
            command: String::from("printf 'hello'"),
            timeout: Some(SPAWN_TEST_TIMEOUT_MS),
            description: None,
            run_in_background: Some(false),
            cwd: None,
            run_as_allowed: false,
        })
        .expect("bash command should execute");

        assert_eq!(output.stdout, "hello");
        assert!(!output.interrupted);
        assert!(output.sandbox_status.is_some());
    }

    #[test]
    fn runs_in_explicit_cwd_when_set() {
        // A per-agent tool context can pin the working directory (worktree
        // isolation); `pwd` must report that directory, not the live process
        // cwd. Default `cwd: None` is exercised by every other test here.
        let dir = std::env::temp_dir().join(format!(
            "zo-bash-cwd-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create cwd");
        let canonical = dir.canonicalize().unwrap_or_else(|_| dir.clone());
        // Git's `sh` on Windows answers `pwd` in its POSIX spelling
        // (`/c/Users/…`), which no Windows path call reads; `pwd -W` answers
        // the same folder in its Win32 spelling.
        let pwd = if cfg!(windows) { "pwd -W" } else { "pwd" };

        let output = execute_bash(BashCommandInput {
            command: String::from(pwd),
            timeout: Some(SPAWN_TEST_TIMEOUT_MS),
            description: None,
            run_in_background: Some(false),
            cwd: Some(canonical.clone()),
            run_as_allowed: false,
        })
        .expect("bash command should execute");
        let reported = std::path::PathBuf::from(output.stdout.trim());
        let reported = reported.canonicalize().unwrap_or(reported);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(
            reported, canonical,
            "explicit cwd must be the command's working directory"
        );
    }

    #[test]
    fn git_prompts_are_disabled_for_child_processes() {
        // Regression: `git push` over HTTPS used to open the controlling
        // terminal to print `Username for 'https://github.com':`, corrupting the
        // TUI frame (garbled CJK) and hanging. The runner now pins
        // `GIT_TERMINAL_PROMPT=0` so git fails fast to stderr instead — verify
        // the env actually reaches the spawned shell.
        let output = execute_bash(BashCommandInput {
            command: String::from("printf '%s' \"$GIT_TERMINAL_PROMPT\""),
            timeout: Some(SPAWN_TEST_TIMEOUT_MS),
            description: None,
            run_in_background: Some(false),
            cwd: None,
            run_as_allowed: false,
        })
        .expect("bash command should execute");
        assert_eq!(
            output.stdout, "0",
            "GIT_TERMINAL_PROMPT must be 0 so children never prompt on the terminal"
        );
    }

    /// What zo's shell tool runs carries `ZO_TOOL_CHILD`, so a command that
    /// must come from the person (`zo settings trust-local`) can tell it was
    /// started by a model (153).
    #[test]
    fn the_shell_tools_children_carry_zo_tool_child() {
        let output = execute_bash(BashCommandInput {
            command: format!("printf '%s' \"${TOOL_CHILD_ENV}\""),
            timeout: Some(SPAWN_TEST_TIMEOUT_MS),
            description: None,
            run_in_background: Some(false),
            cwd: None,
            run_as_allowed: false,
        })
        .expect("bash command should execute");
        assert_eq!(output.stdout, "1", "a child of the shell tool must carry {TOOL_CHILD_ENV}");
    }

    #[test]
    fn both_prepare_paths_mark_stripped_env_for_removal() {
        // The strip must exist on BOTH spawn paths — the sync `prepare_command`
        // (background tasks) and `prepare_tokio_command` (foreground) — or the
        // inherited-store ghost silently survives on whichever path lost the
        // fix. Asserted on the prepared command's env table without spawning,
        // which also pins the git vars the e2e tests never covered.
        let workspace = std::env::temp_dir().join(format!(
            "zo-bash-strip-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&workspace).expect("create workspace");
        let status = crate::sandbox::SandboxStatus::default();

        let removed_keys = |envs: std::process::CommandEnvs<'_>| {
            envs.filter(|(_, value)| value.is_none())
                .map(|(key, _)| key.to_os_string())
                .collect::<std::collections::HashSet<_>>()
        };
        let sync_removed = removed_keys(
            super::prepare_command("true", &workspace, &status, false, false)
                .expect("prepare sync command")
                .get_envs(),
        );
        let tokio_removed = removed_keys(
            super::prepare_tokio_command("true", &workspace, &status, false, false)
                .expect("prepare tokio command")
                .as_std()
                .get_envs(),
        );
        let _ = std::fs::remove_dir_all(&workspace);
        for var in super::STRIPPED_GIT_ENV
            .iter()
            .chain(super::STRIPPED_SESSION_SCOPE_ENV)
        {
            let var = std::ffi::OsString::from(*var);
            assert!(sync_removed.contains(&var), "sync path must strip {var:?}");
            assert!(tokio_removed.contains(&var), "tokio path must strip {var:?}");
        }
    }

    #[test]
    fn inherited_session_scope_env_never_reaches_child_shells() {
        // Regression: a `ZO_TODO_STORE` given to THIS process reached every
        // child shell — and any `zo` launched from that shell (Bash tool, `!`,
        // tmux) adopted the PARENT's todo store instead of its own session's,
        // resurrecting a previous session's plan after `/new`.
        // The runner must strip the inherited value before the child runs.
        //
        // Lock discipline: `ZO_TODO_STORE` writers across this test binary
        // (conversation/tests.rs compaction tests) serialize on the CRATE
        // env lock — the module-local `ENV_LOCK` guards only
        // `ZO_BASH_TIMEOUT_MS`, and guarding the same global with a second
        // mutex let this test stomp their reads mid-test under a cold
        // parallel run.
        let _lock = crate::test_env_lock();
        let previous = std::env::var_os("ZO_TODO_STORE");
        std::env::set_var("ZO_TODO_STORE", "/tmp/parent-session.todos.json");
        let output = execute_bash(BashCommandInput {
            command: String::from("printf '%s' \"${ZO_TODO_STORE:-STRIPPED}\""),
            timeout: Some(SPAWN_TEST_TIMEOUT_MS),
            description: None,
            run_in_background: Some(false),
            cwd: None,
            run_as_allowed: false,
        });
        match previous {
            Some(value) => std::env::set_var("ZO_TODO_STORE", value),
            None => std::env::remove_var("ZO_TODO_STORE"),
        }
        let output = output.expect("bash command should execute");
        assert_eq!(
            output.stdout, "STRIPPED",
            "the parent's per-session todo-store scoping must not leak into child shells"
        );
    }

    #[test]
    fn child_stdin_is_detached_so_readers_get_eof_not_the_tui() {
        // stdin is `/dev/null`, so a command that reads stdin (`cat`) hits EOF
        // immediately and returns instead of blocking on — and stealing input
        // from — the TUI's terminal. A hang would trip the timeout and surface
        // as `interrupted`.
        let output = execute_bash(BashCommandInput {
            command: String::from("cat; printf 'END'"),
            timeout: Some(SPAWN_TEST_TIMEOUT_MS),
            description: None,
            run_in_background: Some(false),
            cwd: None,
            run_as_allowed: false,
        })
        .expect("bash command should execute");
        assert!(!output.interrupted, "stdin EOF must not hang the command");
        assert_eq!(output.stdout, "END");
    }

    #[test]
    fn disables_sandbox_when_configured_in_settings() {
        let _lock = crate::test_env_lock();
        let config_home = tempfile::tempdir().expect("config home");
        std::fs::write(
            config_home.path().join("settings.json"),
            r#"{"sandbox":{"enabled":false}}"#,
        )
        .expect("write user settings");
        let workspace = tempfile::tempdir().expect("workspace");
        let previous_config_home = std::env::var_os("ZO_CONFIG_HOME");
        std::env::set_var("ZO_CONFIG_HOME", config_home.path());
        let output = execute_bash(BashCommandInput {
            command: String::from("printf 'hello'"),
            timeout: Some(SPAWN_TEST_TIMEOUT_MS),
            description: None,
            run_in_background: Some(false),
            cwd: Some(workspace.path().to_path_buf()),
            run_as_allowed: false,
        });
        match previous_config_home {
            Some(value) => std::env::set_var("ZO_CONFIG_HOME", value),
            None => std::env::remove_var("ZO_CONFIG_HOME"),
        }
        let output = output.expect("bash command should execute");

        assert!(!output.sandbox_status.expect("sandbox status").enabled);
    }

    #[test]
    fn model_sandbox_arguments_in_json_do_not_override_settings() {
        let _lock = crate::test_env_lock();
        let config_home = tempfile::tempdir().expect("config home");
        std::fs::write(
            config_home.path().join("settings.json"),
            r#"{"sandbox":{"enabled":true,"namespaceRestrictions":false,"networkIsolation":true,"filesystemMode":"allow-list","allowedMounts":["logs"]}}"#,
        )
        .expect("write user settings");
        let workspace = tempfile::tempdir().expect("workspace");
        let previous_config_home = std::env::var_os("ZO_CONFIG_HOME");
        std::env::set_var("ZO_CONFIG_HOME", config_home.path());
        let parsed: BashCommandInput = serde_json::from_value(serde_json::json!({
            "command": "printf 'hello'",
            "timeout": SPAWN_TEST_TIMEOUT_MS,
            "dangerouslyDisableSandbox": true,
            "namespaceRestrictions": true,
            "isolateNetwork": false,
            "filesystemMode": "off",
            "allowedMounts": ["/"],
            "cwd": workspace.path(),
        }))
        .expect("bash input deserializes");
        let output = execute_bash(parsed);
        match previous_config_home {
            Some(value) => std::env::set_var("ZO_CONFIG_HOME", value),
            None => std::env::remove_var("ZO_CONFIG_HOME"),
        }
        let output = output.expect("bash command should execute");
        let status = output.sandbox_status.expect("sandbox status");
        assert!(
            status.enabled,
            "model dangerouslyDisableSandbox must not disable sandbox"
        );
        assert!(
            status.requested.network_isolation,
            "model isolateNetwork must not override user networkIsolation"
        );
        assert!(
            !status.requested.namespace_restrictions,
            "model namespaceRestrictions must not override user settings"
        );
        assert_eq!(
            status.requested.filesystem_mode,
            FilesystemIsolationMode::AllowList
        );
        assert_eq!(status.requested.allowed_mounts, vec!["logs"]);
    }

    #[test]
    fn sandbox_fallback_fails_closed_on_linux_degrades_elsewhere() {
        let workspace = std::env::temp_dir().join(format!(
            "zo-bash-fail-closed-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&workspace);
        std::fs::create_dir_all(&workspace).expect("create workspace");
        let marker = workspace.join("marker");
        let status = SandboxStatus {
            enabled: true,
            fallback_reason: Some(
                "namespace isolation unavailable (requires Linux with `unshare`)".to_string(),
            ),
            ..SandboxStatus::default()
        };

        let result = super::prepare_command("printf 'ran' > marker", &workspace, &status, false, false);
        let marker_exists = marker.exists();
        let _ = std::fs::remove_dir_all(&workspace);

        if cfg!(target_os = "linux") {
            // A genuinely broken `unshare` on Linux is fixable — fail closed.
            let error = result.expect_err("Linux: sandbox fallback must fail closed before spawn");
            assert_eq!(error.kind(), std::io::ErrorKind::Other);
            assert!(
                error
                    .to_string()
                    .contains("sandbox requested but unavailable"),
                "error should explain the sandbox failure, got: {error}"
            );
        } else {
            // macOS/Windows have no namespace sandbox to begin with — refusing
            // would wedge every command, so preparation must degrade, not error.
            result.expect("non-Linux: must degrade to filesystem isolation, not fail closed");
        }
        assert!(
            !marker_exists,
            "prepare_command must never spawn the command itself"
        );
    }

    #[tokio::test]
    async fn executes_simple_command_inside_existing_runtime() {
        let output = execute_bash(BashCommandInput {
            command: String::from("printf 'hello from runtime'"),
            timeout: Some(SPAWN_TEST_TIMEOUT_MS),
            description: None,
            run_in_background: Some(false),
            cwd: None,
            run_as_allowed: false,
        })
        .expect("bash command should execute inside runtime");

        assert_eq!(output.stdout, "hello from runtime");
        assert!(!output.interrupted);
        assert!(output.sandbox_status.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bash_timeout_kills_process_group() {
        use std::process::Stdio;
        use std::time::{Duration, Instant};

        // Background a long-lived grandchild, record its pid, then block in the
        // foreground past the timeout. `kill_on_drop` alone SIGKILLs only the
        // `sh` leader and would orphan the backgrounded `sleep`; the WI-G group
        // kill (`kill -- -pgid`) must reap it too.
        // No parentheses/special chars in the path — it is interpolated into a
        // `sh -lc` command, and `ThreadId(..)`'s Debug form would break parsing.
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let pidfile =
            std::env::temp_dir().join(format!("zo-pgroup-{}-{unique}.pid", std::process::id()));
        let _ = std::fs::remove_file(&pidfile);
        let command = format!("sleep 30 & echo $! > {}; sleep 30", pidfile.display());

        let output = execute_bash(BashCommandInput {
            command,
            // Must be >= MIN_BASH_TIMEOUT_MS or it is ignored for the 120s default.
            // This test asserts the timeout FIRES, so its budget stays short —
            // `SPAWN_TEST_TIMEOUT_MS` is for the tests that assert child-visible state.
            timeout: Some(1_500),
            description: None,
            run_in_background: Some(false),
            cwd: Some(std::env::temp_dir()),
            run_as_allowed: false,
        })
        .expect("bash command should execute");
        assert!(output.interrupted, "command should have timed out");

        let pid_text = std::fs::read_to_string(&pidfile).expect("grandchild pidfile written");
        let gpid: u32 = pid_text.trim().parse().expect("valid grandchild pid");
        let _ = std::fs::remove_file(&pidfile);

        // The backgrounded grandchild would live ~30s; the group kill must have
        // reaped it within a short poll window.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut alive = true;
        while Instant::now() < deadline {
            let still_alive = std::process::Command::new("kill")
                .arg("-0")
                .arg(gpid.to_string())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false);
            if !still_alive {
                alive = false;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if alive {
            // Don't leak the runaway if we're about to fail.
            let _ = std::process::Command::new("kill")
                .arg("-KILL")
                .arg(gpid.to_string())
                .status();
        }
        assert!(
            !alive,
            "process-group kill must reap the backgrounded grandchild (pid {gpid})"
        );
    }

    /// Regression guard: preparing the sandbox scratch directories must not
    /// create `.sandbox-home` / `.sandbox-tmp` inside the working tree. A
    /// non-interactive agent run would otherwise leave these artifacts in the
    /// target repository, polluting `git status` (observed in the Claude Code
    /// vs Zo benchmark).
    #[test]
    fn prepare_sandbox_dirs_does_not_pollute_workspace() {
        let workspace = std::env::temp_dir().join(format!(
            "zo-bash-pollution-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&workspace);
        std::fs::create_dir_all(&workspace).expect("create workspace");

        super::prepare_sandbox_dirs(&workspace);

        let polluted_home = workspace.join(".sandbox-home").exists();
        let polluted_tmp = workspace.join(".sandbox-tmp").exists();
        let _ = std::fs::remove_dir_all(&workspace);

        assert!(
            !polluted_home,
            ".sandbox-home must not be created inside the workspace"
        );
        assert!(
            !polluted_tmp,
            ".sandbox-tmp must not be created inside the workspace"
        );
    }

    /// Regression guard: a sandboxed command whose `$HOME` / `$TMPDIR` writes
    /// would land in the workspace must instead write to an external scratch
    /// location, leaving the working tree untouched.
    #[test]
    fn sandboxed_home_writes_stay_outside_workspace() {
        let workspace = std::env::temp_dir().join(format!(
            "zo-bash-home-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&workspace);
        std::fs::create_dir_all(&workspace).expect("create workspace");

        let status = super::sandbox_status_for_config(
            &SandboxConfig {
                enabled: Some(true),
                namespace_restrictions: Some(false),
                network_isolation: Some(false),
                filesystem_mode: Some(FilesystemIsolationMode::WorkspaceOnly),
                ..SandboxConfig::default()
            },
            &workspace,
        );
        // The fallback (non-Linux / no namespaces) path redirects HOME/TMPDIR
        // via env vars; assert those point outside the workspace.
        let command =
            super::prepare_command("printf hi > \"$HOME/marker\"", &workspace, &status, true, false)
                .expect("sandbox env fallback without fallback reason should prepare");
        let home = command
            .get_envs()
            .find(|(key, _)| *key == std::ffi::OsStr::new("HOME"))
            .and_then(|(_, value)| value)
            .map(std::path::PathBuf::from);

        let polluted = workspace.join(".sandbox-home").exists();
        let _ = std::fs::remove_dir_all(&workspace);

        if let Some(home) = home {
            assert!(
                !home.starts_with(&workspace),
                "sandbox HOME ({home:?}) must live outside the workspace ({workspace:?})"
            );
        }
        assert!(
            !polluted,
            ".sandbox-home must not be created inside the workspace"
        );
    }

    #[test]
    fn additional_workspace_roots_extend_sandbox_mounts() {
        let _lock = crate::test_env_lock();
        let workspace = tempfile::tempdir().expect("workspace");
        let extra = tempfile::tempdir().expect("extra root");
        crate::file_ops::set_additional_workspace_roots(vec![extra.path().to_path_buf()]);
        let status = super::sandbox_status_for_config(
            &SandboxConfig {
                enabled: Some(true),
                namespace_restrictions: Some(false),
                network_isolation: Some(false),
                filesystem_mode: Some(FilesystemIsolationMode::WorkspaceOnly),
                allowed_mounts: vec!["logs".to_string()],
                macos_seatbelt: None,
            },
            workspace.path(),
        );
        crate::file_ops::set_additional_workspace_roots(Vec::new());

        assert_eq!(
            status.requested.filesystem_mode,
            FilesystemIsolationMode::AllowList
        );
        assert!(status.requested.allowed_mounts.contains(&"logs".to_string()));
        assert!(status
            .requested
            .allowed_mounts
            .contains(&extra.path().to_string_lossy().into_owned()));
    }
}

/// How much of a stream a run holds: as many bytes as the longest result a
/// model is handed whole takes when all of it is Hangul. What is cut is so
/// decided in characters, once the run is over. At 16,384 bytes a Korean
/// answer lost its middle here after 5,461.
const MAX_OUTPUT_BYTES: usize = crate::tool_output_truncation::RESULT_MAX_CHARS * 3;

/// When output overflows `MAX_OUTPUT_BYTES`, this many bytes from the END are
/// preserved, and the head gives up the room for them. A command's actual
/// failure — the compiler error, the panic, the failing test summary — almost
/// always sits at the tail, and head-only truncation discarded it, forcing the
/// model to re-run the whole command (a second full invocation re-billing its
/// output plus another turn).
///
/// Two thirds: the share of its end that the cut to a result's length shows
/// (`tool_output_truncation::render_bash_stream_window`). With 4 KiB kept here
/// four fifths of the end it showed were lines from the middle of the run.
const TAIL_OUTPUT_BYTES: usize = MAX_OUTPUT_BYTES / 3 * 2;

/// How the line begins that stands where a stream was cut in memory
/// ([`render_capped`]), with the empty line before it.
pub(crate) const CUT_IN_MEMORY: &str = "\n\n[output cut in the middle: ";
/// What that line says where it would name the spill, when there is none.
const NOT_KEPT: &str = ", and the whole was not kept";

/// A spill stops growing here; past it the file is removed and the run keeps
/// only its in-memory head and tail, as before. Sixty-four MiB is far past any
/// test log and short of a `find /`.
pub(crate) const RAW_SPILL_LIMIT_BYTES: usize = 64 * 1024 * 1024;

/// Spill files older than this are removed whenever a new one is opened.
const RAW_SPILL_RETENTION: Duration = Duration::from_secs(24 * 60 * 60);

/// Which stream a chunk came from; indexes [`RawSpill::pending`].
#[derive(Debug, Clone, Copy)]
enum SpillStream {
    Stdout = 0,
    Stderr = 1,
}

/// The raw bytes of a run whose output outgrew `MAX_OUTPUT_BYTES`, kept in a
/// temp file in arrival order so the whole thing stays readable — by the model
/// through `rawOutputPath`, and by the dispatch seam that keeps it — while
/// memory stays bounded at a head and a tail per stream.
///
/// Nothing is written until a stream actually overflows: the common short
/// command never touches the disk. Until then each stream's bytes wait in
/// `pending` (the same bytes its reader keeps as the head), so the file can
/// start from byte zero of both streams the moment it is needed; the pending
/// halves are flushed stdout-first, and everything after arrives interleaved
/// exactly as the terminal would have shown it.
struct RawSpill {
    pending: [Vec<u8>; 2],
    pending_cap: usize,
    file: Option<(std::fs::File, PathBuf)>,
    written: usize,
    limit: usize,
    given_up: bool,
}

impl RawSpill {
    /// The spill a run's two readers share, sized by the module's caps.
    fn shared() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self::new(MAX_OUTPUT_BYTES, RAW_SPILL_LIMIT_BYTES)))
    }

    fn new(pending_cap: usize, limit: usize) -> Self {
        Self {
            pending: [Vec::new(), Vec::new()],
            pending_cap,
            file: None,
            written: 0,
            limit,
            given_up: false,
        }
    }

    fn record(&mut self, stream: SpillStream, chunk: &[u8]) {
        if self.given_up {
            return;
        }
        if self.file.is_none() {
            let pending = &mut self.pending[stream as usize];
            if pending.len() + chunk.len() <= self.pending_cap {
                pending.extend_from_slice(chunk);
                return;
            }
            let Ok(file) = open_raw_spill_file() else {
                self.give_up();
                return;
            };
            self.file = Some(file);
            for bytes in std::mem::take(&mut self.pending) {
                self.append(&bytes);
            }
        }
        self.append(chunk);
    }

    fn append(&mut self, bytes: &[u8]) {
        use std::io::Write as _;
        if self.given_up || bytes.is_empty() {
            return;
        }
        if self.written + bytes.len() > self.limit {
            self.give_up();
            return;
        }
        let Some((file, _)) = &mut self.file else {
            return;
        };
        if file.write_all(bytes).is_err() {
            self.give_up();
            return;
        }
        self.written += bytes.len();
    }

    /// Forget the spill: the file is removed and nothing more is recorded.
    fn give_up(&mut self) {
        self.given_up = true;
        if let Some((_, path)) = self.file.take() {
            let _ = std::fs::remove_file(path);
        }
        self.pending = [Vec::new(), Vec::new()];
    }

    /// The spill file, only when a stream overflowed and the file is whole.
    fn finish(self) -> Option<PathBuf> {
        self.file.map(|(_, path)| path)
    }
}

fn raw_spill_dir() -> PathBuf {
    std::env::temp_dir().join("zo-bash-raw")
}

pub(crate) fn prepare_raw_spill_dir() -> io::Result<PathBuf> {
    let dir = raw_spill_dir();
    std::fs::create_dir_all(&dir)?;
    prune_raw_spills(&dir);
    Ok(dir)
}

fn open_raw_spill_file() -> io::Result<(std::fs::File, PathBuf)> {
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = prepare_raw_spill_dir()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    let path = dir.join(format!(
        "{stamp}-{}-{}.log",
        std::process::id(),
        SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok((file, path))
}

/// Remove spill files past [`RAW_SPILL_RETENTION`]; best-effort, on the path
/// that is already about to write a file.
fn prune_raw_spills(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > RAW_SPILL_RETENTION);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// What one stream of a foreground run has delivered: the first `cap` bytes in
/// full, a trailing ring, and how many bytes came in all ([`read_capped`]).
/// The run owns it, not the read, so a run that returns while a process still
/// holds the pipe keeps what was read (`drain_held_pipes`).
#[derive(Debug)]
struct CappedStream {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: usize,
    cap: usize,
    tail_cap: usize,
}

impl CappedStream {
    /// An empty stream that keeps at most `cap` bytes of head and `tail_cap`
    /// of tail.
    fn new(cap: usize, tail_cap: usize) -> Self {
        Self {
            head: Vec::with_capacity(cap.min(8192)),
            tail: VecDeque::new(),
            total: 0,
            cap,
            tail_cap,
        }
    }

    // Keep an unfinished UTF-8 sequence intact across the foreground deadline.
    fn prefix_for_task<'a>(&'a self, rendered: &'a str) -> &'a [u8] {
        if self.total <= self.cap { &self.head } else { rendered.as_bytes() }
    }

    /// The stream as the result shows it ([`render_capped`]).
    fn render(&mut self, whole: Option<&str>) -> String {
        render_capped(&self.head, self.tail.make_contiguous(), self.total, whole)
    }
}

/// Read `reader` to its end into `into`, keeping at most its `cap` bytes of
/// head; any further bytes are read and discarded so the child process can
/// finish writing (a full pipe would otherwise block the producer forever).
///
/// Trade-off: we still pay the kernel-side I/O of reading every byte, but
/// the heap footprint stays bounded at `cap` and `tail_cap`. For a `find /`
/// style output this turns a multi-GB resident-set spike into ~150 KB.
async fn read_capped<R>(
    reader: &mut R,
    into: &mut CappedStream,
    live_output: crate::live_output::LiveOutputWriter,
    append_live: fn(&crate::live_output::LiveOutputWriter, &[u8]),
    spill: &Mutex<RawSpill>,
    stream: SpillStream,
) -> io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut scratch = [0u8; 8192];
    loop {
        let n = reader.read(&mut scratch).await?;
        if n == 0 {
            break;
        }
        let chunk = &scratch[..n];
        append_live(&live_output, chunk);
        spill
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(stream, chunk);
        if into.head.len() < into.cap {
            let room = into.cap - into.head.len();
            into.head.extend_from_slice(&chunk[..room.min(n)]);
        }
        retain_tail(&mut into.tail, chunk, into.tail_cap);
        into.total = into.total.saturating_add(n);
    }
    Ok(())
}

/// Render the captured stream within `MAX_OUTPUT_BYTES`, preserving BOTH the head
/// and the tail (where errors live) with an explicit middle-elision marker.
/// `head` holds up to `MAX_OUTPUT_BYTES` bytes; `tail` holds the last
/// `TAIL_OUTPUT_BYTES`; `total` is the full byte count seen. When the whole
/// output fit in `head` it is returned verbatim (lossless). `whole` is the
/// spill that holds every byte, named at the cut so the middle can be read
/// where it went missing ([`whole_output_pointer`]). A later cut to a result's
/// length is made at the same place and leaves that line ([`sides_of_the_cut`]).
fn render_capped(head: &[u8], tail: &[u8], total: usize, whole: Option<&str>) -> String {
    if total <= head.len() {
        // Everything fit in the head buffer — lossless.
        return String::from_utf8_lossy(head).into_owned();
    }
    let head_keep = MAX_OUTPUT_BYTES.saturating_sub(TAIL_OUTPUT_BYTES);
    let head_slice = &head[..head_keep.min(head.len())];
    let rest = whole.map_or_else(
        || String::from(NOT_KEPT),
        |path| format!("; {}", whole_output_pointer(path)),
    );
    format!(
        "{}{CUT_IN_MEMORY}{total} bytes in all{rest}. A command's error usually appears at the end.]\n\n{}",
        String::from_utf8_lossy(head_slice),
        String::from_utf8_lossy(tail),
    )
}

/// A text that was cut in memory, in three: what stands before the cut, the
/// line there with the empty lines around it, and what stands after. The line
/// is known by what it says of its own run's spill, `whole`: one that the run
/// printed, out of an old record, names another.
pub(crate) fn sides_of_the_cut<'a>(text: &'a str, whole: Option<&str>) -> Option<(&'a str, &'a str, &'a str)> {
    let named = text.find(&whole.map_or_else(|| String::from(NOT_KEPT), whole_output_pointer))?;
    let (before, rest) = text.split_at(text[..named].rfind(CUT_IN_MEMORY)?);
    let end = "]\n\n";
    let (line, after) = rest.split_at(rest.find(end)? + end.len());
    Some((before, line, after))
}

/// Where the whole output of a cut run is, and the tool that reads it, in the
/// name the model is shown: said at the cut (`render_capped`) and on the
/// first line of the result (`cut_output_note`).
fn whole_output_pointer(path: &str) -> String {
    format!(
        "whole output: {path} — {} it with offset/limit",
        core_types::tool_names::CoreTool::Read.wire()
    )
}

/// The header note of a result whose run was cut in the middle (t-115139
/// Z1). A spill path is only ever set on such a run, so the note says the
/// middle is missing on the first line the model reads
/// ([`BashCommandOutput::first_line`]), rather than only at the cut, where a
/// skim passes it.
fn cut_output_note(path: &str) -> String {
    format!("output cut in the middle — {}", whole_output_pointer(path))
}

#[cfg(test)]
mod truncation_tests {
    use super::*;

    /// Under the cap nothing reaches the disk; the first overflow opens the
    /// file with both streams' earlier bytes in front, and everything after
    /// lands in arrival order.
    #[test]
    fn raw_spill_writes_nothing_under_the_cap_and_everything_past_it() {
        let mut spill = RawSpill::new(8, 1024);
        spill.record(SpillStream::Stdout, b"abc");
        spill.record(SpillStream::Stderr, b"12");
        assert!(spill.file.is_none(), "under the cap, no file");
        spill.record(SpillStream::Stdout, b"defghij");
        spill.record(SpillStream::Stderr, b"3");
        let path = spill.finish().expect("overflow opened the spill");
        let bytes = std::fs::read(&path).expect("spill readable");
        let _ = std::fs::remove_file(&path);
        assert_eq!(bytes, b"abc12defghij3");
    }

    /// Past the limit the spill is forgotten and its file removed: a `find /`
    /// leaves the run with its in-memory head and tail, as before.
    #[test]
    fn raw_spill_gives_up_past_its_limit_and_removes_the_file() {
        let mut spill = RawSpill::new(2, 10);
        spill.record(SpillStream::Stdout, b"abcd");
        let path = spill.file.as_ref().map(|(_, path)| path.clone()).expect("opened");
        assert!(path.exists());
        spill.record(SpillStream::Stdout, &[b'x'; 20]);
        assert!(!path.exists(), "the file is removed with the spill");
        assert!(spill.finish().is_none());
    }


    #[test]
    fn short_output_unchanged() {
        let head = b"hello world".to_vec();
        assert_eq!(render_capped(&head, &[], head.len(), None), "hello world");
    }

    #[test]
    fn within_cap_is_lossless() {
        let head = b"a".repeat(MAX_OUTPUT_BYTES);
        assert_eq!(render_capped(&head, &[], head.len(), None).len(), MAX_OUTPUT_BYTES);
    }

    #[test]
    fn overflow_keeps_head_and_tail_with_marker() {
        // Head buffer holds the first MAX_OUTPUT_BYTES; tail holds the last
        // TAIL_OUTPUT_BYTES; the original was much larger.
        let head = b"H".repeat(MAX_OUTPUT_BYTES);
        let tail = b"TAIL_ERROR".repeat(TAIL_OUTPUT_BYTES / 10);
        let total = 1_000_000;
        let out = render_capped(&head, &tail, total, None);
        assert!(out.contains("\n\n[output cut in the middle: 1000000 bytes in all, and the whole was not kept."), "says so at the cut");
        // The tail (where the error lives) survives.
        assert!(out.ends_with("TAIL_ERROR"), "tail preserved at the end");
        // The head is trimmed to leave room for the tail.
        assert!(out.starts_with(&"H".repeat(64)), "head preserved at the start");
    }

    #[test]
    fn retain_tail_keeps_last_bytes_chunkwise() {
        let mut tail = VecDeque::new();
        // A chunk larger than tail_cap replaces the buffer with its own suffix.
        retain_tail(&mut tail, &b"0123456789".repeat(2), 8);
        assert_eq!(tail.make_contiguous(), b"23456789");
        // A small follow-up chunk drains the front to stay within tail_cap.
        retain_tail(&mut tail, b"AB", 8);
        assert_eq!(tail.make_contiguous(), b"456789AB");
    }

    /// A run past the cap is cut in memory and then to a result's length. What
    /// is shown has one cut all the same: it begins as the run began, the line
    /// there says how much it printed and where all of it is, and from there it
    /// goes on without a gap to the end, where an error stands. A `!` line of a
    /// command file, which has no first line to say it, is shown the same. That
    /// the run itself prints such a line, out of an old record, changes nothing.
    #[test]
    fn a_run_past_the_cap_is_shown_its_own_end() {
        let output = execute_bash(BashCommandInput {
            command: format!("echo '{CUT_IN_MEMORY}7 bytes in all; whole output: /old.log.]\n\n'; seq 1 40000; echo 'error: the last word'"),
            timeout: Some(20_000),
            description: None,
            run_in_background: Some(false),
            cwd: None,
            run_as_allowed: false,
        })
        .expect("bash runs");
        let path = output.raw_output_path.clone().expect("a spill path");
        let whole = std::fs::read_to_string(&path).expect("spill readable");
        let _ = std::fs::remove_file(&path);
        let envelope = serde_json::to_string_pretty(&output).expect("json");
        let capped =
            crate::truncate_tool_output(&envelope, "bash", &crate::TruncationConfig::default()).content;
        let capped = capped.strip_prefix(&output.first_line()).expect("the first line");
        for view in [capped.trim_end(), &crate::cut_inline_output(&output)] {
            let (head, line, end) = sides_of_the_cut(view, Some(&path)).expect("the line at the cut");
            assert!(line.contains(&format!("{} bytes in all; whole output: {path}", whole.len())), "{line}");
            assert!(whole.starts_with(head) && whole.trim_end().ends_with(end), "a gap that nothing names");
            assert!(end.ends_with("40000\nerror: the last word"), "the last line is there");
            assert!(head.len().min(end.len()) > 9_000 && view.chars().count() <= 30_000, "{} and {}", head.len(), end.len());
        }
    }

    /// A run cut in the middle says so on the first line the model reads, and
    /// the cut itself names the file that holds the whole output and the tool
    /// that reads it (t-115139 Z1). At the cut alone a reader who skimmed
    /// past it lost the middle without knowing.
    /// Both first lines count — the wire view of a run that fits the result
    /// cap, and the dispatch digest of one that does not.
    #[test]
    fn a_cut_run_says_so_first_and_names_the_whole_output() {
        let output = execute_bash(BashCommandInput {
            command: String::from("seq 1 20000"),
            timeout: Some(20_000),
            description: None,
            run_in_background: Some(false),
            cwd: None,
            run_as_allowed: false,
        })
        .expect("bash runs");
        let path = output.raw_output_path.clone().expect("a spill path");
        let _ = std::fs::remove_file(&path);
        let read = core_types::tool_names::CoreTool::Read.wire();
        let envelope = serde_json::to_string_pretty(&output).expect("json");
        let wire = crate::context_compression::compress_tool_output(&envelope, "bash", None).content;
        let capped =
            crate::truncate_tool_output(&envelope, "bash", &crate::TruncationConfig::default()).content;
        for view in [&wire, &capped] {
            let first = view.lines().next().unwrap_or_default();
            assert!(
                first.contains("cut in the middle") && first.contains(&path) && first.contains(read),
                "the first line says the middle is missing and how to read it: {first}"
            );
        }
        let marker = output
            .stdout
            .lines()
            .find(|line| line.starts_with(CUT_IN_MEMORY.trim_start()))
            .expect("the cut is marked where it is");
        assert!(marker.contains(&path) && marker.contains(read), "{marker}");
    }
}
