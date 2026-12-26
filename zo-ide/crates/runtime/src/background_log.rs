//! The output log of a background shell task. Both shell tools capture their
//! streams here, and the task registry retains the formatted log.
//!
//! The log is what the model reads back through `TaskOutput` and what the
//! task's completion re-injects, so the grammar is a wire contract and stays
//! as it is:
//!
//! ```text
//! $ <command, possibly several lines>
//! [pid 4242]
//! <a stdout line, untagged>
//! [stderr] <a stderr line>
//! [output truncated: stream still open 2s after exit]   (older pipe-backed tasks)
//! [exit 1]                                              (or `[exit signal]`)
//! ```
//!
//! A log over the registry's cap keeps only its tail behind
//! [`OLDER_OUTPUT_TRUNCATED`]; the `$ command` head is then gone, and
//! [`parse`] says so by answering `None`.
//!
//! The TUI draws a finished task as the cell the same command would have had
//! in the foreground (t-3177): [`parse`] takes the log apart into the command,
//! the untagged output in the order the streams arrived, the exit code, and
//! whether anything was cut, so the foreground formatter can be handed the
//! same shape it gets from a foreground `bash` result.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bash::{prepare_raw_spill_dir, RAW_SPILL_LIMIT_BYTES};
use crate::task_registry::{TaskReach, BACKGROUND_TASK_LIMITS};

/// The name a background bash task carries — its registry description and
/// the `name` of the completion it publishes. The reader that turns that
/// completion back into a command cell keys on it.
pub const BACKGROUND_BASH: &str = "background bash";

/// The tag a stderr line wears in the log, without its brackets.
pub const STDERR_TAG: &str = "stderr";

/// The line the registry leaves at the head of a log it had to cap.
pub const OLDER_OUTPUT_TRUNCATED: &str = "[older task output truncated]\n";

pub const COMPLETION_PREFIX: &str = "background task ";
const NOTIFICATION_PREFIX: &str = "[task notification — background process ";
const COMMAND_PREFIX: &str = "$ ";
const PID_OPEN: &str = "[pid ";
const EXIT_OPEN: &str = "[exit ";
const EXIT_SIGNAL: &str = "signal";
const DRAIN_TRUNCATED_OPEN: &str = "[output truncated: stream still open ";

/// Holds the read handles for a task's two output files. Each writer has
/// its own cursor and remains usable for as long as the child keeps it open.
#[derive(Debug)]
pub(crate) struct Capture {
    stdout: Stream,
    stderr: Stream,
}

impl Capture {
    pub(crate) fn redirect(command: &mut Command) -> io::Result<Self> {
        let (capture, stdout, stderr) = Self::open()?;
        command.stdout(stdout).stderr(stderr);
        Ok(capture)
    }

    pub(crate) fn open() -> io::Result<(Self, File, File)> {
        let dir = prepare_raw_spill_dir()?;
        let (stdout, stdout_writer) = Stream::open(&dir)?;
        let (stderr, stderr_writer) = Stream::open(&dir)?;
        Ok((Self { stdout, stderr }, stdout_writer, stderr_writer))
    }

    /// Where a helper inside zo follows the task ([`TaskReach::Files`]).
    pub(crate) fn pointer(&self) -> String {
        format!(
            "Nothing tells you when it exits: its output is in `{}` and its stderr in `{}`.",
            self.stdout.path.display(),
            self.stderr.path.display(),
        )
    }

    pub(crate) fn read(&mut self, finished: bool) -> (String, bool) {
        let mut text = String::new();
        let mut truncated = false;
        for (stream, label) in [
            (&mut self.stdout, None),
            (&mut self.stderr, Some(STDERR_TAG)),
        ] {
            if let Ok(skipped) = stream.read(&mut text, label, finished) {
                truncated |= skipped;
            }
        }
        (text, truncated)
    }
}

#[derive(Debug)]
struct Stream {
    file: File,
    path: PathBuf,
    offset: u64,
    /// The child's own file position, shared through this handle: [`Self::cut`]
    /// moves it back to the head of the file.
    #[cfg(windows)]
    writer: File,
}

