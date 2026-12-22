//! Whether a pane is holding words a PERSON typed and has not sent.
//!
//! # Why a door needs this
//!
//! A composer is one line, and more than one hand reaches it. When something
//! types at a pane on somebody else's behalf — an agent driving
//! `zerocode-ssh send`, the orchestration pointer — refusing to send clear
//! keys protects a draft from being ERASED and does nothing at all about the
//! other half: text pasted onto a line that already has words on it is
//! appended to them, and the Enter that follows submits somebody's
//! half-written thought along with it.
//!
//! Not clearing is not preservation. The only safe answer is evidence, and
//! this is the evidence the window actually holds.
//!
//! # What is observed
//!
//! Three facts, from roads that already exist:
//!
//! · A person's hand — `term_key` and `term_paste` are the only doors a
//!   keystroke of theirs comes through; every programmatic write takes
//!   another. Each one marks this pane as holding something unsent. Only a
//!   hand that puts words there — typed or IME text, a printable key, a
//!   paste — makes what is held the PERSON's words (t-57712); an arrow,
//!   Escape or a control key marks the line and adds nothing of theirs.
//!
//! · An Enter reaching the pane — the person's own, through `term_key` in
//!   any of its spellings, or one the pump wrote for a delivery. Either is a
//!   GESTURE: whatever was on the line at that moment went in, or is about
//!   to. The gesture is remembered with the hand count it closed over.
//!
//! · The provider's word that a prompt went in — its own prompt event
//!   (`PaneHookReport::prompt`), the same signal a launch waits on to know
//!   its briefing was consumed. That word answers the LAST GESTURE, not the
//!   line as it is now: a person who typed again between their Enter and the
//!   provider's report of it still holds a draft, and the report must not
//!   clear it. Correlated by the hand count, which is the one thing both
//!   moments share.
//!
//! Between a hand and the provider's word about the gesture that took it,
//! the pane is presumed to be holding a draft, and a door that cannot account
//! for what is on the line does not write on it.
//!
//! Known live fields can also prove emptiness: `composer_empty` requires the
//! input cursor, its borders and empty cells (or a styled placeholder). That
//! observation must follow the last hand and a finished redraw. Unknown
//! layouts, pickers and real drafts keep the conservative mark.
//!
//! It fails CLOSED, three ways. A provider that reports no prompt event
//! leaves the mark standing, so a pane a person once typed into stays refused
//! rather than written into on a guess. A prompt event with no gesture behind
//! it — a submission through a door this tracker never saw — clears nothing,
//! because nothing says which words it took. And the tracker's ceiling never
//! evicts a pane that still holds a draft: forgetting one would answer "no
//! draft" about a line somebody is mid-sentence on, which is the one lie this
//! module exists to refuse. Only the pane's own end (`forget_term`) retires a
//! standing draft.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The most SETTLED panes this tracker remembers a hand in.
///
/// A window's terminals come and go, and `forget_term` is the ordinary road
/// out; this bound is for the one that never runs. Oldest settled hand first,
/// because an old settled mark is the one nothing will ever ask about again —
/// and never a pending one, whatever its age, for the reason the module
/// documentation gives.
const TRACKED_PANES: usize = 256;

/// How long a provider that reports every prompt it takes has to report the
/// one an Enter closed over, before that Enter is read as NOT having been a
/// prompt (t-21017).
///
/// A slash command or a picker's keys are hands and an Enter with no prompt
/// event after them: the provider took them as commands, and the line they
/// leave is empty. The provider's hook reaches the window within a beat of the
/// Enter (it is the receipt a delivery's own Enter waits for), so a pane whose
/// provider has stayed silent this long, and says it is idle, took nothing
/// into a prompt.
const PROMPT_REPORT_GRACE: Duration = Duration::from_secs(15);

/// What a pane's provider last said about itself, as far as this tracker
/// needs: whether it reports the prompts it takes, and whether it is at rest.
#[derive(Debug, Clone, Copy)]
struct Provider {
    /// The agent row's `submit_ack` is not none — a prompt it takes is always
    /// reported, so silence after an Enter is evidence.
    reports_prompts: bool,
    /// Its last state was done or idle: no turn running, no question or
    /// approval on screen (a picker the provider itself parks on is
    /// `needs-attention`, and its keys answer it rather than leave words).
    at_rest: bool,
}

