//! Close one observed PTY incarnation and keep the process fact durable.
use zerocode_lane::PtyTransport as _;
use zerocode_orchestrator::terminal_exit::{ExitRecord, ExitState, TerminalExitJournal};

use crate::{
    agent_teams::ExitWitness,
    terminal_registry::{HeldTerminal, lock_pty},
};

pub(crate) fn prepare(
    journal: &TerminalExitJournal,
    epoch: &str,
    term: u32,
    held: &HeldTerminal,
) -> Result<ExitRecord, String> {
    let (incarnation, pid) = {
        let pty = lock_pty(held);
        (pty.incarnation(), pty.pid())
    };
    let identity = crate::durable_split::digest(
        b"zerocode.terminal-exit.v1",
        &[
            epoch.as_bytes(),
            &incarnation.to_le_bytes(),
            &term.to_le_bytes(),
        ],
    );
    // An already-requested close keeps its original process witness, even if
    // the group leader exited between calls. Re-reading its PID could record
    // a new program as the old close's target.
    let record = match journal.read(&identity).map_err(|e| e.to_string())? {
        Some(record) => record,
        None => {
            let witness = pid.map(|group| ExitWitness {
                group,
                started: crate::resource_usage::process_start_identity(group).ok(),
            });
            journal
                .begin(&identity, term, witness.as_ref(), crate::now_epoch_ms())
                .map_err(|e| e.to_string())?
        }
    };
    Ok(record)
}

pub(crate) fn close(
    journal: &TerminalExitJournal,
    epoch: &str,
    term: u32,
    held: &HeldTerminal,
) -> Result<ExitState, String> {
    let wait = crate::cmd::HAND_OVER_EXIT_WAIT;
    close_with_budget(journal, epoch, term, held, LEAVE_WAIT, wait)
}

/// How long a closed pane's program has to leave by itself before it is ended
/// by force. Claude Code takes 0.8 s, and a zo that is renewing a login writes
/// the new one first.
const LEAVE_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// How long the close alone has to end a pane's process group, and how long
/// the signals after it have: the release sweep's own clock for a tree its
/// close left standing.
const GROUP_WAIT: std::time::Duration =
    std::time::Duration::from_millis(crate::orchestration::release_reap::LINGER_MS.unsigned_abs());

/// [`close`] for a pane whose conversation goes on in the pane's next
/// program: what the close leaves standing in the pane's process group is
/// ended too, so `Gone` is reached with nothing of the old program left.
pub(crate) fn close_group(
    journal: &TerminalExitJournal,
    epoch: &str,
    term: u32,
    held: &HeldTerminal,
) -> Result<ExitState, String> {
    let at_once = std::time::Duration::ZERO;
    let state = close_with_budget(journal, epoch, term, held, at_once, GROUP_WAIT)?;
    if state != ExitState::Unconfirmed {
        return Ok(state);
    }
    if let Some(witness) = prepare(journal, epoch, term, held)?.witness {
        end_group(&witness);
    }
    close_with_budget(journal, epoch, term, held, at_once, GROUP_WAIT)
}

/// End every process standing in the group `witness` names, each by its pid
/// and start identity ([`crate::resource_usage::terminate_process`]). A helper
/// whose CLI has left is launchd's child by now and still in that group; a
/// command put in a group of its own is not in it, and is left alone. The
/// group's own pid under another start is another program's group.
fn end_group(witness: &ExitWitness) {
    let Ok(sample) = crate::resource_usage::enumerate_processes() else {
        return;
    };
    let left: Vec<_> = sample
        .identified()
        .filter(|row| row.pgid == witness.group)
        .collect();
    if left
        .iter()
        .any(|row| row.pid == witness.group && Some(row.started) != witness.started.as_deref())
    {
        return;
    }
    std::thread::scope(|all| {
        for row in &left {
            all.spawn(|| crate::resource_usage::terminate_process(row.pid, row.started));
        }
    });
}

