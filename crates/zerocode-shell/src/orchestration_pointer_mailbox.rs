//! Fixed ledger pointers left where a provider's own hook will collect them.
//!
//! # Why this exists beside the notification hub
//!
//! [`crate::orchestration_notify`] is for a provider the window can TELL
//! something: Codex has `codex queue`, so the window speaks and the provider
//! listens. The installed Claude CLI (2.1.261, measured) has no such surface —
//! every commander subcommand it registers was read, and none of them delivers
//! a message into a running interactive session. What it does have is a hook
//! road that this window already installs, and a documented reply to it: a
//! `Stop` hook may answer `{"decision":"block","reason":…}` and the model
//! continues with that reason instead of stopping.
//!
//! So the direction is inverted. The window cannot call the agent; the agent
//! calls the window, on every turn boundary, and this is the shelf the pointer
//! waits on until it does. No keystroke, no composer draft, and nobody
//! pressing Enter.
//!
//! # What this can and cannot carry
//!
//! A [`PointerNotice`] and nothing else, exactly like the notifier contract:
//! the fixed advice to run `zerocode-orc check`, never a message body, never a
//! receipt, never a `worker_done`. Collecting a pointer is not an
//! acknowledgement of anything; the ledger's own `check`/`--ack` remains the
//! only authority on delivery.
//!
//! # Why an uncollected pointer is safe
//!
//! A parked pointer is a HINT, and the pass that parks it writes no delivery
//! mark. If the turn is interrupted, if the pane exits, if the hook never
//! knocks — nothing was promised, the mail is still `pending` in the ledger,
//! and the ordinary pointer road speaks about it on a later beat exactly as it
//! did before this module existed. The one thing that must never happen is the
//! same pointer being handed over twice, because a continuation that keeps
//! continuing is a loop; so the shelf is a TAKE.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use zerocode_hookd::pointer_mailbox::{PointerMailbox, PointerMoment};
use zerocode_hookd::session_notify::PointerNotice;

/// One pane's waiting pointer.
///
/// Keyed by the window's own term, and looked up from the envelope's
/// `pane_key`, which this window spells `term-<n>` and nothing else
/// ([`crate::hooks::pane_key_of`]).
/// One pointer on a shelf, with the plain ledger identity beside it.
///
/// The notice itself is opaque on purpose — it cannot be taken apart into a
/// message id. The window put it here, so the window may keep its own note of
/// WHICH mail it is about, which is what lets a collected pointer be written
/// down as delivered.
struct Standing {
    notice: PointerNotice,
    run: String,
    address: String,
    newest: String,
    /// Which launch this pointer was parked for.
    ///
    /// A pane id is reused: a worker exits, another opens in the same seat,
    /// and an agent from the earlier launch can still be finishing a turn.
    /// Every other hook road forwards the payload and lets the window check
    /// this afterwards, but a mailbox CONSUMES — so the stale knock would
    /// swallow the live pane's pointer and nothing downstream would ever see
    /// it. Checked here, before anything is taken.
    ///
    /// `None` when the window had no token for the pane, which is the same
    /// posture `report_of` keeps: an identity nobody recorded refuses nobody.
    launch: Option<String>,
    since: Instant,
}

type OfferedKey = (u32, String, String);
type OfferedMap = HashMap<OfferedKey, (Standing, Instant)>;

#[derive(Default)]
struct Shelf {
    // A hook moves a pointer to offered before a poll can see it leave waiting.
    state: Mutex<MailboxState>,
}

#[derive(Default)]
struct MailboxState {
    waiting: HashMap<u32, VecDeque<Standing>>,
    /// Pointers handed out but not yet PROVEN to have arrived, keyed by
    /// `(term, run, address)` so one run's offer cannot overwrite another's.
    offered: OfferedMap,
    /// The `(run, address)` last taken for each terminal, so `restore` returns
    /// that exact offer to the waiting queue without disturbing other runs.
    last_taken: HashMap<u32, (String, String)>,
}

/// How long a parked pointer is given to be collected once the turn it was
/// parked for has ENDED.
///
/// The knock is already on its way: the generated hook script dials the bridge
/// with `--connect-timeout 0.5 --max-time 1.5`. Three seconds covers that and
/// a beat, and is short enough that a hook which never came costs one pause
/// before the composer road speaks instead.
pub(crate) const HOOK_COLLECTION_GRACE: Duration = Duration::from_secs(3);

