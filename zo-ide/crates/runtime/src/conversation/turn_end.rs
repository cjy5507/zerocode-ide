//! Turn-completion support for [`ConversationRuntime`]: exhausted-budget
//! closers, the `TurnEnd`-hook context builder, the changed-files snapshot, and
//! the deterministic spec-literal auto-patch (opt-in). Split out of `mod.rs` so the turn
//! loops there read as orchestration. Behaviour-preserving: these were
//! `ConversationRuntime` methods and module-level helpers, now `pub(super)`
//! where the loops in `mod.rs` (and tests) still reach them.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::session::{ContentBlock, ConversationMessage};
use crate::subagent_panes::AgeRule;

use super::{
    is_edit_or_write_tool, ApiClient, BudgetExhausted, ConversationRuntime, ToolExecutor,
    TurnSummary, WENT_ROUND,
};

/// Short, factual label for a turn-budget kind, used in both the synthetic
/// closing assistant message and the headless/stream notice.
fn budget_exhausted_label(kind: BudgetExhausted) -> &'static str {
    match kind {
        BudgetExhausted::Iterations => "Iteration budget",
        BudgetExhausted::Deadline => "Time budget",
        BudgetExhausted::ToolCalls => "Tool-call budget",
        BudgetExhausted::OutputTokens => "Output-token budget",
        BudgetExhausted::InputTokens => "Input-token budget",
        BudgetExhausted::VerificationTreadmill => "Verification loop",
        BudgetExhausted::ToolRepetition => WENT_ROUND,
    }
}

/// The user-facing one-liner recorded when a turn stops on an exhausted budget:
/// what ran out, that the work so far is preserved, and how to proceed. Kept
/// short and factual — the same text is used for the synthetic closer message,
/// the headless `eprintln`, and the streaming `System { Warn }` notice. A turn
/// that went round used up no budget, and going on as before leads back into it.
pub(super) fn budget_exhausted_notice(kind: BudgetExhausted, iterations: usize) -> String {
    let why = budget_exhausted_label(kind);
    if kind == BudgetExhausted::ToolRepetition {
        return format!(
            "[zo] Stopped after {iterations} iteration(s), the task not finished: {why}; the work \
             above is preserved. Say what to do differently, or narrow the task."
        );
    }
    format!(
        "[budget] {why} exhausted after {iterations} iteration(s); the work above is \
         preserved. Continue in a follow-up turn or narrow the task."
    )
}

/// [`budget_exhausted_notice`] for a turn its clock ended, naming which limit
/// did it (t-12076): no progress for a window nobody named, or a limit
/// somebody did.
pub(super) fn deadline_notice(iterations: usize, rule: AgeRule) -> String {
    let why = match rule {
        AgeRule::Quiet(_) => format!("the turn showed {}", rule.words()),
        AgeRule::Wall(_) => format!("the turn ran past {}", rule.words()),
    };
    format!(
        "[budget] {} exhausted after {iterations} iteration(s): {why}; the work above is \
         preserved. Continue in a follow-up turn or narrow the task.",
        budget_exhausted_label(BudgetExhausted::Deadline)
    )
}

/// Reminder installed on the turn AFTER a budget/treadmill closer, naming that
/// closer as a harness cutoff rather than the model's own decision to stop.
///
/// The closer is stored under the `assistant` role because the wire contract
/// requires it (a user turn is never left without an assistant response) — but
/// it is the harness speaking, not the model. Left unexplained, the next turn
/// reads "I've stopped here because I kept planning…" as its OWN last words and
/// is biased toward quitting again, a self-reinforcing stall no amount of
/// prompting undoes. This reminder is where that gets corrected. A turn that went
/// round gets none, for it also says to go on; its closer names zo as the one who
/// stopped it.
///
/// It carries no marker into the closer text itself: that message is also the
/// turn's `assistant_messages` tail, which [`super::final_assistant_text`]
/// surfaces as the headless `result` field — an internal control tag there would
/// leak into user-facing output. Mirrors
/// [`super::EMPTY_STREAM_CONTINUATION_REMINDER`], which solves the same problem
/// for the empty-stream fallback.
pub(super) fn turn_budget_continuation_reminder() -> &'static str {
    "[zo:turn-budget-continuation] <system-reminder>The previous turn ended because it hit a \
     harness execution budget, not because the work was finished and not because you decided to \
     stop — its closing message was written by the harness, not by you. The session state is \
     intact: the earlier request, tool calls, and results remain valid context. Continue from \
     exactly where it stopped and finish the remaining work; do not redo completed steps, do not \
     re-plan from scratch, and do not treat that closer as your own conclusion. If everything is \
     genuinely complete, summarize the outcome instead.</system-reminder>"
}