/// One pane's unsent words.
#[derive(Debug, Clone, Copy)]
struct Typed {
    /// Bumped by every hand, and never rolled back. A door compares it across
    /// its own paste to see whether somebody reached the line in between —
    /// which has to stay true even when the line was then SENT, because a
    /// person's Enter landing on our half-pasted words is exactly the case
    /// where we must not send an Enter of our own.
    generation: u64,
    /// Whether the words that hand left are still sitting there. A provider's
    /// prompt event answering the last gesture clears this; the generation
    /// above stays.
    pending: bool,
    /// Whether the person's own WORDS are among what the line holds: a hand
    /// put words there and no Enter has closed over them (t-57712). A hand
    /// that adds none carries this from the draft it lands in.
    words: bool,
    /// The hand count an Enter last closed over — a person's own key, or a
    /// delivery's — and `None` once a prompt event has answered it or nothing
    /// has been entered since the last hand.
    entered_at: Option<u64>,
    /// When that Enter reached the pane, for [`PROMPT_REPORT_GRACE`].
    entered_when: Option<Instant>,
    screen_checked: Option<Instant>,
    at: Instant,
}

#[derive(Default)]
struct Hands {
    typed: Mutex<HashMap<u32, Typed>>,
    providers: Mutex<HashMap<u32, Provider>>,
    next: Mutex<u64>,
}

fn hands() -> &'static Hands {
    static HANDS: OnceLock<Hands> = OnceLock::new();
    HANDS.get_or_init(Hands::default)
}

fn next_generation() -> u64 {
    let mut next = hands()
        .next
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *next = next.wrapping_add(1);
    *next
}

/// How many prompts each pane's program has reported taking, ever
/// (t-14037) — the receipt a delivery's Enter waits for. Bumped by the
/// provider's own word and nothing else, never rolled back, gone with the
/// pane: a delivery compares it across its Enter, so only its moving says
/// the Enter was a send.
fn taken_counts() -> &'static Mutex<HashMap<u32, u64>> {
    static TAKEN: OnceLock<Mutex<HashMap<u32, u64>>> = OnceLock::new();
    TAKEN.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The pane's program reported taking a prompt — its hook's word, or zo's
/// channel's turn start.
pub(crate) fn took(term: u32) {
    let mut taken = taken_counts()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let count = taken.entry(term).or_default();
    *count = count.wrapping_add(1);
}

/// How many prompts the pane's program has reported taking so far.
pub(crate) fn taken(term: u32) -> u64 {
    taken_counts()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&term)
        .copied()
        .unwrap_or_default()
}

/// The panes whose program the hand-over saw reading its line (t-84850 r2): a
/// probe typed at its empty field showed on it. The other evidence besides a
/// prompt taken, for a pane restored a moment ago that nobody has typed into.
/// Gone with the pane.
fn seen_reading_panes() -> &'static Mutex<std::collections::HashSet<u32>> {
    static SEEN: OnceLock<Mutex<std::collections::HashSet<u32>>> = OnceLock::new();
    SEEN.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// The pane's program showed it read what was typed at it.
pub(crate) fn saw_reading(term: u32) {
    seen_reading_panes()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(term);
}

/// Whether the pane's program has shown it reads its input: a prompt it
/// reported taking, or a probe that showed on its line.
pub(crate) fn reads_input(term: u32) -> bool {
    taken(term) > 0
        || seen_reading_panes()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains(&term)
}

/// A person's hand put their own words on this pane's line: typed or IME
/// text, a printable key, a paste.
pub(crate) fn typed(term: u32) {
    hand(term, true);
}

/// A person's hand reached this pane's line without putting words on it —
/// an arrow, Escape, Tab, a control key, an Enter, or the words a composer
/// chip places at their click (t-57712).
///
/// Still a hand: the generation moves and the line stays marked, because a
/// key can bring words onto a composer this window cannot read — an arrow
/// walking the prompt history — and a delivery yields to whatever is there.
/// It adds nothing of theirs, so it takes no pane over.
pub(crate) fn keyed(term: u32) {
    hand(term, false);
}