/// What the pass should do about a pane that still has something on its shelf.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Parked {
    /// Nothing is waiting here.
    Empty,
    /// A pointer is waiting and its hook may still be on the way.
    Fresh,
    /// A pointer has been waiting on the shelf longer than any knock should
    /// take: no hook ever COLLECTED it. It is gone now, and the ordinary road
    /// owns this mail again.
    Uncollected,
    /// A hook collected the pointer — the agent was shown it — and the mail
    /// it names is still unread a whole [`RENOTIFY_AFTER`] later. A different
    /// fact from [`Parked::Uncollected`] (t-14585): the hook road worked, the
    /// agent did not run `check`. Either way the offer is gone now and the
    /// ordinary road owns this mail again; only the words about it differ.
    CollectedUnread,
}

impl std::fmt::Debug for Shelf {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let held: usize = self.lock().waiting.values().map(VecDeque::len).sum();
        formatter
            .debug_struct("Shelf")
            .field("waiting", &held)
            .finish()
    }
}

impl PointerMailbox for Shelf {
    fn take(
        &self,
        pane_key: &str,
        launch_token: &str,
        _moment: PointerMoment,
    ) -> Option<PointerNotice> {
        // A window waiting to leave opens no turn: the pointer stays shelved.
        if crate::exit_runtime::watching() {
            return None;
        }
        let term = crate::hooks::term_of_pane_key(pane_key)?;
        let mut state = self.lock();
        let queue = state.waiting.get_mut(&term)?;
        let pos = queue
            .iter()
            .position(|entry| launch_matches(entry.launch.as_deref(), launch_token))?;
        let standing = queue.remove(pos)?;
        if queue.is_empty() {
            state.waiting.remove(&term);
        }
        /* OFFERED, which is the strongest word this side of the wire is
         * entitled to.
         *
         * It is enough to keep the two roads from both speaking: while a
         * pointer stands offered, the road that types holds off, so nobody
         * reads the same sentence twice. It is not enough to be written down
         * as delivered, and that distinction is the whole of this bookkeeping
         * — the reply has not been composed yet, the window may already be
         * gone, and the hook's own `--max-time` may cut the answer before the
         * agent ever reads it. A durable mark here would make one lost
         * wake-up into mail nothing mentions again, and a restart would not
         * repair it.
         *
         * So the offer expires. If the mail is still pending when it does,
         * the composer road takes it back and says it out loud. Nothing here
         * is an acknowledgement either way: only the ledger's own
         * `check`/`--ack` retires mail. */
        let notice = standing.notice.clone();
        let offer_key = (term, standing.run.clone(), standing.address.clone());
        let last_key = (standing.run.clone(), standing.address.clone());
        state
            .offered
            .insert(offer_key, (standing, crate::standing_clock::now()));
        state.last_taken.insert(term, last_key);
        Some(notice)
    }

    fn restore(&self, pane_key: &str) {
        /* The answer never went out. Put the pointer back on the shelf so the
         * next knock — or the road that types — still has it, rather than
         * leaving it in an offer nobody was ever made. */
        let Some(term) = crate::hooks::term_of_pane_key(pane_key) else {
            return;
        };
        let mut state = self.lock();
        let Some((run, address)) = state.last_taken.remove(&term) else {
            return;
        };
        if let Some((standing, _)) = state.offered.remove(&(term, run, address)) {
            state.waiting.entry(term).or_default().push_front(standing);
        }
    }
}

fn shelf() -> &'static Arc<Shelf> {
    static SHELF: OnceLock<Arc<Shelf>> = OnceLock::new();
    SHELF.get_or_init(|| Arc::new(Shelf::default()))
}

/// The mailbox the bridge is handed at startup.
pub(crate) fn mailbox() -> Arc<dyn PointerMailbox> {
    Arc::clone(shelf()) as Arc<dyn PointerMailbox>
}

/// Whether a knock's launch token may collect what this pane parked.
///
/// Refuses only when both sides name a launch and the two disagree. An older
/// script carries no token, and a pane the window recorded no token for has no
/// claim to check — neither absence is evidence of a stale agent, and treating
/// it as one would silently disable the road on every pane a person started
/// by hand.
fn launch_matches(parked_for: Option<&str>, knocking: &str) -> bool {
    match parked_for {
        Some(parked) if !parked.is_empty() && !knocking.is_empty() => parked == knocking,
        _ => true,
    }
}