/// CC-style handback used as the assistant closer when the verification-treadmill
/// breaker force-ends a turn. Unlike the terse budget one-liner, the fix here is
/// human guidance (the loop won't converge on its own), so the closer reads as
/// the agent stopping and handing back rather than "continue in a follow-up".
fn verification_treadmill_handback() -> &'static str {
    "I've stopped here because I kept planning, validating, and re-checking without \
     actually changing any files — a self-verification loop that won't make progress on its \
     own. The work and findings above are preserved. Rather than keep re-verifying the same \
     thing, I'd like to hand this back: tell me how you'd like to proceed — confirm the \
     approach, point me at what's blocking, or narrow the task — and I'll continue from here."
}

/// The synthetic assistant message appended when a turn stops on an exhausted
/// budget (rather than a natural end), so the turn is well-formed — a user turn
/// is never left with no assistant response — and the cutoff is visible in the
/// transcript and on the headless path. Mirrors [`refusal_surfaced_message`].
/// The verification-treadmill stop gets a CC-style handback instead of the terse
/// budget line, since its fix is user direction, not "continue".
fn budget_exhausted_message(kind: BudgetExhausted, iterations: usize) -> ConversationMessage {
    // Text kept verbatim: this message is the turn's `assistant_messages` tail,
    // so it is what `final_assistant_text` reports as the headless `result`.
    // The "a harness stopped you, not your own judgement" framing belongs in the
    // next turn's reminder ([`turn_budget_continuation_reminder`]), never in
    // output the user reads.
    let text = match kind {
        BudgetExhausted::VerificationTreadmill => verification_treadmill_handback().to_string(),
        _ => budget_exhausted_notice(kind, iterations),
    };
    ConversationMessage::assistant(vec![ContentBlock::Text { text }])
}
pub(super) fn build_turn_end_hook_context(
    summary: &TurnSummary,
    loop_count: usize,
    files_changed: &[String],
    session_goal: Option<&str>,
) -> Value {
    let edit_write_count = summary
        .tool_results
        .iter()
        .filter_map(|message| message.blocks.first())
        .filter(|block| {
            matches!(
                block,
                ContentBlock::ToolResult { tool_name, .. }
                    if is_edit_or_write_tool(tool_name)
            )
        })
        .count();
    let last_assistant_message = summary
        .assistant_messages
        .iter()
        .rev()
        .flat_map(|message| message.blocks.iter().rev())
        .find_map(|block| match block {
            ContentBlock::Text { text } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        });
    let mut context = json!({
        "iterations": summary.iterations,
        "loop_count": loop_count,
        "stop_hook_active": loop_count > 0,
        "tool_results": summary.tool_results.len(),
        "edit_write_count": edit_write_count,
        "files_changed_count": files_changed.len(),
        "files_changed": files_changed,
    });
    if let Some(last_message) = last_assistant_message {
        context["last_assistant_message"] = Value::String(last_message.to_string());
    }
    // Stop-gate fuel: a `TurnEnd` hook judging "is the work done?" needs the
    // standing objective, not just turn mechanics.
    if let Some(goal) = session_goal {
        context["sessionGoal"] = Value::String(goal.to_string());
    }
    context
}
#[cfg(test)]
thread_local! {
    /// Test-only seam: counts [`changed_files_snapshot_async`] entries on the
    /// thread that awaits it — the streaming turn's TurnEnd `git diff`. Counted
    /// before the `spawn_blocking` hop, because the git run itself lands on
    /// another thread. A test that reads it drives the turn on a
    /// current-thread runtime, so the turn is awaited on the test's own thread.
    pub(crate) static TURN_END_SNAPSHOT_CALLS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// Async wrapper that runs [`changed_files_snapshot`] on a blocking thread.
///
/// The sync version spawns `git diff` and blocks until it returns. The
/// streaming turn calls it on the same `select!` task that drives the TUI
/// render tick, so on a large or index-locked working tree (e.g. a repo with a
/// multi-MB tracked blob) the synchronous `git` spawn froze the spinner/stream
/// mid-turn — the reported "도구 사용 중 멈춤". Offloaded, the turn task yields
/// while git runs, keeping the event loop live.
pub(crate) async fn changed_files_snapshot_async() -> Vec<String> {
    #[cfg(test)]
    TURN_END_SNAPSHOT_CALLS.with(|c| c.set(c.get() + 1));
    tokio::task::spawn_blocking(changed_files_snapshot)
        .await
        .unwrap_or_default()
}

pub(super) fn changed_files_snapshot() -> Vec<String> {
    let output = std::process::Command::new("git")
        .args([
            "--no-optional-locks",
            "diff",
            "--name-only",
            "HEAD",
            "--",
            ":(exclude)target",
            ":(exclude)node_modules",
            ":(exclude).build",
        ])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Whether `original` contains at least one *candidate* spec literal — a
/// single-backtick span the spec-literal autopatch could ever act on. This
/// uses the exact candidate filter from `decision-core`, including its rejection
/// of Markdown inline-code references such as `Cart.subtotal()`. When it returns
/// `false`, the autopatch is provably a no-op whatever this turn edited, so no
/// file is read.
pub(super) fn original_has_candidate_spec_literals(original: &str) -> bool {
    decision_core::has_candidate_spec_literals(original)
}

/// The deterministic postprocessor must never rewrite tests, fixtures, or
/// golden snapshots. Those files are evidence, not implementation output; in a
/// new/uncommitted repository they all appear in `git ls-files --others` and the
/// old gate could silently alter assertions the user explicitly protected.
fn spec_literal_autopatch_path_allowed(path: &str) -> bool {
    let path = std::path::Path::new(path);
    if path.components().any(|component| {
        matches!(
            component
                .as_os_str()
                .to_string_lossy()
                .to_ascii_lowercase()
                .as_str(),
            "test"
                | "tests"
                | "__tests__"
                | "fixtures"
                | "snapshots"
                | "golden"
                | "testdata"
        )
    }) {
        return false;
    }

    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let file_name = file_name.to_ascii_lowercase();
    !(file_name.starts_with("test_")
        || file_name.contains(".test.")
        || file_name.contains(".spec.")
        || file_name
            .split_once('.')
            .is_some_and(|(stem, _)| stem.ends_with("_test") || stem.ends_with("_spec")))
}

/// One file this turn's own file tools wrote, as its tool left it
/// (t-132606): where it is, which file it was — its volume and number, not
/// its name — and a digest of what it held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WrittenFile {
    path: PathBuf,
    file: (u64, u64),
    digest: [u8; 32],
}

impl WrittenFile {
    /// `path` as it stands now, when it is a file whose number this platform
    /// tells ([`file_id`]) and whose bytes can be read.
    fn read(path: PathBuf) -> Option<Self> {
        use std::io::Read as _;
        let mut file = std::fs::File::open(&path).ok()?;
        let id = file_id(&file)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).ok()?;
        Some(Self { path, file: (id.volume, id.number), digest: digest(&bytes) })
    }
}