fn hand(term: u32, words: bool) {
    let generation = next_generation();
    let mut typed = hands()
        .typed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if typed.len() >= TRACKED_PANES && !typed.contains_key(&term) {
        // Only a SETTLED mark may make room. A pending one is somebody's
        // unsent words, and forgetting it would answer "nothing here" about
        // a line they are still writing on.
        let oldest_settled = typed
            .iter()
            .filter(|(_, held)| !held.pending)
            .min_by_key(|(_, held)| held.at)
            .map(|(term, _)| *term);
        if let Some(oldest) = oldest_settled {
            typed.remove(&oldest);
        }
    }
    // Their words stay theirs under later keys until an Enter closes over
    // them or the provider reports taking the line.
    let carried = typed
        .get(&term)
        .is_some_and(|held| held.words && held.pending && held.entered_at.is_none());
    typed.insert(
        term,
        Typed {
            generation,
            pending: true,
            words: words || carried,
            // A new hand after an Enter is a new draft; the Enter before it
            // is no longer what the next prompt event answers.
            entered_at: None,
            entered_when: None,
            screen_checked: None,
            at: Instant::now(),
        },
    );
}

/// An Enter reached this pane's line — a person's own, or one the pump wrote
/// for a delivery.
///
/// The gesture that takes whatever is on the line. Remembered with the hand
/// count it closed over, so the provider's report of a prompt going in can be
/// matched to THIS Enter rather than to whatever the person has typed since.
/// A pane nobody ever typed into has nothing to remember: there is no draft
/// for the report to clear.
pub(crate) fn entered(term: u32) {
    if let Some(held) = hands()
        .typed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get_mut(&term)
    {
        held.entered_at = Some(held.generation);
        held.entered_when = Some(Instant::now());
    }
}

/// What the pane's provider just said about itself (t-21017): the state its
/// hook or channel reported, and whether its agent row reports the prompts it
/// takes. The only other evidence besides a prompt event that a line is
/// empty again — see [`line_at`].
pub(crate) fn provider_said(term: u32, reports_prompts: bool, at_rest: bool) {
    hands()
        .providers
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(
            term,
            Provider {
                reports_prompts,
                at_rest,
            },
        );
}

/// The provider reports a prompt went in at this pane.
///
/// Answers the last Enter this tracker saw, and only when no hand has reached
/// the line since: then the words that Enter closed over are gone and the
/// mark clears. A hand that came after the Enter is a NEW draft the report
/// says nothing about, so the mark stands and only the Enter is retired. A
/// report with no Enter behind it clears nothing — see the module
/// documentation on failing closed.
///
/// The generation stays either way. "Nothing is on the line" and "nobody has
/// touched the line" are different facts, and a door mid-paste needs the
/// second one.
pub(crate) fn submitted(term: u32) {
    took(term);
    if let Some(held) = hands()
        .typed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get_mut(&term)
    {
        match held.entered_at.take() {
            Some(closed_over) if closed_over == held.generation => held.pending = false,
            // A newer hand: the report answers an older Enter, and the words
            // typed since are still somebody's draft.
            Some(_) | None => {}
        }
    }
}

/// Every road out of a terminal reaches this. The pane is gone; so is its
/// whole history.
pub(crate) fn forget_term(term: u32) {
    hands()
        .typed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&term);
    hands()
        .providers
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&term);
    taken_counts()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&term);
    seen_reading_panes()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&term);
}

/// Whether this pane is presumed to be holding words nobody has sent.
///
/// The doors read [`line_of`], which answers this and the hand count in one
/// look; this is the tests' shorter question.
#[cfg(test)]
pub(crate) fn holds_a_draft(term: u32) -> bool {
    line_of(term).0
}

/// How many times a hand has reached this line, ever.
///
/// For a caller that has to notice a hand arriving BETWEEN two of its own
/// writes — including one whose line was then submitted, which
/// [`holds_a_draft`] can no longer see and which is the worst case of all: a
/// person's Enter landing on our half-pasted words. `None` is a line nobody
/// has touched.
#[cfg(test)]
pub(crate) fn generation(term: u32) -> Option<u64> {
    hands()
        .typed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&term)
        .map(|held| held.generation)
}

/// Whether the PERSON's own words sit unsent on this pane's line: a hand put
/// words there and no Enter has closed over them yet.
///
/// Narrower than the draft a delivery refuses on: a line whose last hand was
/// an Enter still waits for the provider's word, and one only an arrow or
/// Escape reached may hold anything at all, but neither holds words of the
/// person's to lose — which is what a takeover and a hand-back ask (t-17644,
/// t-57712).
pub(crate) fn holds_own_words(term: u32) -> bool {
    hands()
        .typed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&term)
        .is_some_and(|held| held.pending && held.words && held.entered_at != Some(held.generation))
}

/// What the window knows about this pane's line, in the delivery's words —
/// the two facts a guarded write reads at the moment it is due.
pub(crate) fn line_of(term: u32) -> (bool, Option<u64>) {
    line_at(term, Instant::now())
}