/// How long ago a shelf stamp was. Every stamp here and every age is read on
/// the one clock a test can stand still ([`crate::standing_clock`]): the
/// grace and the offer's minute are the window's bounds, and a test of what
/// the shelf holds is not a test of how fast a loaded suite reached it.
fn age(at: Instant) -> Duration {
    crate::standing_clock::now().saturating_duration_since(at)
}

/// Replace an older pointer for this seat. Returns true if the mailbox changed.
pub(crate) fn park(
    term: u32,
    run: &str,
    address: &str,
    newest: &str,
    launch: Option<String>,
    notice: PointerNotice,
) -> bool {
    shelf().park(term, run, address, newest, launch, notice)
}

impl Shelf {
    fn lock(&self) -> std::sync::MutexGuard<'_, MailboxState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn park(
        &self,
        term: u32,
        run: &str,
        address: &str,
        newest: &str,
        launch: Option<String>,
        notice: PointerNotice,
    ) -> bool {
        let mut state = self.lock();
        let already_waiting = state
            .waiting
            .get(&term)
            .and_then(|queue| {
                queue
                    .iter()
                    .find(|standing| standing.run == run && standing.address == address)
            })
            .is_some_and(|standing| standing.notice.id() == notice.id());
        if already_waiting {
            return false;
        }
        let offer_key = (term, run.to_string(), address.to_string());
        /* The same pointer, already handed to a knock and still young: the agent
         * has it and is finishing what it was doing. Only the matching
         * `(term, run, address)` offer is consulted so a second run on the same
         * pane neither suppresses nor erases this one. */
        if let Some((standing, at)) = state.offered.get(&offer_key)
            && standing.notice.id() == notice.id()
            && age(*at) < RENOTIFY_AFTER
        {
            return false;
        }
        /* A newer watermark supersedes an offer nobody proved. The mail it names
         * includes everything the old one did, so holding the old offer open would
         * only delay the road that types. */
        state.offered.remove(&offer_key);
        let next = Standing {
            notice,
            run: run.to_string(),
            address: address.to_string(),
            newest: newest.to_string(),
            launch,
            since: crate::standing_clock::now(),
        };
        let queue = state.waiting.entry(term).or_default();
        if let Some(existing) = queue
            .iter_mut()
            .find(|standing| standing.run == run && standing.address == address)
        {
            *existing = next;
        } else {
            queue.push_back(next);
        }
        true
    }
}

/// What is on this pane's shelf, and — if it has been there too long — take
/// it away.
///
/// Asked by the pass the moment a turn ENDS, which is the moment the hook
/// either knocks or never will. A pointer still standing after the grace is a
/// hook road that did not carry this one ([`Parked::Uncollected`]); one a hook
/// took whose mail is still unread after [`RENOTIFY_AFTER`] is an agent that
/// was shown it and did not act ([`Parked::CollectedUnread`]). Either is
/// dropped here and the composer road below owns the mail again. Dropping is the whole reason this
/// is not a plain read: two roads must never both be holding the same
/// pointer, or the person gets the advice twice.
pub(crate) fn collect_stale(
    term: u32,
    run: &str,
    address: &str,
    newest: &str,
    grace: Duration,
) -> Parked {
    shelf().collect_stale(term, run, address, newest, grace)
}

impl Shelf {
    fn collect_stale(
        &self,
        term: u32,
        run: &str,
        address: &str,
        newest: &str,
        grace: Duration,
    ) -> Parked {
        let mut state = self.lock();
        if let Some(queue) = state.waiting.get_mut(&term)
            && let Some(pos) = queue
                .iter()
                .position(|standing| standing.run == run && standing.address == address)
            && queue[pos].newest == newest
        {
            if age(queue[pos].since) < grace {
                return Parked::Fresh;
            }
            queue.remove(pos);
            if queue.is_empty() {
                state.waiting.remove(&term);
            }
            return Parked::Uncollected;
        }
        let offer_key = (term, run.to_string(), address.to_string());
        match state.offered.get(&offer_key) {
            Some((standing, _)) if standing.newest != newest => Parked::Empty,
            Some((_, at)) if age(*at) < RENOTIFY_AFTER => Parked::Fresh,
            Some(_) => {
                state.offered.remove(&offer_key);
                Parked::CollectedUnread
            }
            None => Parked::Empty,
        }
    }
}