impl Stream {
    fn open(dir: &Path) -> io::Result<(Self, File)> {
        // Unix appends, so a cut file is written again from its head. Windows
        // cannot: a handle opened to append lacks FILE_WRITE_DATA, and Git
        // Bash's runtime (MSYS2 `dtable.cc`) takes such an inherited stdout or
        // stderr for read-only, so every write of the shell failed (t-133401).
        let spool = tempfile::Builder::new()
            .prefix("background-")
            .suffix(".log")
            .append(cfg!(not(windows)))
            .tempfile_in(dir)?;
        // Reopen for an independent cursor and keep the path for spill cleanup
        // and for the person managing the server after zo exits.
        let file = spool.reopen()?;
        let (writer, path) = spool.keep().map_err(|error| error.error)?;
        let stream = Self {
            file,
            path,
            offset: 0,
            #[cfg(windows)]
            writer: writer.try_clone()?,
        };
        Ok((stream, writer))
    }

    /// Empty the file so the writer starts again at its head.
    #[cfg(not(windows))]
    fn cut(&mut self) -> io::Result<()> {
        self.file.set_len(0)
    }

    /// Windows has no append for the child, so its position is moved back to
    /// the head, and the file is cut where that position then stands: a write
    /// that finished in between stays. This is what `SetEndOfFile` does on
    /// the writer (read the position, set the end there), in the safe calls
    /// the workspace allows. The steps are not one atomic call: a write
    /// between reading the position and cutting is lost, and the next one
    /// then follows as many NUL bytes.
    #[cfg(windows)]
    fn cut(&mut self) -> io::Result<()> {
        self.writer.seek(SeekFrom::Start(0))?;
        let kept = self.writer.stream_position()?;
        self.writer.set_len(kept)
    }

    fn read(&mut self, text: &mut String, label: Option<&str>, finished: bool) -> io::Result<bool> {
        let end = self.file.metadata()?.len();
        let start = self.offset.max(end.saturating_sub(BACKGROUND_TASK_LIMITS.tail_bytes as u64));
        let mut skipped = false;
        let size = if start < end {
            // A busy child can keep appending while we read this snapshot.
            self.file.seek(SeekFrom::Start(start))?;
            let mut bytes = Vec::new();
            self.file.by_ref().take(end - start).read_to_end(&mut bytes)?;
            if !finished {
                let last_line_end = bytes.iter().rposition(|&byte| byte == b'\n');
                bytes.truncate(last_line_end.map_or(0, |end| end + 1));
            }
            for line in String::from_utf8_lossy(&bytes).lines() {
                if let Some(label) = label {
                    text.push_str(&tagged_line(label, line));
                } else {
                    let _ = writeln!(text, "{line}");
                }
            }
            if !bytes.is_empty() {
                skipped = start > self.offset;
                self.offset = start + bytes.len() as u64;
            }
            self.file.metadata().map_or(end, |metadata| metadata.len())
        } else {
            end
        };

        // Reclaim space after reading the available tail. An unfinished
        // line may be discarded, and the writer starts again at the head.
        if size > RAW_SPILL_LIMIT_BYTES as u64 && self.cut().is_ok() {
            skipped |= self.offset < size;
            self.offset = 0;
        }
        Ok(skipped)
    }
}

/// The head of a fresh log: the command, then the child's pid.
#[must_use]
pub fn head(command: &str, pid: u32) -> String {
    format!("{COMMAND_PREFIX}{command}\n{PID_OPEN}{pid}]\n")
}

/// One streamed line under a tag: `[stderr] line`.
#[must_use]
pub fn tagged_line(tag: &str, line: &str) -> String {
    format!("[{tag}] {line}\n")
}

/// The closing line of an exited process: `[exit N]`, or `[exit signal]`
/// when the shell died to a signal and has no code.
#[must_use]
pub fn exit_line(code: Option<i32>) -> String {
    let code = code.map_or_else(|| EXIT_SIGNAL.to_string(), |code| code.to_string());
    format!("{EXIT_OPEN}{code}]\n")
}

enum ExitLine { Code(i32), Signal }

impl ExitLine {
    fn code(self) -> Option<i32> {
        match self { Self::Code(code) => Some(code), Self::Signal => None }
    }
}