/// Both the work list and the ledger read an already locked live terminal.
pub(crate) fn recheck_pty(term: u32, agent: &str, pty: &zerocode_lane::PtyHandle) {
    use zerocode_lane::PtyTransport as _;
    recheck_grid(
        term,
        agent,
        pty.terminal().grid(),
        pty.last_output_at(),
        Instant::now(),
    );
}

/// Reconcile a pending mark with the pane's own live field. The caller holds
/// the terminal lock, shared with human writes. A picture older than the
/// hand, an unfinished redraw, a running provider or an unknown layout proves
/// nothing. Failed observations are bounded to one look per grace period;
/// another key makes the next completed redraw eligible again.
pub(crate) fn recheck_grid(
    term: u32,
    agent: &str,
    grid: &zerocode_pty::TerminalGrid,
    output_at: Option<Instant>,
    now: Instant,
) {
    let provider = hands()
        .providers
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .get(&term)
        .copied();
    if !provider.is_some_and(|said| said.at_rest) {
        return;
    }
    let mut typed = hands()
        .typed
        .lock()
        .unwrap_or_else(|held| held.into_inner());
    let Some(held) = typed.get_mut(&term) else {
        return;
    };
    let Some(output_at) = output_at else { return };
    if !held.pending
        || output_at <= held.at
        || now.saturating_duration_since(output_at) < zerocode_pty::ready::SUBMIT_GAP
        || held
            .screen_checked
            .is_some_and(|checked| now.saturating_duration_since(checked) < PROMPT_REPORT_GRACE)
    {
        return;
    }
    held.screen_checked = Some(now);
    if crate::composer_empty::observed(agent, grid) {
        held.pending = false;
        held.words = false;
        held.entered_at = None;
        held.entered_when = None;
    }
}

