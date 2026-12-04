//! `statusLine`: the person's own first footer row.
//!
//! Claude Code's setting, read the same way: a command — the string itself,
//! or an object's `command` — run by `sh -c` (or `cmd /C` on Windows) with a
//! JSON account of the session on its stdin; the first line it prints stands
//! where the model row would, after the permission mark, which always stays.
//! A repository's own `.zo/settings.json` cannot set it without the person's
//! opt-in (`runtime::config`), so a cloned project never runs a command here.
//!
//! The command runs on a thread of its own, never on the key or frame path:
//! a frame reads the last line it printed, and a refresh asked while one is
//! still running is dropped rather than queued, so a slow script costs
//! nothing but staleness.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The setting's key, as Claude Code spells it.
pub const STATUS_LINE_KEY: &str = "statusLine";

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const WAIT_POLL: Duration = Duration::from_millis(10);

/// What the command is told about the session, as JSON on its stdin.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub session_id: String,
    pub cwd: String,
    pub model: String,
    pub effort: String,
    pub wire_model: Option<String>,
    pub version: &'static str,
    pub permission_mode: &'static str,
    pub context_left_percent: Option<u8>,
}

impl Facts {
    fn json(&self) -> String {
        serde_json::json!({
            "hook_event_name": "Status",
            "session_id": self.session_id,
            "cwd": self.cwd,
            "model": { "id": self.model, "display_name": self.model },
            "effort": self.effort,
            "wire_model": self.wire_model,
            "workspace": { "current_dir": self.cwd },
            "version": self.version,
            "permission_mode": self.permission_mode,
            "context_left_percent": self.context_left_percent,
        })
        .to_string()
    }
}

/// The configured command, and the last line it printed.
#[derive(Debug)]
pub struct StatusLine {
    command: String,
    latest: Arc<Mutex<Option<Arc<str>>>>,
    running: Arc<AtomicBool>,
    /// The first run has been asked for.
    started: AtomicBool,
}

impl StatusLine {
    /// The command `cwd`'s settings name, or `None` when they name none.
    #[must_use]
    pub fn configured(cwd: &Path) -> Option<Self> {
        let config = runtime::ConfigLoader::default_for(cwd).load().ok()?;
        let value = config.get(STATUS_LINE_KEY)?;
        let command = value
            .as_str()
            .or_else(|| {
                value
                    .as_object()
                    .and_then(|object| object.get("command"))
                    .and_then(|command| command.as_str())
            })?
            .trim()
            .to_string();
        (!command.is_empty()).then(|| Self::new(command))
    }

    fn new(command: String) -> Self {
        Self {
            command,
            latest: Arc::new(Mutex::new(None)),
            running: Arc::new(AtomicBool::new(false)),
            started: AtomicBool::new(false),
        }
    }

    /// The first run, asked by the first frame; every later frame pays one
    /// atomic load.
    pub fn start_once(&self, facts: impl FnOnce() -> Facts) {
        if self.started.load(Ordering::Acquire) {
            return;
        }
        if !self.started.swap(true, Ordering::AcqRel) {
            self.refresh(&facts());
        }
    }

    /// Run the command again with `facts`, off this thread. Dropped when the
    /// last run has not finished.
    pub fn refresh(&self, facts: &Facts) {
        if self.running.swap(true, Ordering::AcqRel) {
            return;
        }
        let command = self.command.clone();
        let input = facts.json();
        let latest = Arc::clone(&self.latest);
        let running = Arc::clone(&self.running);
        let spawned = std::thread::Builder::new()
            .name("zo-status-line".into())
            .spawn(move || {
                if let Some(line) = run_with_timeout(&command, &input, DEFAULT_TIMEOUT) {
                    *latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(line);
                }
                running.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.running.store(false, Ordering::Release);
        }
    }

    /// The last line the command printed, if it has printed one.
    #[must_use]
    pub fn text(&self) -> Option<Arc<str>> {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn shell_command(command: &str) -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;

        // `/S /C "<command>"` keeps the command's own quotes, as the hooks
        // run theirs (`runtime::hooks`): `arg` would escape them the way
        // CreateProcess does, and cmd does not read that escaping back.
        let mut cmd = std::process::Command::new("cmd");
        cmd.raw_arg("/S").raw_arg("/C").raw_arg(format!("\"{command}\""));
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", command]);
        cmd
    }
}

/// Runs `command` with `input` on stdin up to `timeout`: returns its first
/// non-empty sanitized line, killing the child on timeout so `running` never
/// stays stuck `true`.
fn run_with_timeout(command: &str, input: &str, timeout: Duration) -> Option<Arc<str>> {
    use std::io::{Read as _, Write as _};
    use std::process::Stdio;

    let mut child = shell_command(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let stdout_handle = child.stdout.take().map(|mut stdout| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        })
    });

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = stdout_handle {
                    let _ = handle.join();
                }
                return None;
            }
            Ok(None) => std::thread::sleep(WAIT_POLL),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }

    let bytes = stdout_handle.and_then(|handle| handle.join().ok())?;
    let printed = String::from_utf8_lossy(&bytes);
    let line = printed
        .lines()
        .map(crate::util::ansi::sanitize_inline)
        .find(|line| !line.trim().is_empty())?;
    Some(Arc::from(line.trim_end()))
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::run_with_timeout;
    use super::{Facts, StatusLine};
    #[cfg(unix)]
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    #[test]
    fn facts_json_includes_effort_and_wire_model() {
        let facts = Facts {
            session_id: "s-1".into(),
            cwd: "/tmp/proj".into(),
            model: "claude-opus-5".into(),
            effort: "max".into(),
            wire_model: Some("claude-sonnet-5".into()),
            version: "1.1.190",
            permission_mode: "workspace-write",
            context_left_percent: Some(82),
        };
        let parsed: serde_json::Value =
            serde_json::from_str(&facts.json()).expect("valid status JSON");
        assert_eq!(parsed["model"]["id"], "claude-opus-5");
        assert_eq!(parsed["effort"], "max");
        assert_eq!(parsed["wire_model"], "claude-sonnet-5");
    }

    #[cfg(unix)]
    #[test]
    fn the_first_printed_line_stands_and_its_escapes_do_not() {
        let line = run_with_timeout(
            "printf '\\033[1;32mmain\\033[0m · 94%%\\nsecond\\n'",
            "{}",
            Duration::from_secs(2),
        )
        .expect("a line");
        assert_eq!(&*line, "main · 94%");
    }

    #[cfg(unix)]
    #[test]
    fn the_command_reads_the_session_on_its_stdin() {
        let facts = Facts {
            model: "claude-opus-5".into(),
            effort: "high".into(),
            ..Facts::default()
        };
        let line = run_with_timeout(
            "grep -o 'claude-opus-5' | head -1",
            &facts.json(),
            Duration::from_secs(2),
        )
        .expect("a line");
        assert_eq!(&*line, "claude-opus-5");
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_command_times_out_and_does_not_wedge_refresh() {
        let started = std::time::Instant::now();
        let line = run_with_timeout("sleep 5", "{}", Duration::from_millis(60));
        assert!(line.is_none());
        assert!(started.elapsed() < Duration::from_secs(2));

        let status = StatusLine::new("echo ok".into());
        status.refresh(&Facts::default());
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while status.running.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!status.running.load(Ordering::Acquire));
        assert_eq!(status.text().as_deref(), Some("ok"));
    }

    #[test]
    fn a_refresh_lands_its_line_for_the_next_frame() {
        let status = StatusLine::new("echo ready".into());
        status.refresh(&Facts::default());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while status.text().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(status.text().as_deref(), Some("ready"));
    }
}