fn parse_exit_line(line: &str) -> Option<ExitLine> {
    let word = line.strip_prefix(EXIT_OPEN)?.strip_suffix(']')?;
    if word == EXIT_SIGNAL { Some(ExitLine::Signal) } else { word.parse().ok().map(ExitLine::Code) }
}

/// The watcher's closing exit code, even when the bounded log lost its head.
#[must_use]
pub fn exit_code(log: &str) -> Option<i32> {
    log.lines().rev().find_map(parse_exit_line).and_then(ExitLine::code)
}

/// One compact lifecycle fact for the parent transcript and model notification.
#[must_use]
pub fn completion_summary(task_id: &str, log: &str) -> String {
    let code = match log.lines().rev().find_map(parse_exit_line) {
        Some(ExitLine::Code(code)) => format!("code {code}"),
        Some(ExitLine::Signal) => EXIT_SIGNAL.to_string(),
        None => "status unknown".to_string(),
    };
    let parsed = parse(log);
    let output = parsed.as_ref().map_or(log, |entry| entry.output.as_str());
    let last = output.lines().rev().find(|line| !line.trim().is_empty()
        && parse_exit_line(line).is_none() && !line.starts_with(COMMAND_PREFIX)
        && !line.starts_with(PID_OPEN) && !line.starts_with(DRAIN_TRUNCATED_OPEN)
        && *line != OLDER_OUTPUT_TRUNCATED.trim_end()).unwrap_or("(no output)");
    let last = last.strip_prefix(&format!("[{STDERR_TAG}] ")).unwrap_or(last);
    let last = core_types::text::elide_middle(last, crate::task_registry::BACKGROUND_TASK_LIMITS.notice_tail_chars);
    format!("{COMPLETION_PREFIX}{task_id} exited ({code}) — last: {last}")
}

/// Process completions point at retained output, not agent continuation tools:
/// `TaskOutput` where the session reaches it, else the output the notice
/// carries below this line.
#[must_use]
pub fn notification_header(task_id: &str, reach: TaskReach) -> String {
    match reach {
        TaskReach::TaskTools => format!("{NOTIFICATION_PREFIX}{task_id}; use TaskOutput to read its retained output]"),
        TaskReach::Completion | TaskReach::Files => {
            format!("{NOTIFICATION_PREFIX}{task_id}; its retained output follows]")
        }
    }
}

/// What a command started in the background answers: its task and pid, and
/// how the session's model reaches it — the task tools, or, in a session
/// given neither, the completion that brings its output back, or `files`, the
/// [`Capture::pointer`] of the task. Nothing else is promised there: a `kill`
/// of the pid can meet the shell's kill guard.
pub(crate) fn started_line(task_id: &str, pid: u32, reach: TaskReach, files: &str) -> String {
    match reach {
        TaskReach::TaskTools => format!(
            "Started background task {task_id} (pid {pid}). Poll output with TaskOutput(task_id), stop with TaskStop."
        ),
        TaskReach::Completion => format!(
            "Started background task {task_id} (pid {pid}). Its output comes back to you when it exits."
        ),
        TaskReach::Files => format!("Started background task {task_id} (pid {pid}). {files}"),
    }
}

/// What a command that moved to the background answers after its task id, by
/// the same roads as [`started_line`].
pub(crate) fn moved_advice(pid: u32, reach: TaskReach, files: &str) -> String {
    match reach {
        TaskReach::TaskTools => "Read with TaskOutput(task_id), wait for completion, or stop with TaskStop.".to_string(),
        TaskReach::Completion => "Its output comes back to you when it exits.".to_string(),
        TaskReach::Files => format!("It is pid {pid} and ends when you do. {files}"),
    }
}

/// What opens the notice [`still_running`] writes.
pub(crate) const STILL_RUNNING_PREFIX: &str = "[system: Still running in the background";