/// The files this turn's own file tools wrote, in the order they wrote them
/// (t-132606) — the only files the spec-literal gate may rewrite. Each
/// built-in edit tool's result is read the moment its tool comes back, before
/// any hook speaks: a hook that fails after the file was saved does not unsay
/// the save. A patch that deletes a file takes its path off, one that moves a
/// file takes off the path it moved from — a file another writes there later
/// is not this turn's.
#[derive(Debug, Default)]
pub(super) struct TurnWrites(Vec<WrittenFile>);

impl TurnWrites {
    /// Read the result `output` of one call to `tool_name` (an error when
    /// `is_error`), its paths absolute or relative to `root`, the folder the
    /// file tools wrote under. A tool that writes elsewhere (another server's,
    /// a plugin's) is not one of them.
    pub(super) fn note(&mut self, tool_name: &str, output: &str, is_error: bool, root: &Path) {
        if is_error || !crate::compact::is_builtin_edit_tool(tool_name) {
            return;
        }
        let Some(envelope) = crate::compact::result_envelope(output) else {
            return;
        };
        let entries: Vec<&Value> = match envelope.get("files").and_then(Value::as_array) {
            Some(files) => files.iter().collect(),
            None => vec![&envelope],
        };
        for entry in entries {
            let Some(path) = entry.get("filePath").and_then(Value::as_str) else {
                continue;
            };
            let path = root.join(path);
            if let Some(from) = entry.get("movedFrom").and_then(Value::as_str) {
                let from = root.join(from);
                self.0.retain(|written| written.path != from);
            }
            self.0.retain(|written| written.path != path);
            if entry.get("kind").and_then(Value::as_str) != Some("delete") {
                self.0.extend(WrittenFile::read(path));
            }
        }
    }