fn end_program(
    held: &HeldTerminal,
    by_force: bool,
) -> Result<(), zerocode_lane::PtyTransportError> {
    let mut pty = lock_pty(held);
    // A refusal on a process already reaped is not a failed kill.
    match pty.try_wait() {
        Ok(Some(_)) => Ok(()),
        _ if by_force => pty.kill(),
        _ => pty.hang_up(),
    }
}

/// The program has `leave` to go by itself, and the whole close has `wait`.
fn close_with_budget(
    journal: &TerminalExitJournal,
    epoch: &str,
    term: u32,
    held: &HeldTerminal,
    leave: std::time::Duration,
    wait: std::time::Duration,
) -> Result<ExitState, String> {
    let record = prepare(journal, epoch, term, held)?;
    let identity = &record.identity;
    if record.state == ExitState::Gone {
        return Ok(ExitState::Gone);
    }
    let refused = || {
        journal
            .observe(identity, ExitState::Failed, crate::now_epoch_ms())
            .map(|_| ExitState::Failed)
            .map_err(|e| e.to_string())
    };
    // A program that outlasted an earlier close has had its time.
    let mut by_force = leave.is_zero() || record.state == ExitState::Unconfirmed;
    if end_program(held, by_force).is_err() {
        return refused();
    }
    // Record signal delivery, never an invented exit. A crash at this point
    // leaves precisely the intent and uncertainty the next window can read.
    journal
        .observe(identity, ExitState::Unconfirmed, crate::now_epoch_ms())
        .map_err(|e| e.to_string())?;
    let began = std::time::Instant::now();
    loop {
        let child_left = matches!(lock_pty(held).try_wait(), Ok(Some(_)));
        let gone = child_left && group_left(record.witness.as_ref());
        if gone || began.elapsed() >= wait {
            let state = if gone {
                ExitState::Gone
            } else {
                ExitState::Unconfirmed
            };
            journal
                .observe(identity, state, crate::now_epoch_ms())
                .map_err(|e| e.to_string())?;
            return Ok(state);
        }
        if !by_force && !child_left && began.elapsed() >= leave {
            by_force = true;
            if end_program(held, by_force).is_err() {
                return refused();
            }
        }
        std::thread::sleep(crate::cmd::HAND_OVER_EXIT_POLL);
    }
}

fn group_left(witness: Option<&ExitWitness>) -> bool {
    #[cfg(unix)]
    {
        witness.is_none_or(crate::cmd::program_left)
    }
    #[cfg(not(unix))]
    {
        // No process-group concept here. The caller still requires the
        // transport's child-exit receipt; a successful kill alone is false.
        let _ = witness;
        true
    }
}