/// What a fold tells the model again: the `commands` it started in the
/// background that run on, by task id and by what was typed. The line that
/// started each may be gone with the summary, and a server nobody remembers is
/// started twice. They are named as of the fold, so the notice stays true
/// beside the word of a later end. A helper reads the files `output` names.
/// `None` where none runs.
pub(crate) fn still_running<'a>(
    commands: impl Iterator<Item = (&'a str, &'a str, Option<&'a Capture>)>,
    reach: TaskReach,
) -> Option<String> {
    let mut list = String::new();
    for (task_id, command, output) in commands {
        let command = core_types::text::elide_middle(command, BACKGROUND_TASK_LIMITS.notice_tail_chars);
        let command = command.split_whitespace().collect::<Vec<_>>().join(" ");
        let _ = write!(list, "\n- {task_id}: {command}");
        if let (TaskReach::Files, Some(output)) = (reach, output) {
            let _ = write!(list, " — {}", output.pointer());
        }
    }
    let road = match reach {
        TaskReach::TaskTools => " TaskOutput(task_id) reads one, TaskStop ends one.",
        TaskReach::Completion => " The output of each comes back to you when it exits.",
        TaskReach::Files => "",
    };
    (!list.is_empty())
        .then(|| format!("{STILL_RUNNING_PREFIX} when this conversation was compacted.{road}]{list}"))
}

#[must_use]
pub fn is_notification_header(line: &str) -> bool {
    line.starts_with(NOTIFICATION_PREFIX) && line.ends_with(']')
}

/// Separate the host-appended lifecycle line from the original process log.
/// Older completions without the line keep their original representation.
#[must_use]
pub fn split_completion_notice(body: &str) -> (&str, Option<&str>) {
    let trimmed = body.trim_end();
    if let Some((log, notice)) = trimmed.rsplit_once('\n') {
        if notice.starts_with(COMPLETION_PREFIX) { return (log, Some(notice)); }
    }
    (body, None)
}

/// The truncation notice used by older pipe-backed logs.
#[must_use]
pub fn drain_truncation_notice(grace_secs: u64) -> String {
    format!("{DRAIN_TRUNCATED_OPEN}{grace_secs}s after exit]\n")
}

/// A log taken apart for the reader that draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundLog {
    /// The command the task ran, as the model wrote it.
    pub command: String,
    /// The `[exit N]` line's code. `None` when the process died to a signal
    /// or the log has no closing line (a watch error, a log cut before it).
    pub exit_code: Option<i32>,
    /// Every captured line in log order with its stream tag taken off.
    pub output: String,
    /// Whether any notice in the log says output was cut.
    pub truncated: bool,
}