/// How long an offered pointer stands before the road that types takes it
/// back.
///
/// The measure is "long enough that an agent which GOT it has had its say".
/// A tool-boundary pointer lands mid-turn and the agent finishes what it is
/// doing first; a continuation lands at a turn's end and is acted on at once.
/// A minute covers both with room, and it bounds the cost of a lost wake-up
/// to a minute rather than to forever — which is what a durable mark on an
/// unproven delivery would have cost.
pub(crate) const RENOTIFY_AFTER: Duration = Duration::from_secs(60);

/// Age what stands on a pane's shelf by `by`, as though it had been parked
/// that much earlier — a test's hand on the one clock it cannot stand past.
#[cfg(test)]
pub(crate) fn age_parked(term: u32, by: Duration) {
    if let Some(queue) = shelf().lock().waiting.get_mut(&term) {
        for standing in queue.iter_mut() {
            if let Some(earlier) = standing.since.checked_sub(by) {
                standing.since = earlier;
            }
        }
    }
}

/// Age what a knock took from this pane by `by`, as though it had been
/// offered that much earlier — [`age_parked`]'s twin for the offer's minute.
#[cfg(test)]
pub(crate) fn age_offered(term: u32, by: Duration) {
    for ((offered_term, _, _), (_, at)) in shelf().lock().offered.iter_mut() {
        if *offered_term == term
            && let Some(earlier) = at.checked_sub(by)
        {
            *at = earlier;
        }
    }
}

/// Forget a pane's shelf. Every road out of a terminal reaches this.
pub(crate) fn forget_term(term: u32) {
    shelf().forget_term(term);
}

impl Shelf {
    fn forget_term(&self, term: u32) {
        let mut state = self.lock();
        state.waiting.remove(&term);
        state
            .offered
            .retain(|(offered_term, _, _), _| *offered_term != term);
        state.last_taken.remove(&term);
    }
}

/// Only these panes need their seats and unread watermarks checked on this pass.
pub(crate) fn tracked_terms() -> std::collections::HashSet<u32> {
    let state = shelf().lock();
    state
        .waiting
        .keys()
        .copied()
        .chain(state.offered.keys().map(|key| key.0))
        .collect()
}

/// Keep pointers for the seats and watermarks the ledger still reports, including
/// any open delivery. Taking a pointer during the pass changes only which map holds it.
pub(crate) fn retain_unread(mut live: impl FnMut(u32, &str, &str, &str) -> bool) {
    let mut state = shelf().lock();
    state.waiting.retain(|&term, queue| {
        queue.retain(|entry| live(term, &entry.run, &entry.address, &entry.newest));
        !queue.is_empty()
    });
    state
        .offered
        .retain(|(term, _, _), (entry, _)| live(*term, &entry.run, &entry.address, &entry.newest));
    let MailboxState {
        last_taken,
        offered,
        ..
    } = &mut *state;
    last_taken.retain(|term, (run, address)| {
        offered.contains_key(&(*term, run.clone(), address.clone()))
    });
}

