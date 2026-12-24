//! Ownership of an already-running Bash command after its foreground wait ends.
use std::collections::HashSet;
use std::io::{self, Write as _};
use std::process::ExitStatus;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use api::sync_bridge::lock_recovered;
use tokio::process::Child;
use tokio::time::{sleep_until, timeout, Instant};

use super::{TaskReach, TaskRegistry, BACKGROUND_WATCH_SLICE};
use crate::background_log::{exit_line, Capture, BACKGROUND_BASH};
use crate::task_registry::TaskStatus;

/// Wall time from handoff of a command that passed its time limit. One the
/// person moved has none, as a command started in the background has none.
pub(super) const TIME_LIMIT: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub(crate) struct Groups {
    pids: HashSet<u32>,
    closed: bool,
}

impl Groups {
    /// Take the group in: on Unix also among those the terminal's end or a
    /// signal ends, as a command started in the background is. `false` once
    /// either has closed.
    fn add(&mut self, pid: u32) -> bool {
        if self.closed {
            return false;
        }
        #[cfg(unix)]
        if let Some(mut terminal) = super::terminal_background_groups() {
            if terminal.closing {
                return false;
            }
            terminal.pids.insert(pid);
        }
        self.pids.insert(pid);
        true
    }

    /// The session can exit without another poll of the async watcher.
    pub(crate) fn close(&mut self) {
        self.closed = true;
        for pid in self.pids.drain() {
            kill_tree(pid);
        }
    }
}

/// The terminal's list lets go of the pid here, before the leader is reaped.
fn kill_tree(pid: u32) {
    #[cfg(unix)]
    {
        if let Some(mut terminal) = super::terminal_background_groups() {
            terminal.pids.remove(&pid);
        }
        let _ = super::end_group(pid, super::Group::Kill);
    }
    #[cfg(windows)]
    let _ = super::end_process_tree_command(pid).status();
    #[cfg(not(any(unix, windows)))]
    let _ = pid;
}

struct Running {
    child: Child,
    pid: u32,
    groups: Arc<Mutex<Groups>>,
}

impl Running {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        // Session close and the terminal's end can only signal a pid until
        // the same locks reap it.
        let mut groups = lock_recovered(&self.groups);
        #[cfg(unix)]
        let mut terminal = super::terminal_background_groups();
        let status = self.child.try_wait()?;
        if status.is_some() {
            #[cfg(unix)]
            if let Some(terminal) = terminal.as_mut() {
                terminal.pids.remove(&self.pid);
            }
            groups.pids.remove(&self.pid);
        }
        Ok(status)
    }

    fn stop(&mut self) {
        let mut groups = lock_recovered(&self.groups);
        if groups.pids.remove(&self.pid) {
            kill_tree(self.pid);
        }
        let _ = self.child.start_kill();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.child.id().is_some() {
            self.stop();
        }
    }
}

pub(super) fn start(
    registry: TaskRegistry,
    session: Option<&str>,
    command: &str,
    child: Child,
    pid: u32,
    prefixes: [&[u8]; 2],
    limit: Option<Duration>,
) -> io::Result<(String, TaskReach)> {
    let limit_or_zero = limit.unwrap_or_default();
    let deadline = Instant::now() + limit_or_zero;
    let mut running = Running { child, pid, groups: Arc::clone(&registry.promoted_groups) };
    if !lock_recovered(&running.groups).add(pid) {
        kill_tree(pid);
        return Err(io::ErrorKind::Interrupted.into());
    }
    let (capture, mut stdout_file, mut stderr_file) = Capture::open()?;
    stdout_file.write_all(prefixes[0])?;
    stderr_file.write_all(prefixes[1])?;
    let mut stdout = running.child.stdout.take().ok_or_else(|| io::Error::other("missing stdout"))?;
    let mut stderr = running.child.stderr.take().ok_or_else(|| io::Error::other("missing stderr"))?;
    let id = registry.register_bash_process(command, BACKGROUND_BASH, session, pid, capture);
    let task_id = id.clone();
    let reach = registry.reach();
    tokio::spawn(async move {
        let drain = async {
            let mut out = tokio::fs::File::from_std(stdout_file);
            let mut err = tokio::fs::File::from_std(stderr_file);
            tokio::try_join!(tokio::io::copy(&mut stdout, &mut out), tokio::io::copy(&mut stderr, &mut err))
        };
        tokio::pin!(drain);
        let mut drained = false;
        let mut tick = tokio::time::interval(BACKGROUND_WATCH_SLICE);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut scope = registry.held_output_scope();
        let ending = loop {
            tokio::select! {
                biased;
                () = sleep_until(deadline), if limit.is_some() => break Err(format!("[background time limit reached: {} ms]", limit_or_zero.as_millis())),
                _ = scope.wait_for(|closed| *closed) => break Err("[session ended]".to_owned()),
                result = &mut drain, if !drained => {
                    drained = true;
                    if let Err(error) = result { break Err(format!("[output error: {error}]")); }
                }
                _ = tick.tick() => {
                    if registry.get(&task_id).is_none_or(|t| t.status == TaskStatus::Stopped) {
                        break Err("[killed by TaskStop]".to_owned());
                    }
                    registry.refresh_background_output(&task_id, false);
                    // Keep the leader unreaped while an inherited writer is live.
                    if drained {
                        match running.try_wait() {
                            Ok(Some(status)) => break Ok(status),
                            Ok(None) => {}
                            Err(error) => break Err(format!("[watch error: {error}]")),
                        }
                    }
                }
            }
        };
        let (status, note) = match ending {
            Ok(status) => (Some(status), None),
            Err(note) => {
                running.stop();
                let status = running.child.wait().await.ok();
                if !drained {
                    let _ = timeout(Duration::from_secs(2), drain).await;
                }
                (status, Some(note))
            }
        };
        registry.refresh_background_output(&task_id, true);
        let finished = if note.is_none() && status.is_some_and(|s| s.success()) {
            TaskStatus::Completed
        } else {
            TaskStatus::Failed
        };
        if let Some(note) = note {
            let _ = registry.append_output(&task_id, &format!("{note}\n"));
        }
        let _ = registry.append_output(&task_id, &exit_line(status.and_then(|s| s.code())));
        let _ = registry.set_status(&task_id, finished);
        registry.confirm_background_exit(&task_id);
    });
    Ok((id, reach))
}