/// Take a log apart. `None` when it does not open with the `$ command` /
/// `[pid N]` head — a capped log, or something that is not a task log.
#[must_use]
pub fn parse(log: &str) -> Option<BackgroundLog> {
    let mut lines = log.trim_start_matches(['\r', '\n']).lines();
    let first = lines.next()?.strip_prefix(COMMAND_PREFIX)?;
    let mut command = vec![first];
    loop {
        let line = lines.next()?;
        if line.starts_with(PID_OPEN) && line.ends_with(']') {
            break;
        }
        command.push(line);
    }
    let stderr_tag = format!("[{STDERR_TAG}] ");
    let mut exit_code = None;
    let mut truncated = false;
    let mut output = Vec::new();
    for line in lines {
        if let Some(code) = parse_exit_line(line) {
            exit_code = code.code();
            continue;
        }
        if line.starts_with(DRAIN_TRUNCATED_OPEN)
            || line == OLDER_OUTPUT_TRUNCATED.trim_end_matches('\n')
        {
            truncated = true;
            continue;
        }
        output.push(line.strip_prefix(&stderr_tag).unwrap_or(line));
    }
    Some(BackgroundLog {
        command: command.join("\n"),
        exit_code,
        output: output.join("\n"),
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_task_output_keeps_each_line_and_finalization_closes_the_log() {
        use crate::task_registry::{TaskRegistry, TaskStatus};
        use std::io::Write as _;

        let registry = TaskRegistry::new_in_memory();
        let task_id = registry.create_background_process("command", None, None).task_id;
        let directory = tempfile::tempdir().unwrap();
        let (stdout, mut stdout_writer) = Stream::open(directory.path()).unwrap();
        let (stderr, mut stderr_writer) = Stream::open(directory.path()).unwrap();
        registry.capture_background_output(&task_id, Capture { stdout, stderr });

        stdout_writer.write_all(b"first\npart").unwrap();
        stderr_writer.write_all(b"warning\r\n").unwrap();
        assert_eq!(registry.output(&task_id).unwrap(), "first\n[stderr] warning\n");

        // Reading has its own cursor. The writer can finish its partial line.
        stdout_writer.write_all(b"ial").unwrap();
        assert_eq!(registry.output(&task_id).unwrap(), "first\n[stderr] warning\n");
        registry.refresh_background_output(&task_id, true);
        registry.append_output(&task_id, &exit_line(Some(0))).unwrap();
        registry.set_status(&task_id, TaskStatus::Completed).unwrap();

        // A descendant may still have the write handle when its leader exits.
        stdout_writer.write_all(b"late\n").unwrap();
        assert_eq!(
            registry.output(&task_id).unwrap(),
            "first\n[stderr] warning\npartial\n[exit 0]\n",
        );
    }

    #[test]
    fn background_output_resumes_after_truncating_an_oversized_file() {
        use crate::task_registry::TaskRegistry;
        use std::io::{Seek as _, Write as _};

        let registry = TaskRegistry::new_in_memory();
        let task_id = registry.create_background_process("command", None, None).task_id;
        let directory = tempfile::tempdir().unwrap();
        let (stdout, mut writer) = Stream::open(directory.path()).unwrap();
        let (stderr, _) = Stream::open(directory.path()).unwrap();
        let output_file = stdout.file.try_clone().unwrap();
        registry.capture_background_output(&task_id, Capture { stdout, stderr });

        writer.write_all(b"before\n").unwrap();
        assert_eq!(registry.output(&task_id).unwrap(), "before\n");
        output_file.set_len(RAW_SPILL_LIMIT_BYTES as u64).unwrap();
        // A Windows writer does not append: it would overwrite at its own
        // position and leave the file at the limit, never over it.
        writer.seek(SeekFrom::End(0)).unwrap();
        writer.write_all(b"partial").unwrap();

        let log = registry.output(&task_id).unwrap();
        assert_eq!(
            output_file.metadata().unwrap().len(),
            0,
            "the oversized file is still on disk"
        );
        assert_eq!(log, OLDER_OUTPUT_TRUNCATED);

        let next_line = b"after\n";
        writer.write_all(next_line).unwrap();
        assert_eq!(output_file.metadata().unwrap().len(), next_line.len() as u64);
        assert_eq!(
            registry.output(&task_id).unwrap(),
            format!("{OLDER_OUTPUT_TRUNCATED}after\n")
        );
    }

    fn log(command: &str, body: &[String], closer: &str) -> String {
        let mut log = head(command, 4242);
        for line in body {
            log.push_str(line);
        }
        log.push_str(closer);
        log
    }

    /// The start line and the completion notice name the task tools only to a
    /// session that reaches them; one that does not is told what it does
    /// reach — the output that comes back when the command exits — and the
    /// notice keeps the shape the screen finds it by.
    #[test]
    fn the_start_and_the_notice_name_only_the_road_the_session_reaches() {
        assert_eq!(
            started_line("task-1", 4242, TaskReach::TaskTools, "FILES"),
            "Started background task task-1 (pid 4242). Poll output with TaskOutput(task_id), stop with TaskStop."
        );
        let started = started_line("task-1", 4242, TaskReach::Completion, "FILES");
        assert!(started.starts_with("Started background task task-1 (pid 4242). "), "{started}");
        assert_eq!(started, "Started background task task-1 (pid 4242). Its output comes back to you when it exits.");
        let notice = notification_header("task-1", TaskReach::Completion);
        assert!(is_notification_header(&notice), "{notice}");
        assert!(is_notification_header(&notification_header("task-1", TaskReach::TaskTools)));
        let to_files = started_line("task-1", 4242, TaskReach::Files, "FILES");
        assert_eq!(to_files, "Started background task task-1 (pid 4242). FILES");
        let moved = moved_advice(4242, TaskReach::Files, "FILES");
        assert_eq!(moved, "It is pid 4242 and ends when you do. FILES");
        for text in [started, notice, to_files, moved] {
            assert!(!text.contains("TaskOutput") && !text.contains("TaskStop"), "{text}");
        }
    }

    /// After a fold every command that runs on stands in one line. The task
    /// tools are named only to a session that has them, the files of a
    /// command's output only to a helper. Where none runs nothing is said.
    #[test]
    fn a_command_that_runs_on_is_told_in_one_line() {
        let long = format!("python3 <<'PY'\n{}PY", "print(1)\n".repeat(100));
        let told = |reach| {
            still_running([("task-1", "npm run dev", None), ("task-2", long.as_str(), None)].into_iter(), reach)
                .expect("two run")
        };
        let to_tools = told(TaskReach::TaskTools);
        let lines: Vec<&str> = to_tools.lines().collect();
        assert_eq!(
            lines[..2],
            [
                "[system: Still running in the background when this conversation was compacted. \
                 TaskOutput(task_id) reads one, TaskStop ends one.]",
                "- task-1: npm run dev",
            ]
        );
        assert_eq!(lines.len(), 3, "{to_tools}");
        assert!(lines[2].starts_with("- task-2: python3 <<'PY' print(1) "), "{to_tools}");
        assert!(lines[2].ends_with(" PY") && lines[2].len() < long.len(), "{to_tools}");
        for reach in [TaskReach::Completion, TaskReach::Files] {
            let told = told(reach);
            assert!(told.starts_with(STILL_RUNNING_PREFIX) && told.ends_with(lines[2]), "{told}");
            assert!(!told.contains("TaskOutput") && !told.contains("TaskStop"), "{told}");
        }
        let (output, ..) = Capture::open().expect("the files of its output");
        for (reach, end) in [(TaskReach::TaskTools, "npm run dev".to_string()), (TaskReach::Files, output.pointer())] {
            let told = still_running([("task-1", "npm run dev", Some(&output))].into_iter(), reach).expect("one runs");
            assert!(told.ends_with(&end), "{told}");
        }
        assert_eq!(still_running(std::iter::empty(), TaskReach::TaskTools), None);
    }

    #[test]
    fn completion_does_not_report_a_multiline_command_as_process_output() {
        let source = log("python3 <<'PY'\npass\nPY", &[], &exit_line(Some(0)));
        let summary = completion_summary("task-empty", &source);
        assert!(summary.ends_with("last: (no output)"), "{summary}");
    }

    #[test]
    fn a_log_comes_apart_into_command_untagged_output_and_exit_code() {
        let body = [
            "building\n".to_string(),
            tagged_line(STDERR_TAG, "warning: unused"),
            "done\n".to_string(),
        ];
        let parsed = parse(&log("cargo build", &body, &exit_line(Some(1)))).expect("a task log");
        assert_eq!(
            parsed,
            BackgroundLog {
                command: "cargo build".to_string(),
                exit_code: Some(1),
                output: "building\nwarning: unused\ndone".to_string(),
                truncated: false,
            }
        );
    }

    #[test]
    fn a_command_of_several_lines_ends_where_the_pid_line_begins() {
        let parsed = parse(&log("python3 <<'PY'\nprint(1)\nPY", &[], &exit_line(Some(0))))
            .expect("a task log");
        assert_eq!(parsed.command, "python3 <<'PY'\nprint(1)\nPY");
        assert_eq!(parsed.exit_code, Some(0));
        assert_eq!(parsed.output, "");
    }

    #[test]
    fn a_signal_has_no_code_and_a_stop_stays_in_the_body() {
        let parsed = parse(&log("sleep 9", &[], &exit_line(None))).expect("a task log");
        assert_eq!(parsed.exit_code, None);

        let stopped = parse(&log("sleep 9", &[], "[killed by TaskStop]\n")).expect("a task log");
        assert_eq!(stopped.exit_code, None);
        assert_eq!(stopped.output, "[killed by TaskStop]");
    }

    #[test]
    fn truncation_notices_are_a_flag_not_a_line() {
        let body = ["x\n".to_string(), drain_truncation_notice(2)];
        let parsed = parse(&log("sh -c x", &body, &exit_line(Some(0)))).expect("a task log");
        assert!(parsed.truncated);
        assert_eq!(parsed.output, "x");

        let capped = format!("{OLDER_OUTPUT_TRUNCATED}tail\n{}", exit_line(Some(0)));
        assert_eq!(parse(&capped), None, "a capped log lost its command head");
    }

    #[test]
    fn something_that_is_not_a_task_log_is_none() {
        assert_eq!(parse("The reviewer found nothing.\n"), None);
        assert_eq!(parse("$ ls\nno pid line ever\n"), None);
        assert_eq!(parse(""), None);
    }
}
