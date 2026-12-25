//! `line-notify` (t-131644, F1 of the review t-131831): `zo line add` binds a
//! build line job's end to the pane that puts the job in, before the job runs.
//!
//! The line tells a job's end through `zerocode-orc send` from the job's
//! waiter, which keeps the environment of the pane that put the job in. A
//! window restart mints every pane's address anew and refuses a verb from an
//! address no pane of it holds, so an end that outlives a restart is told by
//! the ledger itself (`line_ends` in the shell). What the line's record says
//! cannot stand for who asked: any process of the person's can write a record,
//! and its folder is whatever folder `zo line add` ran in. So the pane binds
//! the end while it is still the window's own. The window holds this verb to
//! a `send`'s boundary ([`super::project_scope::reach`]); the ledger answers
//! only for a job id, an address the run reads at — a worker of the run, or
//! its chair — or the asking pane's own, and a pane and a run of one known
//! project; and the answer is filed under the job's own name
//! ([`crate::line::bound_as`]) as every named answer is. Nothing else is
//! written: no letter, no row.
//!
//! A pane names itself by an address that goes with its window, and a chair's
//! pane reads nothing there while its window stands. So the answer names where
//! that pane reads its mail ([`Ledger::seat_reader`]): the run it chairs or the
//! worker it is, which the next window still knows, else its own address, in
//! the run it stands in or its project's room once one is open — told after a
//! restart in the pane its conversation goes on in (`line_ends`). In the four
//! days to 2026-12-25 ten of 63 ends put in for a pane's own address were told
//! to nobody: seven for a restart, two because the run the pane stood in did
//! not know that address.
//!
//! The ledger tells an end only when such an answer stands for that job, at
//! the address and in the run the line's record names, in the project the run
//! is written down as then, filed no later than the job was put in
//! ([`Ledger::line_end_bound`]). That last is what binds a job to the pane
//! that put it in (review t-131848): `zo line add` binds before it puts the
//! job in and queues it from the answer, and another pane can read the job's
//! id only off the line, once the job is in it — the format of an id says
//! nothing of whose it is. A window too old to know the verb, a `zo` too old
//! to ask it, an answer the retention sweep has taken, a binding filed after
//! the job went in: the end is not told, and its record keeps that it was not.
//!
//! The end the line tells itself is the line's word and not the pane's own
//! (t-197275). The waiter signs it with the pane's seat, so a coordinator that
//! bound its end to its own run wrote, as far as `check` could tell, a letter
//! to itself — and a seat is not handed back its own words at `run:<id>`. On
//! 2026-12-19 four ends of run-193637 stood in its inbox for up to two hours,
//! never pointed at the chair's pane and never in its `check`, until a window
//! restart gave the chair another seat. A `send` that tells a bound end
//! (`tells_a_bound_end`) is therefore filed with no seat to its name
//! (`Ledger::post_for_the_line`); who it is from, and its words, are as the
//! line wrote them.

use super::{
    Draft, Launcher, Ledger, MessageKind, RETRY_REQUEST, RUN_ADDRESS_PREFIX, ServedAnswer, Team,
    WORKER_ADDRESS_PREFIX, Words, bound, pane_address, room, sender,
};

/// The verb, named once: the table, the plan, the window's boundary and `zo`.
pub const VERB: &str = "line-notify";

/// A job's end bound to the pane that put the job in: what `line-notify`
/// answers, and so what its receipt keeps.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bound {
    /// The build line job.
    pub job: String,
    /// Where its end is told: `worker:<id>`, `run:<id>`, or the `pane:` address
    /// of the pane that bound it, when no run seats that pane.
    pub to: String,
    /// The run it is told in.
    pub run: String,
    /// The project the pane worked in: the window's record of the pane's
    /// folder, read for its repository, the same as the run's when bound.
    pub project: String,
}