/// One oldest local observation per beat. No signal is sent here, including
/// after a restart: a saved PID is evidence to inspect, not kill authority.
pub(crate) fn recheck(journal: &TerminalExitJournal, now_ms: i64) -> Result<(), String> {
    let rows = journal
        .pending(std::num::NonZeroU32::MIN)
        .map_err(|e| e.to_string())?;
    for row in rows {
        let gone = row.witness.as_ref().is_some_and(crate::cmd::program_left);
        journal
            .observe(
                &row.identity,
                if gone {
                    ExitState::Gone
                } else {
                    ExitState::Unconfirmed
                },
                now_ms,
            )
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use zerocode_lane::{PtyHandle, PtyTransport, PtyTransportError};
    use zerocode_orchestrator::workflow_store::WorkflowStore;
    use zerocode_pty::{Pumped, Terminal};

    #[derive(Default)]
    pub(crate) struct Control {
        identity: String,
        signals: usize,
        forced: usize,
        pub(crate) refused: bool,
        ended: bool,
        /// Leaves only by force.
        deaf: bool,
        pub(crate) stays_alive: bool,
    }
    struct Transport {
        screen: Terminal,
        control: Arc<Mutex<Control>>,
        journal: TerminalExitJournal,
    }
    impl PtyTransport for Transport {
        fn pump(&mut self) -> Pumped {
            Pumped {
                bytes: 0,
                ended: false,
                answered: false,
                unanswered_since: None,
            }
        }
        fn terminal(&self) -> &Terminal {
            &self.screen
        }
        fn terminal_mut(&mut self) -> &mut Terminal {
            &mut self.screen
        }
        fn write_input(&mut self, _: &[u8]) -> Result<(), PtyTransportError> {
            Ok(())
        }
        fn resize(&mut self, _: u16, _: u16) -> Result<(), PtyTransportError> {
            Ok(())
        }
        fn try_wait(&mut self) -> Result<Option<u32>, PtyTransportError> {
            Ok(self.control.lock().unwrap().ended.then_some(0))
        }
        fn kill(&mut self) -> Result<(), PtyTransportError> {
            self.signal(true)
        }
        fn hang_up(&mut self) -> Result<(), PtyTransportError> {
            self.signal(false)
        }
    }

    impl Transport {
        fn signal(&self, by_force: bool) -> Result<(), PtyTransportError> {
            let mut control = self.control.lock().unwrap();
            let record = self
                .journal
                .read(&control.identity)
                .unwrap()
                .expect("intent precedes signal");
            assert_ne!(
                record.state,
                ExitState::Gone,
                "never signal an observed exit"
            );
            control.signals += 1;
            control.forced += usize::from(by_force);
            if control.refused {
                return Err(zerocode_pty::PtyError::Io(std::io::Error::other(
                    "synthetic kill refusal",
                ))
                .into());
            }
            control.ended = !control.stays_alive && (by_force || !control.deaf);
            Ok(())
        }
    }

    pub(crate) fn journal(root: &std::path::Path) -> TerminalExitJournal {
        let private = root.join("private");
        std::fs::create_dir_all(&private).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        TerminalExitJournal::new(WorkflowStore::open(private.join("authority.sqlite")).unwrap())
    }

    fn terminal(journal: &TerminalExitJournal) -> (HeldTerminal, Arc<Mutex<Control>>) {
        let (pty, control) = program(journal);
        (Arc::new(Mutex::new(pty)), control)
    }

    /// A program that ends on its first signal, unless its [`Control`] says
    /// otherwise.
    pub(crate) fn program(journal: &TerminalExitJournal) -> (PtyHandle, Arc<Mutex<Control>>) {
        let control = Arc::new(Mutex::new(Control::default()));
        let pty = PtyHandle::new(Transport {
            screen: Terminal::new(4, 20),
            control: Arc::clone(&control),
            journal: journal.clone(),
        });
        control.lock().unwrap().identity = crate::durable_split::digest(
            b"zerocode.terminal-exit.v1",
            &[
                b"test-epoch",
                &pty.incarnation().to_le_bytes(),
                &7u32.to_le_bytes(),
            ],
        );
        (pty, control)
    }

    #[test]
    fn a_refused_signal_keeps_the_live_handle_and_a_durable_failure() {
        let root = tempfile::tempdir().unwrap();
        let journal = journal(root.path());
        let (held, control) = terminal(&journal);
        control.lock().unwrap().refused = true;
        assert_eq!(
            close(&journal, "test-epoch", 7, &held).unwrap(),
            ExitState::Failed
        );
        assert_eq!(lock_pty(&held).try_wait().unwrap(), None);
        let state = control.lock().unwrap();
        assert_eq!(state.signals, 1);
        assert!(
            journal
                .read(&state.identity)
                .unwrap()
                .unwrap()
                .signal_failed
        );
    }

    #[test]
    fn a_delivered_signal_is_not_an_exit_receipt() {
        let root = tempfile::tempdir().unwrap();
        let journal = journal(root.path());
        let (held, control) = terminal(&journal);
        control.lock().unwrap().stays_alive = true;
        let zero = std::time::Duration::ZERO;
        assert_eq!(
            close_with_budget(&journal, "test-epoch", 7, &held, zero, zero).unwrap(),
            ExitState::Unconfirmed
        );
        assert_eq!(lock_pty(&held).try_wait().unwrap(), None);
        let state = control.lock().unwrap();
        assert_eq!(
            journal.read(&state.identity).unwrap().unwrap().state,
            ExitState::Unconfirmed
        );
    }

    #[test]
    fn a_program_is_asked_to_leave_and_ended_by_force_only_when_it_stays() {
        let root = tempfile::tempdir().unwrap();
        let journal = journal(root.path());
        let close = |held: &HeldTerminal, leave: u64, wait: u64| {
            let [leave, wait] = [leave, wait].map(std::time::Duration::from_millis);
            close_with_budget(&journal, "test-epoch", 7, held, leave, wait).unwrap()
        };
        let counted = |control: &Arc<Mutex<Control>>| {
            let control = control.lock().unwrap();
            (control.signals, control.forced)
        };

        let (leaves, control) = terminal(&journal);
        assert_eq!(close(&leaves, 10_000, 10_000), ExitState::Gone);
        assert_eq!(
            counted(&control),
            (1, 0),
            "a program that leaves was forced"
        );

        let (stays, control) = terminal(&journal);
        control.lock().unwrap().deaf = true;
        assert_eq!(close(&stays, 1, 10_000), ExitState::Gone);
        assert_eq!(counted(&control), (2, 1));

        let (asked_again, control) = terminal(&journal);
        control.lock().unwrap().deaf = true;
        assert_eq!(close(&asked_again, 10_000, 0), ExitState::Unconfirmed);
        assert_eq!(counted(&control), (1, 0));
        assert_eq!(close(&asked_again, 10_000, 10_000), ExitState::Gone);
        assert_eq!(counted(&control), (2, 1), "it was given its time twice");
    }

    #[test]
    fn an_unwritable_intent_never_sends_a_signal() {
        let root = tempfile::tempdir().unwrap();
        let journal = journal(root.path());
        let (held, control) = terminal(&journal);
        std::fs::remove_file(root.path().join("private/authority.sqlite")).unwrap();
        assert!(close(&journal, "test-epoch", 7, &held).is_err());
        assert_eq!(control.lock().unwrap().signals, 0);
        assert_eq!(lock_pty(&held).try_wait().unwrap(), None);
    }

    #[test]
    fn an_exit_receipt_is_idempotent_and_a_reused_terminal_number_gets_another_identity() {
        let root = tempfile::tempdir().unwrap();
        let journal = journal(root.path());
        let (old, old_control) = terminal(&journal);
        assert_eq!(
            close(&journal, "test-epoch", 7, &old).unwrap(),
            ExitState::Gone
        );
        assert_eq!(
            close(&journal, "test-epoch", 7, &old).unwrap(),
            ExitState::Gone
        );
        let (_replacement, new_control) = terminal(&journal);
        assert_eq!(old_control.lock().unwrap().signals, 1);
        assert_eq!(new_control.lock().unwrap().signals, 0);
        assert_ne!(
            old_control.lock().unwrap().identity,
            new_control.lock().unwrap().identity
        );
    }

    #[test]
    fn a_recheck_never_retries_a_signal_and_preserves_an_unobservable_process() {
        let root = tempfile::tempdir().unwrap();
        let journal = journal(root.path());
        let (held, control) = terminal(&journal);
        control.lock().unwrap().refused = true;
        close(&journal, "test-epoch", 7, &held).unwrap();
        recheck(&journal, crate::now_epoch_ms()).unwrap();
        let state = control.lock().unwrap();
        assert_eq!(state.signals, 1);
        assert_eq!(
            journal.read(&state.identity).unwrap().unwrap().state,
            ExitState::Failed
        );
    }
}