    /// The files written, in order, leaving none.
    pub(super) fn take(&mut self) -> Vec<WrittenFile> {
        std::mem::take(&mut self.0)
    }
}

/// Spec-literal self-verify (deterministic auto-patch, t-132606): of the files
/// this turn's own tools wrote (`written`), each that reproduced a literal the
/// original request spelled out in backticks (e.g. a help marker
/// `` `(DEPRECATED)` ``) with the wrong case (`(Deprecated)`) is rewritten to
/// the exact case on disk. Returns the files it rewrote, relative to `root`,
/// the folder the file tools wrote under, for the turn to name. A file git
/// calls changed is not a target: that list holds the person's own edits from
/// before the turn.
/// Does NOT route through the model: a repair prompt only fixes the casing
/// ~50 % of the time (measured), whereas the marker is a pure substitution.
///
/// Only the file the tool left is rewritten, as the tool left it: a regular
/// file whose real path is inside `root` — a link or `..` that leads out is
/// not inside ([`file_inside`]) — opened as the very file that path names
/// ([`open_the_same_file`]), the same volume and number as when its tool came
/// back, holding the same bytes, and with no other name ([`FileId::links`]) —
/// a rewrite in place would change what that other name holds too. A file a
/// platform cannot number is not rewritten. `writable` is asked right before
/// each write: a session that turned read-only during the turn (`/plan on`)
/// stops it.
///
/// A free function (not an associated fn): the streaming dispatcher offloads
/// it through `spawn_blocking`, whose `'static` closure must not drag the
/// runtime's `C`/`T` type parameters along. Whether it runs at all is the
/// runtime's ([`ConversationRuntime::spec_literal_gate_runs`]).
pub(super) fn spec_literal_autopatch(
    original: &str,
    written: &[WrittenFile],
    root: &Path,
    writable: &dyn Fn() -> bool,
) -> Vec<String> {
    use std::io::Read as _;
    if written.is_empty() || !original_has_candidate_spec_literals(original) {
        return Vec::new();
    }
    let Ok(root) = root.canonicalize() else {
        return Vec::new();
    };
    let mut patched = Vec::new();
    for one in written {
        let Some((real, inside)) = file_inside(&root, &one.path) else {
            continue;
        };
        if !spec_literal_autopatch_path_allowed(&inside) {
            continue;
        }
        let Some((mut file, id)) = open_the_same_file(&real) else {
            continue;
        };
        if (id.volume, id.number) != one.file || id.links != 1 {
            continue;
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() || digest(&bytes) != one.digest {
            continue;
        }
        let Ok(content) = String::from_utf8(bytes) else {
            continue;
        };
        let mismatches = decision_core::detect_case_mismatched_literals(original, &content);
        if mismatches.is_empty() {
            continue;
        }
        let fixed = decision_core::apply_case_fixes(&content, &mismatches);
        if fixed == content {
            continue;
        }
        if !writable() {
            break;
        }
        if rewrite(&mut file, &fixed).is_ok() {
            patched.push(inside);
        }
    }
    patched
}

/// The regular file `path` names — absolute, or relative to `root`, a
/// canonical folder — when its real path, every link and `..` on the way
/// resolved, is inside `root`: that real path, and the same relative to
/// `root`.
fn file_inside(root: &Path, path: &Path) -> Option<(PathBuf, String)> {
    let real = root.join(path).canonicalize().ok()?;
    let inside = real.strip_prefix(root).ok()?.to_string_lossy().into_owned();
    std::fs::symlink_metadata(&real)
        .ok()?
        .is_file()
        .then_some((real, inside))
}

/// `real` opened to read and write, with its [`FileId`], when the file opened
/// is still the one `real` names — no link swapped into its way, no other
/// file moved onto it since it was resolved: the name opened again is the
/// same file — so the rewrite lands in that file and no other.
fn open_the_same_file(real: &Path) -> Option<(std::fs::File, FileId)> {
    let file = std::fs::OpenOptions::new().read(true).write(true).open(real).ok()?;
    let opened = file_id(&file)?;
    let named = file_id(&std::fs::File::open(real).ok()?)?;
    let unmoved = real.canonicalize().ok()?.as_path() == real;
    let plain = std::fs::symlink_metadata(real).ok()?.is_file();
    (unmoved && plain && (opened.volume, opened.number) == (named.volume, named.number))
        .then_some((file, opened))
}

/// Which file an open handle is — its volume and its number on it — and how
/// many names it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileId {
    volume: u64,
    number: u64,
    links: u64,
}