/// `line-notify --job <id> --to <worker:…|run:…|pane:…> [--run <id>]` from the
/// pane `team/pane`, working in `project` — the window's record of its folder:
/// `Some("")` for a pane in none it knows, `None` only for the window's own
/// verbs. Answers the binding, a pane's own address as the one it reads its
/// mail at, or why the ledger could not tell that end.
pub(super) fn bind(
    ledger: &Ledger,
    launcher: &dyn Launcher,
    team: &Team,
    pane: &str,
    words: &Words,
    (caller, seat): (&str, &str),
    project: Option<&str>,
) -> Result<serde_json::Value, String> {
    let job = words
        .value("--job")
        .ok_or("line-notify needs --job <id>: the build line job whose end is bound")?;
    if !crate::line::is_job_id(job) {
        return Err(format!("`{job}` is no build line job id"));
    }
    let name = crate::line::bound_as(job);
    if words.value(RETRY_REQUEST) != Some(name.as_str()) {
        return Err(format!(
            "line-notify binds {job} under {RETRY_REQUEST} {name} — the name the ledger \
             finds the binding by"
        ));
    }
    let asked = words
        .value("--to")
        .ok_or("line-notify needs --to <worker:…|run:…|pane:…>: where the job's end is told")?;
    let own = pane_address((&team.id, pane));
    let (run_id, to) = match ledger.seat_reader(seat).filter(|_| asked == own) {
        Some(read_at) => read_at,
        None => (bound(ledger, words, caller, seat)?, asked.to_string()),
    };
    // A room is held by the person's switch, and has no chair to tell.
    room::reply_allowed(ledger, launcher, &run_id)?;
    match to.strip_prefix(RUN_ADDRESS_PREFIX) {
        Some(there) if there != run_id => {
            return Err(format!(
                "--to {to} names another run than {run_id} — bind a run's chair in that run \
                 (--run {there})"
            ));
        }
        Some(_) if !room::signs_as_pane(ledger, &run_id) => {}
        None if to == own || to.starts_with(WORKER_ADDRESS_PREFIX) => {}
        _ => {
            return Err(format!(
                "the ledger tells a build line job's end only to a worker, a run's chair or \
                 the pane that puts the job in, not to {to}"
            ));
        }
    }
    let from = sender(ledger, &team.leader_pane, &run_id, (&team.id, pane));
    ledger.resolve_address(&run_id, &to, &from)?;
    let here = project.filter(|root| !root.is_empty()).ok_or(
        "the project this pane works in is not known, so the ledger cannot tell a build line \
         job's end it puts in",
    )?;
    let run = ledger
        .run(&run_id)
        .ok_or_else(|| super::unknown_run(&run_id))?;
    match run.project.as_ref() {
        Some(theirs) if theirs.root == here => {}
        Some(_) => {
            return Err(format!(
                "{run_id} is another project's than this pane's — the ledger tells no build \
                 line job's end across projects"
            ));
        }
        None => {
            return Err(format!(
                "{run_id}'s project is not written down, so the ledger cannot tell a build \
                 line job's end in it"
            ));
        }
    }
    serde_json::to_value(Bound {
        job: job.to_string(),
        to,
        run: run_id,
        project: here.to_string(),
    })
    .map_err(|error| error.to_string())
}

impl Ledger {
    /// Whether build line job `job`'s end, the job put in at `put_ms` as the
    /// line's record says, is bound to be told at `to` in `run`: an answer of
    /// `line-notify` stands under the job's own name for that job, that
    /// address and that run, by a pane of the project `run` is written down as
    /// now, filed no later than `put_ms` (review t-131848). The pane that put
    /// the job in bound its end before it put the job in; a pane that read the
    /// id off the line bound it after, and its answer is never told by, though
    /// it stands. An answer with no filing time cannot say which it was. The
    /// ledger's clock and the line's are the one machine's. A run this ledger
    /// does not hold, or holds with no project, has none.
    #[must_use]
    pub fn line_end_bound(&self, job: &str, to: &str, run: &str, put_ms: i64) -> bool {
        self.line_end_bindings(job, to, run)
            .any(|filed| filed.is_some_and(|filed| filed <= put_ms))
    }

    /// When each answer of `line-notify` that binds build line job `job`'s end
    /// at `to` in `run` was filed — `None` for one with no filing time: an
    /// answer under the job's own name for that job, that address and that
    /// run, by a pane of the project `run` is written down as now. A run this
    /// ledger does not hold, or holds with no project, has none.
    fn line_end_bindings<'a>(
        &'a self,
        job: &'a str,
        to: &'a str,
        run: &'a str,
    ) -> impl Iterator<Item = Option<i64>> + 'a {
        let project = self.run(run).and_then(|held| held.project.as_ref());
        let name = crate::line::bound_as(job);
        self.served
            .iter()
            .filter(move |held| {
                held.request == name && held.verb.as_deref() == Some(VERB) && !held.is_tombstone()
            })
            .filter_map(|held| match &held.answer {
                ServedAnswer::Inline(said) => serde_json::from_str::<Bound>(said)
                    .ok()
                    .map(|binding| (held.filed_ms, binding)),
                ServedAnswer::Check(_) => None,
            })
            .filter(move |(_, binding)| {
                project.is_some_and(|project| {
                    binding.job == job
                        && binding.to == to
                        && binding.run == run
                        && binding.project == project.root
                })
            })
            .map(|(filed, _)| filed)
    }

    /// File `draft`, a build line job's end the line tells for the pane that
    /// bound it, in `run_id` with no seat to its name: the line wrote it, and
    /// the pane did not, so [`Message::held_back_from`] never holds it back
    /// from the pane as that seat's own words (t-197275). Signed with the
    /// pane's seat, a coordinator's letter to `run:<its run>` is never news to
    /// it.
    pub(super) fn post_for_the_line(
        &mut self,
        run_id: &str,
        draft: Draft,
        now_ms: i64,
    ) -> Result<String, String> {
        self.post_signed(run_id, draft, None, Some(run_id), now_ms)
    }
}

/// Whether the `send` of `draft` in `run_id` tells the end of a build line job
/// its pane bound to the address `draft` goes to (t-197275): a status that
/// opens no thread, under the end's own name as its retry name and as its
/// subject — how `zo line` tells it ([`crate::line::told_as`]) — and a binding
/// that stands for that job at that address, in that run, by a pane of the
/// run's project. The name alone makes no end: a pane's own letter that wears
/// it, for a job nobody bound, is still its own.
pub(super) fn tells_a_bound_end(
    ledger: &Ledger,
    words: &Words,
    run_id: &str,
    draft: &Draft,
) -> bool {
    let Some(name) = words.value(RETRY_REQUEST) else {
        return false;
    };
    let Some(job) = crate::line::told_job(name) else {
        return false;
    };
    draft.kind == MessageKind::Status
        && draft.thread.is_none()
        && draft.subject.as_str() == name
        && ledger
            .line_end_bindings(job, &draft.to, run_id)
            .next()
            .is_some()
}
