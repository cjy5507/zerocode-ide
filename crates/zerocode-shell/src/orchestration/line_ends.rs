//! A build line job's end the line could not tell, told by the ledger
//! (t-131644, I-line-notify-1).
//!
//! `zo line` tells a job's end through `zerocode-orc send`, signed with the
//! seat of the pane that put the job in: the job's waiter keeps that pane's
//! environment. A window restart mints every seat anew, so the end of a job
//! put in before a restart and ending after it is told under a seat no pane of
//! the new window holds, and the window refuses it — on 2026-11-25 and 26
//! three ends were told to nobody, and the workers waiting on them waited. The
//! line writes such a failure in the job's record (`notify_failed`), with
//! whether the window the teller's seat came from had ended by then
//! (`window_gone`).
//!
//! For those ends the beat has the ledger tell, in the ledger's own voice: one
//! `status` from the ledger itself at the address the job named, the road a
//! window observation for one seat takes (`seat_observation`, t-67064) — a
//! worker of the run the job was put in from, or a run's chair. A pane's own
//! address went with its window: such an end is told where the pane its
//! conversation goes on in reads its mail (`project_scope::goes_on_at`), and
//! waits for that pane to come back.
//!
//! - **The wall.** Only an end the pane that put the job in bound while its
//!   window stood (`line-notify`, F1 of the review t-131831): the window held
//!   that verb to a `send`'s boundary, and the ledger tells the end only at the
//!   address and in the run it bound, by a pane of the project the run is
//!   written down as, with the binding filed before the job was put in
//!   ([`zerocode_core::orchestration::Ledger::line_end_bound`], review
//!   t-131848): `zo line add` binds first, and another pane reads a job's id
//!   off the line only once the job is in it. The record's own word is not
//!   enough: any process of the person's can write one, and its folder is
//!   whatever folder `zo line add` ran in. An end nobody bound in time is not
//!   told; the record keeps the failure, and the window log says why. A record
//!   that names no job, or another job than its file, is not read at all
//!   (`line::read_job`, F2).
//! - **Facts only.** The job, how and when it ended, its code and its log, as
//!   the line's record says them, and why the ledger tells it — never the
//!   words whoever put the job in wrote of it: the ledger's voice is not theirs
//!   to borrow, and the record's facts are not the ledger's to vouch for.
//! - **Once.** Under the end's name (`line::told_as`), which the line's own
//!   letter carries as its subject too: not when a letter by that name stands
//!   in a run of that project, whoever sent it, and the ledger files one of its
//!   own a name.
//!
//! A teller whose window stood when its tell failed is not the ledger's to
//! speak for — that send may still land — so its failure stays in the record
//! and the log.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use zerocode_core::line::{self, Job, Line};
use zerocode_core::orchestration::{
    PANE_ADDRESS_PREFIX, RUN_ADDRESS_PREFIX, WORKER_ADDRESS_PREFIX,
};
use zerocode_orchestrator::runtime_actor::RuntimeError;

use crate::agent_teams::Host;

use super::{LiveRuntime, note_ledger_unwritten, project_scope, rang, runtime, with_ledger_seats};

/// What the beat holds of the line it reads: its stamp when last read — the
/// records are read again only once it moves — the ends this window settled,
/// told or not the ledger's to tell, and the ends the ledger could not be
/// asked about yet or whose pane is not back, asked again each beat without
/// reading the line.
#[derive(Default)]
struct Seen {
    stamp: Option<(PathBuf, u64)>,
    settled: HashSet<String>,
    again: Vec<Job>,
}

fn memory() -> &'static Mutex<Seen> {
    static SEEN: OnceLock<Mutex<Seen>> = OnceLock::new();
    SEEN.get_or_init(|| Mutex::new(Seen::default()))
}

/// How asking about one end went.
enum Asked {
    /// Told, or not the ledger's to tell: not asked again.
    Settled,
    /// The ledger could not be read or written, or no pane goes on for the one
    /// that bound the end: asked again on a later beat.
    Again,
}

/// The beat's pass over the host's build line, when it has one.
pub(super) fn sweep(host: &dyn Host, now_ms: i64) {
    if let Some(line) = host.build_line() {
        sweep_line(&line, now_ms);
    }
}

/// One pass over `line`: each ended job whose end its line could not tell, for
/// a seat whose window was gone, is told by the ledger or settled as not its to
/// tell. The records are read only when the line moved; an end the ledger
/// could not be asked about is asked again on the next pass.
pub(super) fn sweep_line(line: &Line, now_ms: i64) {
    let Some(held) = runtime() else {
        return;
    };
    let stamp = (line.root().to_path_buf(), line.stamp());
    let mut seen = memory().lock().unwrap_or_else(|held| held.into_inner());
    if seen
        .stamp
        .as_ref()
        .is_some_and(|(root, _)| *root != stamp.0)
    {
        *seen = Seen::default();
    }
    let mut asking = std::mem::take(&mut seen.again);
    if seen.stamp.as_ref() != Some(&stamp) {
        let jobs = line.jobs();
        seen.settled
            .retain(|id| jobs.iter().any(|job| job.id == *id));
        for job in jobs {
            if untold(&job)
                && !seen.settled.contains(&job.id)
                && !asking.iter().any(|waiting| waiting.id == job.id)
            {
                asking.push(job);
            }
        }
        seen.stamp = Some(stamp);
    }
    for end in asking {
        match ask(&held, line, &end, now_ms) {
            Asked::Settled => {
                seen.settled.insert(end.id);
            }
            Asked::Again => seen.again.push(end),
        }
    }
}