/// [`FileId`] of an open file: its device and inode on Unix; on Windows the
/// volume serial number and file index the handle reports. `None` where the
/// platform tells neither — the gate then rewrites nothing.
#[cfg(unix)]
fn file_id(file: &std::fs::File) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = file.metadata().ok()?;
    Some(FileId { volume: metadata.dev(), number: metadata.ino(), links: metadata.nlink() })
}

#[cfg(windows)]
fn file_id(file: &std::fs::File) -> Option<FileId> {
    use cap_fs_ext::MetadataExt as _;
    let metadata = cap_std::fs::File::from_std(file.try_clone().ok()?).metadata().ok()?;
    Some(FileId { volume: metadata.dev(), number: metadata.ino(), links: metadata.nlink() })
}

#[cfg(not(any(unix, windows)))]
fn file_id(_file: &std::fs::File) -> Option<FileId> {
    None
}

/// SHA-256 of `bytes`.
fn digest(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest as _;
    let mut out = [0u8; 32];
    out.copy_from_slice(&sha2::Sha256::digest(bytes));
    out
}

/// Replace what `file` holds with `text`, through the handle it was read by.
fn rewrite(file: &mut std::fs::File, text: &str) -> std::io::Result<()> {
    use std::io::{Seek as _, SeekFrom, Write as _};
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(text.as_bytes())
}

/// Whether the session may still write files: its live mode, which a
/// `/plan on` during the turn moves at once, is not read-only. A mode nobody
/// keeps says nothing against it; one that cannot be read says no.
pub(super) fn still_writes(live: Option<&std::sync::Mutex<Option<crate::PermissionMode>>>) -> bool {
    live.is_none_or(|cell| {
        cell.lock()
            .is_ok_and(|mode| *mode != Some(crate::PermissionMode::ReadOnly))
    })
}

/// The line a turn shows for the files the spec-literal gate rewrote.
pub(super) fn spec_literal_patched_note(patched: &[String]) -> String {
    format!(
        "spec-literal gate: auto-patched exact-case literal(s) in {}",
        patched.join(", ")
    )
}