/// [`line_of`] at a given moment.
///
/// A mark whose last hand was closed by an Enter that no prompt event ever
/// answered stands only while that could still change. Once
/// [`PROMPT_REPORT_GRACE`] has passed since that Enter, the pane's provider
/// reports every prompt it takes, and it says it is at rest, the Enter was a
/// slash command or a picker's key and nothing is on the line: the mark is
/// settled here, the one place every reader asks. A line with words typed
/// after the Enter, a provider that does not report prompts, one mid-turn or
/// waiting on a question, and an Enter inside the grace all keep the mark.
pub(crate) fn line_at(term: u32, now: Instant) -> (bool, Option<u64>) {
    let provider = hands()
        .providers
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&term)
        .copied();
    let mut typed = hands()
        .typed
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(held) = typed.get_mut(&term) else {
        return (false, None);
    };
    let unanswered = held.pending
        && held.entered_at == Some(held.generation)
        && held
            .entered_when
            .is_some_and(|when| now.saturating_duration_since(when) >= PROMPT_REPORT_GRACE);
    if unanswered && provider.is_some_and(|said| said.reports_prompts && said.at_rest) {
        held.pending = false;
        held.entered_at = None;
        held.entered_when = None;
    }
    (held.pending, Some(held.generation))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_or_busy_picture_cannot_clear_a_draft_and_a_fresh_empty_field_can() {
        const TERM: u32 = 75_750;
        forget_term(TERM);
        typed(TERM);
        let before = generation(TERM);
        let mut screen = zerocode_pty::Terminal::new(8, 64);
        screen.feed("\x1b[?2004h\x1b[?25h\x1b[3;1H────────\r\n❯ \r\n────────\x1b[4;3H".as_bytes());
        let hand_at = hands().typed.lock().unwrap()[&TERM].at;
        let output = hand_at + Duration::from_secs(1);
        let now = output + Duration::from_secs(1);
        provider_said(TERM, true, true);
        recheck_grid(TERM, "claude", screen.grid(), Some(hand_at), now);
        assert!(
            holds_a_draft(TERM),
            "a picture older than the hand erased a draft"
        );
        provider_said(TERM, true, false);
        recheck_grid(TERM, "claude", screen.grid(), Some(output), now);
        assert!(holds_a_draft(TERM), "a running turn erased its draft");
        provider_said(TERM, true, true);
        recheck_grid(TERM, "claude", screen.grid(), Some(output), output);
        assert!(holds_a_draft(TERM), "an unfinished redraw erased a draft");
        recheck_grid(TERM, "claude", screen.grid(), Some(output), now);
        assert!(!holds_a_draft(TERM));
        assert_eq!(
            generation(TERM),
            before,
            "observing emptiness erased a person's hand count"
        );
        forget_term(TERM);
    }

    #[test]
    fn a_hand_marks_the_line_and_the_providers_word_about_its_enter_clears_it() {
        const TERM: u32 = 7_701;
        forget_term(TERM);
        assert!(!holds_a_draft(TERM));
        assert_eq!(generation(TERM), None);
        assert_eq!(line_of(TERM), (false, None));

        typed(TERM);
        assert!(holds_a_draft(TERM));
        let first = generation(TERM).expect("a mark");

        // A second hand is a different generation: a door that pasted between
        // the two has to be able to see that somebody reached the line.
        typed(TERM);
        assert_ne!(generation(TERM), Some(first));

        // The person presses Enter and the provider reports the prompt going
        // in: the line is empty — but the hand that wrote it is still on the
        // record. A door that pasted before that Enter must not now send an
        // Enter of its own.
        let second = generation(TERM).expect("a mark");
        entered(TERM);
        assert!(
            holds_a_draft(TERM),
            "an Enter alone was taken as the provider's word"
        );
        submitted(TERM);
        assert!(!holds_a_draft(TERM));
        assert_eq!(
            generation(TERM),
            Some(second),
            "a submitted line erased the evidence that a hand had been there"
        );
        assert_eq!(line_of(TERM), (false, Some(second)));

        // The pane goes: so does its whole history.
        forget_term(TERM);
        assert_eq!(generation(TERM), None);
    }

    /// The coordinator's review, item 3: a delayed prompt event must not
    /// clear a draft typed AFTER the Enter it reports.
    ///
    /// The person sends a line, starts the next one, and only then does the
    /// provider's hook about the first arrive. The hook answers the Enter it
    /// belongs to; the new words stay a draft.
    #[test]
    fn a_delayed_prompt_event_does_not_clear_a_newer_draft() {
        const TERM: u32 = 7_704;
        forget_term(TERM);

        typed(TERM);
        entered(TERM);
        // The next line begins before the provider says anything.
        typed(TERM);
        let newer = generation(TERM).expect("the newer hand");

        submitted(TERM);
        assert!(
            holds_a_draft(TERM),
            "a delayed prompt event cleared words typed after the Enter it reported"
        );
        assert_eq!(generation(TERM), Some(newer));

        // The Enter that report answered is spent: a second report with no
        // new Enter behind it clears nothing either.
        submitted(TERM);
        assert!(holds_a_draft(TERM));

        // Their next Enter, reported, is what clears the newer draft.
        entered(TERM);
        submitted(TERM);
        assert!(!holds_a_draft(TERM));
        forget_term(TERM);
    }

    /// A prompt event with no Enter behind it clears nothing. The tracker
    /// does not know which words it took, so it says nothing was taken.
    #[test]
    fn a_prompt_event_with_no_gesture_behind_it_fails_closed() {
        const TERM: u32 = 7_705;
        forget_term(TERM);
        typed(TERM);
        submitted(TERM);
        assert!(
            holds_a_draft(TERM),
            "a report nothing entered for was taken as the draft going in"
        );
        // A delivery's own Enter is a gesture too: the pump reports it, and
        // the provider's word then answers it.
        entered(TERM);
        submitted(TERM);
        assert!(!holds_a_draft(TERM));
        // An Enter at a pane nobody typed into remembers nothing — there is
        // no draft for a report to clear, and none is invented.
        forget_term(TERM);
        entered(TERM);
        assert_eq!(line_of(TERM), (false, None));
        submitted(TERM);
        assert_eq!(line_of(TERM), (false, None));
    }

    /// One pane's hand is not another's.
    #[test]
    fn the_mark_belongs_to_one_pane() {
        const ONE: u32 = 7_702;
        const OTHER: u32 = 7_703;
        forget_term(ONE);
        forget_term(OTHER);

        typed(ONE);
        assert!(holds_a_draft(ONE));
        assert!(!holds_a_draft(OTHER));
        entered(ONE);
        submitted(ONE);
        assert!(!holds_a_draft(ONE));
    }

    /// A window that never forgets a terminal still does not grow forever —
    /// and what it drops to stay bounded is never a standing draft.
    #[test]
    fn the_tracker_is_bounded_and_never_evicts_a_standing_draft() {
        const BASE: u32 = 900_000;
        // Fill the tracker with SETTLED marks, past its bound.
        for term in 0..(TRACKED_PANES as u32 + 8) {
            typed(BASE + term);
            entered(BASE + term);
            submitted(BASE + term);
        }
        let counted = || {
            hands()
                .typed
                .lock()
                .expect("the tracker")
                .keys()
                .filter(|term| **term >= BASE)
                .count()
        };
        assert!(
            counted() <= TRACKED_PANES,
            "the tracker kept {} panes past its bound",
            counted()
        );

        // One pane with a draft standing, then a flood of new hands: every
        // eviction takes a settled mark and the draft is still there.
        const DRAFTING: u32 = BASE + 100_000;
        typed(DRAFTING);
        for term in 0..(TRACKED_PANES as u32 * 2) {
            typed(BASE + 200_000 + term);
            entered(BASE + 200_000 + term);
            submitted(BASE + 200_000 + term);
        }
        assert!(
            holds_a_draft(DRAFTING),
            "the ceiling forgot a pane somebody is still writing on"
        );

        for term in 0..(TRACKED_PANES as u32 + 8) {
            forget_term(BASE + term);
        }
        for term in 0..(TRACKED_PANES as u32 * 2) {
            forget_term(BASE + 200_000 + term);
        }
        forget_term(DRAFTING);
    }

    /// t-21017: a slash command or a picker is a hand and an Enter no prompt
    /// event answers. Walked through the catalog: every agent whose row
    /// reports the prompts it takes settles the mark once it rests past the
    /// grace; every one that does not keeps failing closed.
    #[test]
    fn a_command_or_picker_enter_the_provider_never_reported_settles_the_mark() {
        const TERM: u32 = 7_710;
        let grace = PROMPT_REPORT_GRACE;
        for agent in zerocode_core::ALL_AGENTS {
            forget_term(TERM);
            typed(TERM);
            entered(TERM);
            provider_said(TERM, agent.reports_prompt_submit(), true);
            let sent = Instant::now();
            assert!(
                line_at(TERM, sent).0,
                "{agent:?}: the mark settled inside the grace"
            );
            let later = sent + grace + Duration::from_secs(1);
            assert_eq!(
                line_at(TERM, later).0,
                !agent.reports_prompt_submit(),
                "{agent:?}: the mark after a silent Enter and a rested provider"
            );
        }
        forget_term(TERM);
    }

    /// The fail-closed rest of it: words typed after the Enter, a provider
    /// mid-turn or on a question, and a pane that never reported keep the mark.
    #[test]
    fn the_mark_stands_for_a_half_typed_line_a_busy_provider_and_a_silent_one() {
        const TERM: u32 = 7_711;
        let long_after = Instant::now() + PROMPT_REPORT_GRACE * 4;
        forget_term(TERM);
        typed(TERM);
        entered(TERM);
        typed(TERM);
        provider_said(TERM, true, true);
        assert!(line_at(TERM, long_after).0, "a half-typed line was settled");
        assert!(holds_own_words(TERM));

        forget_term(TERM);
        typed(TERM);
        entered(TERM);
        provider_said(TERM, true, false);
        assert!(line_at(TERM, long_after).0, "a working provider settled it");

        forget_term(TERM);
        typed(TERM);
        entered(TERM);
        assert!(
            line_at(TERM, long_after).0,
            "a provider never heard settled it"
        );
        forget_term(TERM);
    }

    /// A new line typed into a draft — a bare LF, or what an agent's composer
    /// reads as one — is not the Enter that sends it: the words stay the
    /// person's and on the line until a real Enter.
    #[test]
    fn a_new_line_in_a_draft_neither_sends_nor_settles_it() {
        const TERM: u32 = 202_692;
        let long_after = Instant::now() + PROMPT_REPORT_GRACE * 4;
        let write = |bytes: &[u8]| {
            crate::prompt_transaction::human_write(TERM, bytes, || Ok::<(), ()>(())).unwrap()
        };
        for new_line in [b"\n".as_slice(), zerocode_pty::COMPOSER_NEW_LINE] {
            forget_term(TERM);
            provider_said(TERM, true, true);
            assert!(write(b"first"));
            assert!(!write(new_line), "{new_line:?} read as sending their words");
            assert!(holds_own_words(TERM), "{new_line:?} closed over the draft");
            assert!(line_at(TERM, long_after).0, "{new_line:?} settled the line");
        }
        assert!(write(b"\r"), "the Enter sends their words");
        assert!(!holds_own_words(TERM));
        assert!(!line_at(TERM, long_after).0);
        forget_term(TERM);
    }
}