/// An end its line could not tell, for a seat whose window had ended.
fn untold(job: &Job) -> bool {
    job.state.ended()
        && job
            .notify_failed
            .as_ref()
            .is_some_and(|failed| failed.window_gone)
}

/// The run a job's end is bound in, and the address bound there: a run's chair,
/// in that run, or a worker or a pane, in the run the window answered for the
/// pane that put the job in (`notify_run`).
fn addressed(job: &Job) -> Option<(String, String)> {
    let to = job.notify.as_deref()?;
    let run = match to.strip_prefix(RUN_ADDRESS_PREFIX) {
        Some(run) => run.to_string(),
        None if to.starts_with(WORKER_ADDRESS_PREFIX) || to.starts_with(PANE_ADDRESS_PREFIX) => {
            job.notify_run.clone()?
        }
        None => return None,
    };
    Some((run, to.to_string()))
}

/// Tell `end`, unless it is not the ledger's to tell.
fn ask(held: &LiveRuntime, line: &Line, end: &Job, now_ms: i64) -> Asked {
    let Some((run, to)) = addressed(end) else {
        return Asked::Settled;
    };
    let back = match to.strip_prefix(PANE_ADDRESS_PREFIX) {
        Some(gone) => match project_scope::goes_on_at(gone) {
            None => return Asked::Again,
            seat => seat,
        },
        None => None,
    };
    let name = line::told_as(&end.id);
    let Some(found) = with_ledger_seats(|ledger, _| {
        ledger.run(&run).map(|row| {
            let ours = row.project.as_ref().map(|project| project.root.clone());
            // Told where that pane read its mail then, which an earlier window may have found to be
            // another run than now.
            let stands = ledger
                .runs()
                .iter()
                .filter(|one| one.project.as_ref().map(|project| &project.root) == ours.as_ref())
                .flat_map(|one| one.messages())
                .any(|mail| mail.subject.as_str() == name);
            // Where that pane reads its mail now: a run of this project it sits in since, else the
            // run the end was bound in.
            let read_at = back.as_deref().map(|seat| {
                ledger
                    .seat_reader(seat)
                    .filter(|_| ledger.seated_root(seat) == ours)
                    .unwrap_or_else(|| (run.clone(), format!("{PANE_ADDRESS_PREFIX}{seat}")))
            });
            (
                ledger.line_end_bound(&end.id, &to, &run, end.queued_ms),
                stands,
                read_at,
            )
        })
    }) else {
        return Asked::Again;
    };
    // A run this ledger does not hold, or a letter about the end already there.
    let Some((bound, false, read_at)) = found else {
        return Asked::Settled;
    };
    if !bound {
        project_scope::note(&format!(
            "the end of build line job {} was not told to {to} in {run}: no pane of {run}'s \
             project bound it there (`line-notify`) before the job was put in — put in by a zo \
             or under a window that does not bind, bound elsewhere or only once the job was in \
             the line, or refused at the project boundary",
            end.id
        ));
        return Asked::Settled;
    }
    let (run, to) = read_at.unwrap_or((run, to));
    match held
        .actor
        .seat_observation(run, to, letter(line, end), name, now_ms)
    {
        Ok((moved, _)) => {
            rang(moved);
            Asked::Settled
        }
        Err(error) => {
            if let Some(count) = project_scope::worth_a_line(format!("line end {}", end.id)) {
                note_ledger_unwritten(&format!(
                    "the end of build line job {} ({error}; met {count} time(s))",
                    end.id
                ));
            }
            // A letter the ledger will never take is not asked for again.
            if matches!(error, RuntimeError::InvalidInput) {
                Asked::Settled
            } else {
                Asked::Again
            }
        }
    }
}

/// The letter: the facts of the end as the line's record says them — the
/// ledger did not see the job run — and why the ledger tells it.
fn letter(line: &Line, end: &Job) -> String {
    let code = end
        .rc
        .map_or_else(|| "no code".to_string(), |rc| format!("rc {rc}"));
    let at = end.ended_ms.map_or_else(
        || "a moment not written down".to_string(),
        zerocode_core::civil::iso_utc_of,
    );
    format!(
        "zo line {}: by the line's record, {} ({code}) at {at}; its log is {}. The line could \
         not tell this end: the pane that put the job in held a seat of a window that has \
         restarted since, so the ledger tells it.",
        end.id,
        end.state.word(),
        line.log_path(&end.id).display(),
    )
}