impl<C, T> ConversationRuntime<C, T>
where
    C: ApiClient,
    T: ToolExecutor,
{
    /// Whether this finished turn runs the spec-literal gate
    /// ([`spec_literal_autopatch`]): only when the settings turned it on
    /// (`specLiteralAutopatchEnabled`), and never in a read-only turn — plan
    /// mode, a held `/goal`/`/loop` turn — which writes no file of its own.
    pub(super) fn spec_literal_gate_runs(&self) -> bool {
        self.spec_literal_autopatch_enabled
            && self.active_permission_mode() != crate::PermissionMode::ReadOnly
    }

    /// Read one tool call's result for the files its own tool wrote
    /// ([`TurnWrites::note`]), the moment it comes back and before any hook
    /// speaks — only where the spec-literal gate is on: a write is read and
    /// digested for it, and for nothing else (t-132606).
    pub(super) fn note_file_writes(&mut self, tool_name: &str, output: &str, is_error: bool) {
        if self.spec_literal_autopatch_enabled {
            let root = self.file_tool_root();
            self.turn_writes.note(tool_name, output, is_error, &root);
        }
    }

    /// The folder this turn's file tools wrote under, which the spec-literal
    /// gate reads what they wrote against (t-132606): the tool executor's
    /// ([`ToolExecutor::workspace_root`]) — a worktree switch moves the
    /// process's working directory, not that — else the process's.
    pub(super) fn file_tool_root(&self) -> PathBuf {
        self.tool_executor
            .workspace_root()
            .map_or_else(|| std::env::current_dir().unwrap_or_default(), Path::to_path_buf)
    }

    /// Assemble the [`TurnSummary`] for a completed turn. Shared by the sync
    /// ([`Self::run_turn_once`]) and streaming
    /// ([`Self::run_turn_streaming_with_images`]) loops, which built an identical
    /// record inline — `turn_output_tokens` is the in-turn output-token delta
    /// (cumulative-now minus the `turn_start_output_tokens` baseline captured at
    /// turn start). `verification_issues` starts empty.
    /// Append the synthetic budget-exhausted closer to the session, record it as
    /// this turn's terminal assistant iteration, and mirror it into
    /// `assistant_messages`. Shared by the sync and streaming budget seams; the
    /// caller maps the session-push error into its own turn-error type. When a
    /// budget check trips, the prior iteration has already closed the session
    /// well-formed (it ends on a `user` tool-result / input message), so
    /// appending an assistant closer keeps user/assistant alternation valid
    /// without any rollback — the whole point of preserving the work.
    pub(super) fn push_budget_exhausted_closer(
        &mut self,
        kind: BudgetExhausted,
        iterations: usize,
        assistant_messages: &mut Vec<ConversationMessage>,
    ) -> Result<(), String> {
        // Arm the next turn's continuation reminder: this closer is now in the
        // transcript under the assistant role, and the following turn must read
        // it as a harness cutoff rather than as its own give-up. Not after a turn
        // that went round: going on where it stopped would lead back into it.
        self.budget_closer_pending = kind != BudgetExhausted::ToolRepetition;
        let message = budget_exhausted_message(kind, iterations);
        self.push_closer(message, iterations, assistant_messages)
    }

    /// [`Self::push_budget_exhausted_closer`] for a turn its clock ended: the
    /// closer names the limit that did it (t-12076).
    pub(super) fn push_deadline_closer(
        &mut self,
        iterations: usize,
        rule: AgeRule,
        assistant_messages: &mut Vec<ConversationMessage>,
    ) -> Result<(), String> {
        self.budget_closer_pending = true;
        let text = deadline_notice(iterations, rule);
        let message = ConversationMessage::assistant(vec![ContentBlock::Text { text }]);
        self.push_closer(message, iterations, assistant_messages)
    }

    fn push_closer(
        &mut self,
        message: ConversationMessage,
        iterations: usize,
        assistant_messages: &mut Vec<ConversationMessage>,
    ) -> Result<(), String> {
        self.record_assistant_iteration(iterations, &message, 0);
        self.session
            .push_message(message)
            .map_err(|error| error.to_string())?;
        if let Some(msg) = self.session.messages.last().cloned() {
            assistant_messages.push(msg);
        }
        Ok(())
    }
}

#[cfg(test)]
mod spec_literal_path_tests {
    use super::spec_literal_autopatch_path_allowed;

    #[test]
    fn autopatch_excludes_test_evidence_paths() {
        for path in [
            "tests/test_checkout.py",
            "src/widget_test.rs",
            "web/cart.spec.ts",
            "fixtures/expected.py",
            "snapshots/output.snap",
        ] {
            assert!(
                !spec_literal_autopatch_path_allowed(path),
                "test evidence must stay immutable: {path}"
            );
        }
        assert!(spec_literal_autopatch_path_allowed("checkout/service.py"));
        assert!(spec_literal_autopatch_path_allowed("src/spec_parser.rs"));
    }

    /// A file is known by its volume and number, not its length and time
    /// (t-132606): two files of one length and one time are two, one file
    /// opened twice is one, and a second name counts as a link — on Windows
    /// too, where length and time were all the gate compared.
    #[cfg(any(unix, windows))]
    #[test]
    fn a_file_is_known_by_its_number_not_its_length_and_time() {
        let folder = tempfile::tempdir().expect("a folder");
        let (one, two) = (folder.path().join("one.txt"), folder.path().join("two.txt"));
        for file in [&one, &two] {
            std::fs::write(file, "same").expect("a file");
        }
        let time = std::fs::metadata(&one).expect("one").modified().expect("its time");
        std::fs::File::options()
            .write(true)
            .open(&two)
            .expect("two")
            .set_modified(time)
            .expect("the same time");
        let id = |path: &std::path::Path| {
            super::file_id(&std::fs::File::open(path).expect("open")).expect("a number")
        };
        assert_ne!(
            (id(&one).volume, id(&one).number),
            (id(&two).volume, id(&two).number),
            "two files of one length and one time"
        );
        assert_eq!(id(&one), id(&one), "one file opened twice");
        assert_eq!(id(&one).links, 1);
        std::fs::hard_link(&one, folder.path().join("again.txt")).expect("a second name");
        assert_eq!(id(&one).links, 2, "a second name");
    }
}