/// Whether this agent has a MEASURED hook road for a fixed pointer.
///
/// Two questions, both asked of the catalog rather than of a name: the
/// provider must run this window's hooks at all, and it must have been
/// measured to honour a turn-end continuation. A provider that fails either is
/// not offered the route and is not reported as having one — an honest
/// `false` here is what keeps the PTY road from being skipped for a pane that
/// nothing can reach any other way.
pub(crate) fn agent_has_hook_route(agent: Option<&str>) -> bool {
    agent
        .and_then(zerocode_core::AgentKind::from_slug)
        .is_some_and(|kind| {
            kind.hook_additional_context().is_some()
                && zerocode_core::hook_continuation::stop_continuation(kind).is_some()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(newest: &str, pending: usize) -> PointerNotice {
        PointerNotice::new("run-1", "run:run-1", newest, pending).expect("a pointer")
    }

    fn standing(notice: PointerNotice) -> Standing {
        Standing {
            notice,
            run: "run-1".to_string(),
            address: "run:run-1".to_string(),
            newest: "m-1".to_string(),
            launch: Some("launch-1".to_string()),
            since: Instant::now(),
        }
    }

    /// The whole life of one shelf: parked, collected once, and gone.
    #[test]
    fn a_parked_pointer_is_collected_exactly_once() {
        let shelf = Shelf::default();
        shelf
            .lock()
            .waiting
            .insert(41, VecDeque::from([standing(notice("m-1", 2))]));

        let collected = shelf.take("term-41", "launch-1", PointerMoment::TurnEnding);
        assert_eq!(
            collected.as_ref().map(PointerNotice::text),
            Some(zerocode_core::orchestration::pointer_text(2).as_str())
        );
        assert!(
            shelf
                .take("term-41", "launch-1", PointerMoment::TurnEnding)
                .is_none(),
            "a second collection is a continuation that continues itself"
        );
    }

    /// A pane key this window did not mint names no pane, and answering
    /// anything for it would be answering for a terminal nobody can see.
    #[test]
    fn a_pane_key_from_nowhere_collects_nothing() {
        let shelf = Shelf::default();
        shelf
            .lock()
            .waiting
            .insert(42, VecDeque::from([standing(notice("m-1", 1))]));

        assert!(
            shelf
                .take("someone-elses-pane", "launch-1", PointerMoment::TurnEnding)
                .is_none()
        );
        assert!(
            shelf
                .take("term-", "launch-1", PointerMoment::TurnEnding)
                .is_none()
        );
        assert!(
            shelf
                .take("term-43", "launch-1", PointerMoment::TurnEnding)
                .is_none()
        );
        /* A knock from a PREVIOUS launch of this reused pane takes nothing,
         * and — the half that matters — leaves the pointer on the shelf for
         * the agent actually living here. */
        assert!(
            shelf
                .take("term-42", "launch-0", PointerMoment::TurnEnding)
                .is_none(),
            "a stale launch collected a live pane's pointer"
        );
        assert!(
            shelf
                .take("term-42", "launch-1", PointerMoment::SessionStarting)
                .is_some(),
            "the stale knock swallowed the pointer on its way past"
        );
    }

    /// A pointer nobody collected is taken away, so the composer road can own
    /// the same mail without the two of them both holding it.
    #[test]
    fn a_pointer_no_hook_collected_is_abandoned_after_its_grace() {
        let shelf = Shelf::default();
        let waiting =
            |term, newest, grace| shelf.collect_stale(term, "run-1", "run:run-1", newest, grace);
        assert_eq!(waiting(4_401, "m-1", HOOK_COLLECTION_GRACE), Parked::Empty);
        assert!(shelf.park(4_401, "run-1", "run:run-1", "m-1", None, notice("m-1", 1)));
        assert_eq!(waiting(4_401, "m-1", HOOK_COLLECTION_GRACE), Parked::Fresh);
        // An entry about other mail says nothing about this mail.
        assert_eq!(waiting(4_401, "m-9", HOOK_COLLECTION_GRACE), Parked::Empty);
        assert_eq!(waiting(4_401, "m-1", Duration::ZERO), Parked::Uncollected);
        assert_eq!(waiting(4_401, "m-1", HOOK_COLLECTION_GRACE), Parked::Empty);

        // The same watermark twice is one park; a newer one replaces it.
        assert!(shelf.park(4_402, "run-1", "run:run-1", "m-1", None, notice("m-1", 1)));
        assert!(!shelf.park(4_402, "run-1", "run:run-1", "m-1", None, notice("m-1", 1)));
        assert!(shelf.park(4_402, "run-1", "run:run-1", "m-2", None, notice("m-2", 2)));
        shelf.forget_term(4_402);
        assert_eq!(waiting(4_402, "m-2", HOOK_COLLECTION_GRACE), Parked::Empty);
    }

    /// A take is an OFFER, and an offer that was never made comes back.
    ///
    /// This is the lost-wake-up case: the reply is composed after the take,
    /// written down a socket, and read by an agent — none of which this
    /// process can watch. The offer therefore expires, and a `restore` from a
    /// bridge that could not answer at all puts the pointer straight back.
    /// Neither road may write the durable delivered-mark, because a watermark
    /// on a pointer that never arrived is mail no restart repairs.
    #[test]
    fn an_offer_expires_and_a_failed_answer_hands_the_pointer_straight_back() {
        let shelf = Shelf::default();
        shelf
            .lock()
            .waiting
            .insert(44, VecDeque::from([standing(notice("m-1", 1))]));

        // Taken, and now merely offered — not written off.
        assert!(
            shelf
                .take("term-44", "launch-1", PointerMoment::ToolBoundary)
                .is_some()
        );
        assert!(shelf.lock().waiting.is_empty());
        assert_eq!(shelf.lock().offered.len(), 1);

        // The answer never went out: back on the shelf, and the turn is no
        // longer counted as continued.
        shelf.restore("term-44");
        assert_eq!(shelf.lock().waiting.len(), 1);
        assert!(shelf.lock().offered.is_empty());
        assert!(
            shelf
                .take("term-44", "launch-1", PointerMoment::TurnEnding)
                .is_some(),
            "the restored pointer could not be offered again"
        );
        shelf.restore("term-44");
        assert!(
            shelf
                .take("term-44", "launch-1", PointerMoment::SessionStarting)
                .is_some()
        );
    }

    /// A window waiting to leave hands no pointer to a knock — the turn it
    /// opened would be one more to wait out — and keeps it shelved for after.
    #[test]
    fn a_window_waiting_to_leave_hands_out_no_pointer_and_keeps_it() {
        const TERM: u32 = 9_465;
        let shelf = Shelf::default();
        assert!(shelf.park(TERM, "run-1", "run:run-1", "m-1", None, notice("m-1", 1)));
        let key = crate::hooks::pane_key_of(TERM);
        let waiting = crate::exit_wait::wait_here();
        for moment in [
            PointerMoment::TurnEnding,
            PointerMoment::ToolBoundary,
            PointerMoment::SessionStarting,
        ] {
            assert!(
                shelf.take(&key, "", moment).is_none(),
                "a waiting window handed a knock its pointer"
            );
        }
        assert_eq!(shelf.lock().waiting.len(), 1);
        assert!(shelf.lock().offered.is_empty());
        drop(waiting);
        assert!(
            shelf.take(&key, "", PointerMoment::TurnEnding).is_some(),
            "the shelved pointer did not survive the wait"
        );
    }

    /// While an offer is young the road that types holds off; once the bound
    /// passes with the mail still pending, it takes it back and says it.
    #[test]
    fn an_unproven_offer_is_taken_back_by_the_road_that_types() {
        let shelf = Shelf::default();
        let about = |newest, grace| shelf.collect_stale(4_403, "run-1", "run:run-1", newest, grace);
        assert!(shelf.park(4_403, "run-1", "run:run-1", "m-4", None, notice("m-4", 1)));
        let handed = shelf.take(
            &crate::hooks::pane_key_of(4_403),
            "",
            PointerMoment::ToolBoundary,
        );
        assert!(handed.is_some());

        assert_eq!(about("m-4", HOOK_COLLECTION_GRACE), Parked::Fresh);
        // An offer about other mail silences nothing.
        assert_eq!(about("m-5", HOOK_COLLECTION_GRACE), Parked::Empty);

        // Age it past the bound by hand: the clock is the point, not the wait.
        {
            let mut state = shelf.lock();
            let offered = &mut state.offered;
            let key = (4_403, "run-1".to_string(), "run:run-1".to_string());
            let (standing, _) = offered.remove(&key).expect("the offer");
            offered.insert(key, (standing, Instant::now() - RENOTIFY_AFTER));
        }
        /* Collected, and still unread: not the hook road failing, and not
         * to be reported as one (t-14585). */
        assert_eq!(about("m-4", HOOK_COLLECTION_GRACE), Parked::CollectedUnread);
        assert_eq!(about("m-4", HOOK_COLLECTION_GRACE), Parked::Empty);
        shelf.forget_term(4_403);
    }

    /// Neither side naming a launch refuses nobody; two that disagree do.
    #[test]
    fn a_launch_token_refuses_only_a_knock_that_contradicts_the_park() {
        assert!(launch_matches(Some("launch-1"), "launch-1"));
        assert!(!launch_matches(Some("launch-1"), "launch-2"));
        // An older script carries none, and a pane the window recorded none
        // for has no claim to check. Absence is not evidence of staleness.
        assert!(launch_matches(Some("launch-1"), ""));
        assert!(launch_matches(None, "launch-2"));
        assert!(launch_matches(None, ""));
        assert!(launch_matches(Some(""), "launch-2"));
    }

    /// Only a provider measured to honour a continuation is offered one.
    #[test]
    fn the_hook_route_is_claimed_only_for_a_measured_provider() {
        assert!(agent_has_hook_route(Some("claude")));
        // Codex runs our hooks and has a native queue of its own; what it must
        // not get is another provider's continuation shape guessed for it.
        assert!(!agent_has_hook_route(Some("codex")));
        assert!(!agent_has_hook_route(Some("zo")));
        assert!(!agent_has_hook_route(None));
        assert!(!agent_has_hook_route(Some("a-name-nobody-ships")));
    }

    /// A pointer a knock already took is not parked again while its offer is
    /// young.
    ///
    /// The beat asks every second and the tool boundary knocks every call;
    /// between them an unread mail became one nudge per tool call and one
    /// log line per beat. The same notice, offered less than a minute ago,
    /// is answered "unchanged" — and a NEWER watermark still replaces the
    /// offer at once, because it names mail the offer did not.
    #[test]
    fn an_offered_pointer_is_not_parked_again_while_its_offer_is_young() {
        let shelf = Shelf::default();
        const TERM: u32 = 9_461;
        shelf.forget_term(TERM);
        assert!(shelf.park(TERM, "run-1", "run:run-1", "m-1", None, notice("m-1", 1)));
        assert!(
            shelf
                .take(
                    &crate::hooks::pane_key_of(TERM),
                    "",
                    PointerMoment::ToolBoundary
                )
                .is_some(),
            "the knock takes the pointer"
        );
        assert!(
            !shelf.park(TERM, "run-1", "run:run-1", "m-1", None, notice("m-1", 1)),
            "the same mail was parked again on top of a young offer"
        );
        assert!(
            shelf
                .take(
                    &crate::hooks::pane_key_of(TERM),
                    "",
                    PointerMoment::ToolBoundary
                )
                .is_none(),
            "the next knock was handed the same sentence again"
        );
        assert!(
            shelf.park(TERM, "run-1", "run:run-1", "m-2", None, notice("m-2", 2)),
            "newer mail did not replace the offer"
        );
        shelf.forget_term(TERM);
    }

    #[tokio::test]
    async fn hook_review_only_the_stop_answered_with_a_continuation_reports_work() {
        use crate::hooks::{pane_key_of, report_of};
        use zerocode_core::hook::HookState;

        const TERM: u32 = 9_311;
        let (state, mut events, _teams, _browser) = zerocode_hookd::BridgeState::new("fixture", "");
        let shelf = Arc::new(Shelf::default());
        let (addr, server) = zerocode_hookd::serve(state.with_pointer_mailbox(shelf.clone()), 0)
            .await
            .unwrap();
        let client = reqwest::Client::new();
        let post = |term, event: &str| {
            client
                .post(format!("http://{addr}/hook/claude"))
                .header(zerocode_hookd::HOOK_TOKEN_HEADER, "fixture")
                .json(&serde_json::json!({"paneKey":pane_key_of(term),
                "payload":{"hook_event_name":event,"source":"resume","session_id":"s-1"}}))
                .send()
        };

        // Keep the earlier Stop and SessionStart unread while a later Stop collects mail.
        for event in ["Stop", "SessionStart"] {
            post(TERM, event).await.unwrap().error_for_status().unwrap();
        }
        post(TERM + 1, "Stop")
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert!(
            shelf.park(
                TERM,
                "run-1",
                "run:run-1",
                "m-1",
                None,
                zerocode_hookd::session_notify::PointerNotice::new("run-1", "run:run-1", "m-1", 1)
                    .unwrap()
            )
        );
        let reply: serde_json::Value = post(TERM, "Stop").await.unwrap().json().await.unwrap();
        assert_eq!(reply["decision"], "block");
        post(TERM, "Stop")
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        for expected in [
            HookState::Done,
            HookState::Done,
            HookState::Done,
            HookState::Working,
            HookState::Done,
        ] {
            let event = events.try_recv().unwrap();
            assert_eq!(
                report_of(&event.envelope, None, event.turn_continued)
                    .unwrap()
                    .state,
                expected
            );
        }
        server.abort();
    }

    #[test]
    fn hook_review_poll_and_take_share_one_offer() {
        use std::sync::Barrier;
        use std::sync::atomic::{AtomicBool, Ordering};

        const TERM: u32 = 9_464;
        const ROUNDS: usize = 512;
        let shelf = Shelf::default();
        let key = crate::hooks::pane_key_of(TERM);
        let boundary = Barrier::new(2);
        let taken = AtomicBool::new(false);
        let mut duplicate = false;
        let mut missing = false;
        std::thread::scope(|workers| {
            let collector = workers.spawn(|| {
                let mut count = 0;
                for _ in 0..ROUNDS {
                    boundary.wait();
                    count += usize::from(shelf.take(&key, "", PointerMoment::TurnEnding).is_some());
                    taken.store(true, Ordering::Release);
                    boundary.wait();
                }
                count
            });
            for _ in 0..ROUNDS {
                shelf.forget_term(TERM);
                assert!(shelf.park(TERM, "run-1", "run:run-1", "m-1", None, notice("m-1", 1)));
                taken.store(false, Ordering::Release);
                boundary.wait();
                loop {
                    missing |=
                        shelf.collect_stale(TERM, "run-1", "run:run-1", "m-1", Duration::MAX)
                            == Parked::Empty;
                    duplicate |=
                        shelf.park(TERM, "run-1", "run:run-1", "m-1", None, notice("m-1", 1));
                    if taken.load(Ordering::Acquire) {
                        break;
                    }
                }
                boundary.wait();
                duplicate |= shelf.take(&key, "", PointerMoment::ToolBoundary).is_some();
            }
            assert_eq!(collector.join().unwrap(), ROUNDS);
        });
        shelf.forget_term(TERM);
        assert!(
            !missing && !duplicate,
            "missing offer: {missing}, duplicate pointer: {duplicate}"
        );
    }

    #[test]
    fn pointers_from_two_runs_on_one_pane_do_not_clobber_each_other() {
        let shelf = Shelf::default();
        const TERM: u32 = 9_462;
        shelf.forget_term(TERM);
        let notice_a = PointerNotice::new("run-a", "run:run-a", "m-a1", 1).expect("a");
        let notice_b = PointerNotice::new("run-b", "run:run-b", "m-b1", 1).expect("b");
        let id_a = notice_a.id().clone();
        let id_b = notice_b.id().clone();
        assert!(shelf.park(TERM, "run-a", "run:run-a", "m-a1", None, notice_a));
        assert!(shelf.park(TERM, "run-b", "run:run-b", "m-b1", None, notice_b));
        assert!(!shelf.park(
            TERM,
            "run-a",
            "run:run-a",
            "m-a1",
            None,
            PointerNotice::new("run-a", "run:run-a", "m-a1", 1).expect("a2"),
        ));

        let first = shelf
            .take(
                &crate::hooks::pane_key_of(TERM),
                "",
                PointerMoment::ToolBoundary,
            )
            .expect("first run pointer");
        assert_eq!(first.id(), &id_a);
        let second = shelf
            .take(
                &crate::hooks::pane_key_of(TERM),
                "",
                PointerMoment::ToolBoundary,
            )
            .expect("second run pointer must not be clobbered");
        assert_eq!(second.id(), &id_b);
        assert_eq!(
            shelf.collect_stale(TERM, "run-a", "run:run-a", "m-a1", HOOK_COLLECTION_GRACE),
            Parked::Fresh
        );
        assert_eq!(
            shelf.collect_stale(TERM, "run-b", "run:run-b", "m-b1", HOOK_COLLECTION_GRACE),
            Parked::Fresh
        );
        shelf.forget_term(TERM);
    }

    #[test]
    fn restore_returns_only_the_last_taken_run_without_disturbing_other_offers() {
        const TERM: u32 = 9_463;
        forget_term(TERM);
        let shelf = Shelf::default();
        let make = |run: &str, address: &str, msg: &str| Standing {
            notice: PointerNotice::new(run, address, msg, 1).expect("notice"),
            run: run.to_string(),
            address: address.to_string(),
            newest: msg.to_string(),
            launch: Some("launch-1".to_string()),
            since: Instant::now(),
        };
        let standing_a = make("run-a", "run:run-a", "m-a");
        let standing_b = make("run-b", "run:run-b", "m-b");
        let id_a = standing_a.notice.id().clone();
        let id_b = standing_b.notice.id().clone();
        shelf
            .lock()
            .waiting
            .insert(TERM, VecDeque::from([standing_a, standing_b]));

        let key = format!("term-{TERM}");
        assert_eq!(
            shelf
                .take(&key, "launch-1", PointerMoment::ToolBoundary)
                .expect("take a")
                .id(),
            &id_a
        );
        assert_eq!(
            shelf
                .take(&key, "launch-1", PointerMoment::TurnEnding)
                .expect("take b")
                .id(),
            &id_b
        );
        shelf.restore(&key);
        assert!(shelf.lock().offered.contains_key(&(
            TERM,
            "run-a".to_string(),
            "run:run-a".to_string()
        )));
        assert_eq!(
            shelf
                .take(&key, "launch-1", PointerMoment::SessionStarting)
                .expect("restored b")
                .id(),
            &id_b
        );
    }
}
