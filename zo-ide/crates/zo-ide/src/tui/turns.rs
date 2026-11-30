//! A turn's work, folded — the `turns` view of the conversation.
//!
//! The transcript is append-only: a row that reached the terminal's
//! scrollback cannot be taken back. So a turn that should stand as *the
//! person's words · what was done · the answer* has to decide before its rows
//! go in. In the `turns` view the finished tool cells are not committed as
//! they finish. They are kept here — as steps, and as the rows the viewport
//! shows above the working row, one under another as the work goes on — and
//! one cell says them all when something else has to be said: a text long
//! enough to be an answer starts, a note or the person's next words arrive,
//! or the turn ends.
//!
//! ```text
//! ⏺ Worked for 8s · 7 steps                                  ctrl+o to expand
//!   ⎿ Read 3 files · searched 2 patterns
//!     Edited src/parser.rs  +1 -1
//!     Ran cargo test parser  3.0s
//! ```
//!
//! A short text between two tool calls — the model saying what it is about to
//! do — is work too: it is held ([`HELD_ROWS`]) until the next event says
//! which it was. A tool call after it makes it a step's preamble: it stays
//! in the viewport among the steps, quiet, and goes when the fold is said,
//! which does not say it; the turn's end makes it the answer and it is committed
//! under the fold; a text that outgrows the hold is an answer already, and
//! the fold goes in above it. A turn with a long explanation in its middle
//! therefore shows two folds, one on each side of it — nothing is reordered.
//!
//! What a fold leaves out is not lost: the session's transcript keeps every
//! call (`Ctrl+T`), and `ctrl+o` redraws the conversation a row a step.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::ansi::{Color, Line, Span, Style};
use super::palette;
use super::strings;

/// How many rows of a text block are held before it is taken for an answer.
pub const HELD_ROWS: usize = 4;
/// How many rows of the work so far the viewport shows above whatever is
/// live, at least and at most ([`live_room`]). The most counts the blank row
/// that stands between one step's rows and the text that leads into the next.
pub const LIVE_ROWS_MIN: usize = 3;
pub const LIVE_ROWS_MAX: usize = 16;

/// How many rows of the work so far a pane `pane_rows` tall shows: half of
/// it, between [`LIVE_ROWS_MIN`] and [`LIVE_ROWS_MAX`]. The rows become one
/// cell when the turn ends, and a pane full of them would leave with a jump.
#[must_use]
pub fn live_room(pane_rows: usize) -> usize {
    (pane_rows / 2).clamp(LIVE_ROWS_MIN, LIVE_ROWS_MAX)
}
/// How many edited files, passed commands, and failed steps a fold names;
/// the rest are counted.
const NAMED_EDITS: usize = 4;
const NAMED_RUNS: usize = 2;
const NAMED_FAILURES: usize = 4;

/// What a step did, as the fold groups it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Read,
    Search,
    List,
    /// An edit, a created file or a deleted one — `verb` says which.
    Edit,
    Run,
    /// A web fetch — looking around, as a read is: the fold counts the pages
    /// in the row that counts the files read.
    Fetch,
    /// Any other call: a helper spawned, an MCP tool, a plan update.
    Other,
}

/// One finished call.
#[derive(Debug, Clone)]
pub struct Step {
    pub kind: StepKind,
    /// The row's word for it: `Read`, `Edit`, `Run`, a tool's name.
    pub verb: String,
    /// What it was done to: a path, a pattern, a command's first line.
    pub target: String,
    /// Lines added and removed, for an edit that went through.
    pub change: Option<(usize, usize)>,
    pub ok: bool,
    pub declined: bool,
    /// Explicit factual outcome class when derived from a tool `Outcome`.
    pub outcome: Option<super::tools::ToolOutcomeKind>,
    /// Retry-matching key derived from the full tool call when available.
    pub retry_key: Option<super::tools::RetryKey>,
    /// `exit 101`, `failed`, `declined`, `not run`, `interrupted` — a non-ok step's word.
    pub failure: Option<String>,
    /// What a failed step said first: the row under it.
    pub error: Option<String>,
    /// What the step brought back, short — `12 lines`, `1 match`, `3.1 KB` —
    /// for the viewport's row of it. Nothing where zo is not told.
    pub result: Option<String>,
    pub started: Instant,
    pub took: Option<Duration>,
}

impl Step {
    #[must_use]
    pub fn outcome_kind(&self) -> super::tools::ToolOutcomeKind {
        use super::tools::ToolOutcomeKind;
        if let Some(kind) = self.outcome {
            return kind;
        }
        if self.ok {
            ToolOutcomeKind::Succeeded
        } else if self.declined {
            ToolOutcomeKind::NotRun
        } else {
            ToolOutcomeKind::Failed
        }
    }

    #[must_use]
    pub fn effective_retry_key(&self) -> super::tools::RetryKey {
        self.retry_key
            .unwrap_or_else(|| super::tools::RetryKey::from_step_fields(self.kind, &self.verb, &self.target))
    }
}

/// Bounded factual outcome counts across a sequence of steps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StepSummary {
    pub failed: usize,
    pub not_run: usize,
    pub interrupted: usize,
    pub retried: usize,
}

impl StepSummary {
    #[must_use]
    pub const fn has_unresolved(self) -> bool {
        self.failed > 0 || self.not_run > 0 || self.interrupted > 0
    }
}

/// The retry matching behind [`StepSummary`], kept as steps arrive: an open
/// fold adds each finished step once, so the working row reads its counts on
/// every frame without walking — or copying — the steps it already holds.
#[derive(Debug, Clone, Default)]
pub struct StepTally {
    /// Unresolved non-ok steps by retry key and outcome, with their indices.
    open: Vec<(super::tools::RetryKey, super::tools::ToolOutcomeKind, Vec<usize>)>,
    /// Non-ok steps past [`Self::MAX_OPEN`] distinct keys: counted, never resolved.
    overflow: StepSummary,
    steps: usize,
}

impl StepTally {
    const MAX_OPEN: usize = 16;

    /// Add the next step. Returns the indices of the earlier non-ok steps a
    /// matching success recovered (none for any other step).
    pub fn add(&mut self, step: &Step) -> Vec<usize> {
        use super::tools::ToolOutcomeKind;
        let idx = self.steps;
        self.steps += 1;
        let kind = step.outcome_kind();
        let key = step.effective_retry_key();
        let mut recovered = Vec::new();
        match kind {
            ToolOutcomeKind::Succeeded => {
                let mut pos = 0;
                while pos < self.open.len() {
                    if self.open[pos].0 == key {
                        recovered.extend(self.open.swap_remove(pos).2);
                    } else {
                        pos += 1;
                    }
                }
                if !recovered.is_empty() {
                    self.overflow.retried += 1;
                }
            }
            ToolOutcomeKind::Failed | ToolOutcomeKind::NotRun | ToolOutcomeKind::Interrupted => {
                if let Some(entry) = self.open.iter_mut().find(|(k, knd, _)| *k == key && *knd == kind) {
                    entry.2.push(idx);
                } else if self.open.len() < Self::MAX_OPEN {
                    self.open.push((key, kind, vec![idx]));
                } else {
                    match kind {
                        ToolOutcomeKind::Failed => self.overflow.failed += 1,
                        ToolOutcomeKind::NotRun => self.overflow.not_run += 1,
                        ToolOutcomeKind::Interrupted => self.overflow.interrupted += 1,
                        ToolOutcomeKind::Succeeded => {}
                    }
                }
            }
        }
        recovered
    }

    /// The counts of every step added so far.
    #[must_use]
    pub fn summary(&self) -> StepSummary {
        use super::tools::ToolOutcomeKind;
        let mut summary = self.overflow;
        for (_, kind, indices) in &self.open {
            match kind {
                ToolOutcomeKind::Failed => summary.failed += indices.len(),
                ToolOutcomeKind::NotRun => summary.not_run += indices.len(),
                ToolOutcomeKind::Interrupted => summary.interrupted += indices.len(),
                ToolOutcomeKind::Succeeded => {}
            }
        }
        summary
    }
}

/// Summarize `steps` with matching-key retry resolution, returning both the
/// factual counts and a per-step flag indicating whether an earlier non-ok
/// step was later recovered by a matching retry success.
#[must_use]
pub fn summarize_steps(steps: &[Step]) -> (StepSummary, Vec<bool>) {
    let mut tally = StepTally::default();
    let mut recovered = vec![false; steps.len()];
    for step in steps {
        for idx in tally.add(step) {
            recovered[idx] = true;
        }
    }
    (tally.summary(), recovered)
}

/// The work held since the last fold was committed.
#[derive(Debug, Default)]
pub struct TurnFold {
    steps: Vec<Step>,
    /// [`Self::steps`] counted as they arrived ([`Self::summary`]).
    tally: StepTally,
    /// A short text block's rows, not in history yet.
    held: Vec<Line>,
    /// The open text block outgrew the hold: its rows go straight to history.
    passing: bool,
    /// The work since the last fold as the viewport shows it, in the order
    /// it happened: every finished step, and the short texts that led into
    /// them.
    live: Vec<Shown>,
    /// The steps the viewport shows folded already ([`Self::fold_above_a_text`]).
    folded: Option<Folded>,
    /// How far into [`Self::live`] the rows gone above the viewport have let
    /// their kept rows go: a long turn does not hold every row it showed.
    released: Cell<usize>,
}

/// Work the viewport shows as the cell it will be said as.
#[derive(Debug)]
struct Folded {
    /// How many of the fold's steps the cell says.
    steps: usize,
    /// When they folded: the cell's clock stops there.
    at: Instant,
    /// The cell's rows as last drawn, and what they were drawn for: they
    /// change only with the width — and with the theme and the ground a
    /// command's colours are taken from — until the work folds again, and the
    /// viewport draws them every frame and every key (t-137927).
    drawn: RefCell<Option<(DrawnFor, Vec<Line>)>>,
}

/// What a folded cell's rows were drawn for: the width, the theme revision
/// and the ground.
type DrawnFor = (usize, u64, super::ground::Ground);

/// What a step's row was drawn for: the width, its hung mark, the theme
/// revision and the ground.
type RowDrawnFor = (usize, &'static str, u64, super::ground::Ground);

/// A step's row as last drawn, and what for.
pub(super) type KeptRow = RefCell<Option<(RowDrawnFor, Line)>>;

impl Folded {
    /// The cell's rows at `width`, less the gap row every cell opens with.
    fn rows(&self, steps: &[Step], width: usize) -> Vec<Line> {
        let key = (width, super::theme::revision(), super::ground::current());
        let mut drawn = self.drawn.borrow_mut();
        if let Some((_, rows)) = drawn.as_ref().filter(|(at, _)| *at == key) {
            return rows.clone();
        }
        let rows: Vec<Line> = cell(&steps[..self.steps], width, self.at).into_iter().skip(1).collect();
        *drawn = Some((key, rows.clone()));
        rows
    }
}

/// A row of the work so far, as the viewport shows it while the turn runs.
#[derive(Debug, Clone)]
enum Shown {
    /// A finished step, and its row as last drawn ([`kept_step_row`]).
    Step(Step, Box<KeptRow>),
    /// A row of a short text a call followed — what the model said it was
    /// about to do — as it stood, quiet.
    Said(Line),
}

impl TurnFold {
    /// Whether anything waits to be said.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        !self.steps.is_empty() || !self.held.is_empty() || !self.live.is_empty()
    }

    #[must_use]
    pub fn has_steps(&self) -> bool {
        !self.steps.is_empty()
    }

    /// Whether the last shown entry is a step (so a following live step from
    /// an open tool cell hangs with continuation indent rather than opening a
    /// new hung mark).
    #[must_use]
    pub fn ends_hanging(&self) -> bool {
        matches!(self.live.last(), Some(Shown::Step(..)))
    }

    /// Finished calls join the fold.
    pub fn take_steps(&mut self, steps: Vec<Step>) {
        for step in steps {
            self.tally.add(&step);
            self.live.push(Shown::Step(step.clone(), Box::default()));
            self.steps.push(step);
        }
    }

    /// Rows of the open text block. `Some` gives back what must go to history
    /// now — the block outgrew the hold, so it is an answer — and the caller
    /// commits the fold above it first.
    pub fn take_text(&mut self, rows: Vec<Line>) -> Option<Vec<Line>> {
        if self.passing {
            return Some(rows);
        }
        self.held.extend(rows);
        let said = self.held.iter().filter(|row| !row.spans.is_empty()).count();
        if said > HELD_ROWS {
            self.passing = true;
            return Some(std::mem::take(&mut self.held));
        }
        None
    }

    /// The open text block closed.
    pub fn text_closed(&mut self) {
        self.passing = false;
    }

    /// A text's first words are drawn: the work shown above them folds now,
    /// into the cell it will be said as, so the text stands from its first
    /// word on the row the turn says it on. Folded when the text outgrew the
    /// hold, the steps gave their rows back under the answer being read, and
    /// it went up by as many: 15 → 11 on 100×30 (t-136394; the person's
    /// decision of 2026-11-29: the steps fold as the answer starts). What
    /// folds stays folded for the rest of the turn — a text that turns out
    /// to lead into a call keeps its row, and the steps after it stand under
    /// it until the next text folds them in too. With no steps the texts the
    /// viewport shows go, as the fold would not say them.
    pub fn fold_above_a_text(&mut self, now: Instant) {
        if self.live.is_empty() {
            return;
        }
        self.live.clear();
        if !self.steps.is_empty() {
            self.folded = Some(Folded { steps: self.steps.len(), at: now, drawn: RefCell::default() });
        }
    }

    /// Whether the viewport shows the work as its cell: its head row is the
    /// cell's, not the working one ([`working_head_summary`]).
    #[must_use]
    pub fn is_folded(&self) -> bool {
        self.folded.is_some()
    }

    /// A tool call follows the held text: it was the call's preamble. The
    /// fold's cell will not say it, but it stays where it stood, quiet, among
    /// the steps the viewport shows — a row a person was reading does not go
    /// away while the turn runs ("보였다 사라졌다", 2026-11-12). Its blank
    /// rows are left out. Work folded above it stays folded (the coordinator's
    /// choice, m-136446); to unfold it for the call instead, keep `live` in
    /// [`Self::fold_above_a_text`] and clear `folded` here.
    pub fn preamble_joins_the_work(&mut self) {
        let said = std::mem::take(&mut self.held);
        self.live.extend(
            said.into_iter()
                .filter(|row| !row.spans.is_empty())
                .map(|row| Shown::Said(row.patched(Style::new().dim()))),
        );
    }

    /// The held text, for the viewport while it waits.
    #[must_use]
    pub fn held(&self) -> &[Line] {
        &self.held
    }

    /// The fold's cell and the held text, in the order they are said; the
    /// fold is empty afterwards. `now` closes the fold's clock — unless the
    /// viewport shows every step folded already: the cell is said as it
    /// stands there, its clock where it stopped.
    pub fn flush(&mut self, width: usize, now: Instant) -> (Vec<Line>, Vec<Line>) {
        let now = match self.folded.take() {
            Some(folded) if folded.steps == self.steps.len() => folded.at,
            _ => now,
        };
        let cell = cell(&self.steps, width, now);
        self.steps.clear();
        self.tally = StepTally::default();
        self.live.clear();
        (cell, std::mem::take(&mut self.held))
    }

    /// Forget everything — the conversation was swapped or redrawn.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// How many steps the fold holds: the working row counts them
    /// ([`steps_word`]) with the calls still live.
    #[must_use]
    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// Factual outcome summary for the steps held in this fold.
    #[must_use]
    pub fn summary(&self) -> StepSummary {
        self.tally.summary()
    }

    /// The running counts behind [`Self::summary`], for a reader that adds
    /// steps not held yet (the live cell's) without recounting these.
    #[must_use]
    pub fn tally(&self) -> &StepTally {
        &self.tally
    }

    /// How many of the fold's steps remain unresolved failures.
    #[must_use]
    pub fn failures(&self) -> usize {
        self.summary().failed
    }

    /// Whether a blank row stands above the row at `at`: it opens a text that
    /// follows a step, or the folded cell. The text and the steps under it
    /// stay together, and one such group stands apart from the next ("너무
    /// 붙어있어", 2026-11-12).
    fn opens_a_group(&self, at: usize) -> bool {
        matches!(self.live[at], Shown::Said(_))
            && if at == 0 { self.folded.is_some() } else { matches!(self.live[at - 1], Shown::Step(..)) }
    }

    /// The viewport's rows for the work so far, in at most `room` rows: each
    /// finished step under the one before it, dim, hung under the look's mark
    /// — a step that follows a text hangs under that text — and the texts
    /// that led into them, a blank row above each text that follows a step.
    /// Every row stays until the work folds, and the cell it will be said as
    /// stands in their place, what follows under it; when there are more
    /// than `room`, the newest stay and the first row counts the rest. How
    /// many steps there are in all is the working row's to say.
    ///
    /// `width` is the pane's, not the reading width: a step's row is cut, not
    /// wrapped, and a row cut at the prose column on a pane twice as wide
    /// loses half a command to an empty half ("글이 짤리는 현상", 2026-11-12).
    /// The texts were wrapped to the reading width where they were said.
    #[must_use]
    pub fn live_rows(&self, width: usize, room: usize) -> Vec<Line> {
        let glyphs = super::style::glyphs();
        let drawn_for = (super::theme::revision(), super::ground::current());
        // The folded cell, less the gap row every cell opens with: the
        // viewport has one of its own.
        let mut rows: Vec<Line> = self.folded.as_ref().map_or_else(Vec::new, |folded| folded.rows(&self.steps, width));
        let room = room.saturating_sub(rows.len()).max(1);
        // What an entry takes: its row, the blank row above one that opens a
        // group, and the row under a failed step that says why.
        let cost = |at: usize| 1 + usize::from(self.opens_a_group(at)) + usize::from(self.says_why(at));
        let all: usize = (0..self.live.len()).map(cost).sum();
        // The first entry shown: all of them when they fit, else the newest
        // that fit under the row that counts the rest. A step that failed is
        // not counted among the rest: it stays, newest first, within half
        // the room.
        let mut earlier = 0;
        let mut kept: Vec<usize> = Vec::new();
        if all > room {
            let mut pinned: Vec<usize> = Vec::new();
            let mut pinned_cost = 0;
            for at in (0..self.live.len()).rev().filter(|at| self.failed(*at)) {
                if pinned_cost + cost(at) > room / 2 {
                    break;
                }
                pinned_cost += cost(at);
                pinned.push(at);
            }
            let hidden_pins = |from: usize| -> usize { pinned.iter().filter(|at| **at < from).map(|at| cost(*at)).sum() };
            earlier = self.live.len();
            let mut shown = 0;
            while earlier > 0 && 1 + hidden_pins(earlier - 1) + shown + cost(earlier - 1) <= room {
                shown += cost(earlier - 1);
                earlier -= 1;
            }
            kept = pinned.into_iter().filter(|at| *at < earlier).collect();
            kept.sort_unstable();
        }
        // The rows that went above since the last frame let their kept rows
        // go; one that comes back is drawn again.
        for at in self.released.get().min(earlier)..earlier {
            if let Shown::Step(_, drawn) = &self.live[at] {
                if kept.binary_search(&at).is_err() {
                    drawn.borrow_mut().take();
                }
            }
        }
        self.released.set(earlier);
        // Whether the row above is one a step hangs under with no mark of
        // its own: another step, or the count of the rows not shown.
        let mut hangs = false;
        if earlier > kept.len() {
            let counted = vec![Span::dim(glyphs.result_first), Span::dim(strings::earlier_rows(earlier - kept.len()))];
            rows.push(Line::new(counted).truncated(width));
            hangs = true;
        }
        for at in kept.iter().copied().chain(earlier..self.live.len()) {
            match &self.live[at] {
                Shown::Said(row) => {
                    if self.opens_a_group(at) {
                        rows.push(Line::empty());
                    }
                    rows.push(row.clone().truncated(width));
                    hangs = false;
                }
                Shown::Step(step, drawn) => {
                    let lead = if hangs { glyphs.result_rest } else { glyphs.result_first };
                    rows.push(kept_step_row(step, drawn, (width, lead, drawn_for.0, drawn_for.1)));
                    if let Some(why) = why_row(step, width) {
                        rows.push(why);
                    }
                    hangs = true;
                }
            }
        }
        rows
    }

    /// Whether the entry at `at` is a step that failed — one that is not
    /// folded away into the count of earlier rows.
    fn failed(&self, at: usize) -> bool {
        matches!(&self.live[at], Shown::Step(step, _) if !step.ok && !step.declined)
    }

    /// Whether a row under the entry at `at` says why its step failed.
    fn says_why(&self, at: usize) -> bool {
        matches!(&self.live[at], Shown::Step(step, _) if step.error.is_some())
    }
}

/// One live entry from an open `ToolGroup` rendered in the `turns` view.
pub(super) enum LiveEntry {
    /// A finished call's step, and the row it was last drawn as — kept with
    /// the call, which the open cell's entries are made from again each frame.
    Step(Rc<Step>, Rc<KeptRow>),
    Running {
        spinner: Span,
        verb: String,
        target: String,
        /// What the call is done to, as its step will be — a file's name, a
        /// command, an address — which its row draws by.
        kind: StepKind,
        note: Option<String>,
        tail: Vec<Line>,
        /// The row as last drawn: a running call's changes only in its spinner.
        kept: Rc<KeptRow>,
    },
}

impl LiveEntry {
    fn is_failed(&self) -> bool {
        matches!(self, Self::Step(step, _) if !step.ok && !step.declined)
    }

    fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    fn base_cost(&self) -> usize {
        match self {
            Self::Step(step, _) => 1 + usize::from(step.error.is_some()),
            Self::Running { .. } => 1,
        }
    }

    pub(super) fn total_cost(&self) -> usize {
        match self {
            Self::Step(..) => self.base_cost(),
            Self::Running { tail, .. } => 1 + tail.len(),
        }
    }
}

/// Render an open `ToolGroup`'s live entries within an optional row `budget`.
/// When `entries` exceed `budget`, the newest running call header and failed
/// calls (newest first, up to half the budget) stay visible, a floor of live
/// output tail lines is reserved for the newest running command with output,
/// and remaining space goes to the newest calls under a single `… N earlier`
/// count of hidden entries.
pub(super) fn render_live_entries(
    entries: &[LiveEntry],
    width: usize,
    mut hangs: bool,
    budget: Option<usize>,
) -> Vec<Line> {
    let glyphs = super::style::glyphs();
    let total_rows: usize = entries.iter().map(LiveEntry::total_cost).sum();
    let Some(budget) = budget.filter(|budget| total_rows > *budget) else {
        let mut rows = Vec::with_capacity(total_rows);
        for entry in entries {
            push_live_entry(&mut rows, entry, &mut hangs, usize::MAX, width);
        }
        return rows;
    };
    let budget = budget.max(1);
    let (keep, tail_alloc, used, hidden) = select_live_entries(entries, budget);
    let mut rows = Vec::with_capacity(budget);
    if hidden > 0 && used < budget {
        let lead = if hangs { glyphs.result_rest } else { glyphs.result_first };
        rows.push(Line::new(vec![Span::dim(lead), Span::dim(strings::earlier_rows(hidden))]).truncated(width));
        hangs = true;
    }
    for (idx, entry) in entries.iter().enumerate() {
        if keep[idx] {
            push_live_entry(&mut rows, entry, &mut hangs, tail_alloc[idx], width);
        }
    }
    rows
}

fn select_live_entries(entries: &[LiveEntry], budget: usize) -> (Vec<bool>, Vec<usize>, usize, usize) {
    let mut keep = vec![false; entries.len()];
    let mut kept_count = 0usize;
    let mut used = 0usize;

    // 1. Guarantee the newest running call's header row first so an active
    //    spinner/command never disappears even in a 1-row budget.
    if let Some((idx, entry)) = entries.iter().enumerate().rev().find(|(_, entry)| entry.is_running()) {
        let cost = entry.base_cost();
        if cost <= budget {
            keep[idx] = true;
            kept_count += 1;
            used += cost;
        }
    }

    // 2. Pin failed calls (newest first) within half the budget (at least 2
    //    rows when affordable so a 1-step failure + reason fits), stopping at
    //    the first failure that does not fit, as TurnFold::live_rows does.
    let fail_cap = (budget / 2).max(2).min(budget);
    let mut fail_used = 0usize;
    for (idx, entry) in entries.iter().enumerate().rev().filter(|(_, entry)| entry.is_failed()) {
        if keep[idx] {
            continue;
        }
        let cost = entry.base_cost();
        let earlier_row = usize::from(kept_count + 1 < entries.len());
        if fail_used + cost <= fail_cap && used + cost + earlier_row <= budget {
            keep[idx] = true;
            kept_count += 1;
            used += cost;
            fail_used += cost;
        } else {
            break;
        }
    }

    // 3a. Keep any remaining running call headers (newest first).
    for idx in (0..entries.len()).rev() {
        if keep[idx] || !entries[idx].is_running() {
            continue;
        }
        let cost = entries[idx].base_cost();
        let earlier_row = usize::from(kept_count + 1 < entries.len());
        if used + cost + earlier_row <= budget {
            keep[idx] = true;
            kept_count += 1;
            used += cost;
        } else {
            break;
        }
    }

    // 3b. Reserve a floor of live tail lines for the newest kept running
    //     command that actually has output, so finished sibling calls and
    //     queued quiet calls behind it cannot starve its output to zero.
    let tail_reserve = entries
        .iter()
        .enumerate()
        .rev()
        .find_map(|(idx, entry)| match entry {
            LiveEntry::Running { tail, .. } if keep[idx] && !tail.is_empty() => Some(tail.len()),
            _ => None,
        })
        .map_or(0, |tail_len| {
            let avail = budget.saturating_sub(used + usize::from(kept_count < entries.len()));
            if avail == 0 {
                0
            } else {
                tail_len.min((avail / 2).max(1))
            }
        });

    // 3c. Fill remaining budget from newest unkept entries backwards, stopping
    //     at the first entry that does not fit (matching TurnFold::live_rows) so
    //     an older success never jumps ahead of a newer hidden failure.
    for idx in (0..entries.len()).rev() {
        if keep[idx] {
            continue;
        }
        let cost = entries[idx].base_cost();
        let earlier_row = usize::from(kept_count + 1 < entries.len());
        if used + tail_reserve + cost + earlier_row <= budget {
            keep[idx] = true;
            kept_count += 1;
            used += cost;
        } else {
            break;
        }
    }

    let hidden = entries.len() - kept_count;
    let tail_budget = budget.saturating_sub(used + usize::from(hidden > 0));
    let mut tail_alloc = vec![0usize; entries.len()];
    let mut tail_left = tail_budget;
    for (idx, entry) in entries.iter().enumerate().rev() {
        if !keep[idx] {
            continue;
        }
        if let LiveEntry::Running { tail, .. } = entry {
            let take = tail.len().min(tail_left);
            tail_alloc[idx] = take;
            tail_left -= take;
        }
    }
    (keep, tail_alloc, used, hidden)
}

fn push_live_entry(
    rows: &mut Vec<Line>,
    entry: &LiveEntry,
    hangs: &mut bool,
    max_tail: usize,
    width: usize,
) {
    let glyphs = super::style::glyphs();
    match entry {
        LiveEntry::Step(step, drawn) => {
            let lead = if *hangs { glyphs.result_rest } else { glyphs.result_first };
            let key = (width, lead, super::theme::revision(), super::ground::current());
            rows.push(kept_step_row(step, drawn, key));
            if let Some(why) = why_row(step, width) {
                rows.push(why);
            }
            *hangs = true;
        }
        LiveEntry::Running { spinner, verb, target, kind, note, tail, kept } => {
            let key = (width, "", super::theme::revision(), super::ground::current());
            rows.push(kept_running_row(kept, key, spinner, || {
                running_step_row(spinner.clone(), verb, target, *kind, note.as_deref(), width)
            }));
            let take = tail.len().min(max_tail);
            let skip = tail.len() - take;
            rows.extend(tail.iter().skip(skip).cloned());
            *hangs = true;
        }
    }
}

/// A step's row in the viewport: its hung mark, the call as the running row
/// said it, and what it came to.
pub(super) fn step_row(step: &Step, lead: &str, width: usize) -> Line {
    let tail = step_tail(step, true, true);
    call_row(vec![Span::dim(lead)], &step.verb, &step.target, step.kind, Style::new().dim(), tail, width)
}

/// A finished step's row as [`step_row`] draws it, kept with the step: the
/// viewport draws it every frame and every key while the turn runs, and it
/// changes only with what it was drawn for ([`RowDrawnFor`]) — its command
/// coloured once, not once a frame.
fn kept_step_row(step: &Step, drawn: &KeptRow, key: RowDrawnFor) -> Line {
    let mut drawn = drawn.borrow_mut();
    if let Some((_, row)) = drawn.as_ref().filter(|(drawn_for, _)| *drawn_for == key) {
        return row.clone();
    }
    #[cfg(test)]
    STEP_ROWS_DRAWN.with(|drawn| drawn.set(drawn.get() + 1));
    let row = step_row(step, key.1, key.0);
    *drawn = Some((key, row.clone()));
    row
}

/// A running call's row, kept as [`kept_step_row`] keeps a step's: from one
/// frame to the next only its spinner turns, and the spinner stands second on
/// the row ([`running_step_row`]), so a kept row takes this frame's.
fn kept_running_row(kept: &KeptRow, key: RowDrawnFor, spinner: &Span, draw: impl FnOnce() -> Line) -> Line {
    let mut kept = kept.borrow_mut();
    if let Some((_, row)) = kept.as_ref().filter(|(drawn_for, _)| *drawn_for == key) {
        let mut row = row.clone();
        if row.spans.len() > 2 {
            row.spans[1] = spinner.clone();
        }
        return row;
    }
    #[cfg(test)]
    STEP_ROWS_DRAWN.with(|drawn| drawn.set(drawn.get() + 1));
    let row = draw();
    *kept = Some((key, row.clone()));
    row
}

#[cfg(test)]
thread_local! {
    /// How many kept step rows this test's thread has drawn anew.
    static STEP_ROWS_DRAWN: Cell<usize> = const { Cell::new(0) };
}

/// A running call's row in the `turns` viewport: the spinner where a
/// finished step's hung mark stands, and the call as [`step_row`] will say
/// it, at the same column and cut the same way — the row does not move or
/// change its words when the call ends. `note` is what the call says beside
/// its target while it runs (`+2 lines` of a command's script).
pub(super) fn running_step_row(spinner: Span, verb: &str, target: &str, kind: StepKind, note: Option<&str>, width: usize) -> Line {
    let mark = super::style::glyphs().result_first;
    let indent = mark.len() - mark.trim_start().len();
    let lead = vec![Span::raw(" ".repeat(indent)), spinner, Span::raw(" ")];
    let tail = note.map(|note| vec![Span::dim(format!("{RESULT_GAP}{note}"))]).unwrap_or_default();
    call_row(lead, verb, target, kind, Style::new(), tail, width)
}

/// What stands between a call and what it came to, on every row that says
/// both — a step that names a target and one that does not alike.
const RESULT_GAP: &str = "  ";

/// A call's row: `lead`, the call — `Verb(target)`, or the verb alone — and
/// `tail`. The tail is kept before the target is: a target that does not fit
/// gives up its own end (an address its middle) so the result stays on the
/// row. The verb is bold and the target in its kind's colour
/// ([`target_spans`]); the parentheses take `style`.
fn call_row(lead: Vec<Span>, verb: &str, target: &str, kind: StepKind, style: Style, tail: Vec<Span>, width: usize) -> Line {
    let mut spans = lead;
    if target.is_empty() {
        spans.push(Span::bold(verb.to_string()));
        spans.extend(tail);
        return Line::new(spans).truncated(width);
    }
    let opening = super::tools::call_opening(verb);
    let closing = super::tools::call_closing();
    let fixed = spans.iter().chain(tail.iter()).map(Span::width).sum::<usize>()
        + super::ansi::str_width(&opening)
        + super::ansi::str_width(closing);
    let budget = width.saturating_sub(fixed).max(1);
    spans.extend(verb_spans(verb, &opening, style));
    spans.extend(fitted_target(kind, target, budget, style));
    spans.push(Span::new(closing, style));
    spans.extend(tail);
    Line::new(spans).truncated(width)
}

/// A call's opening ([`super::tools::call_opening`]) as spans: the verb bold,
/// what follows it in `style`.
fn verb_spans(verb: &str, opening: &str, style: Style) -> [Span; 2] {
    let rest = opening.strip_prefix(verb).unwrap_or(opening);
    [Span::bold(verb.to_string()), Span::new(rest.to_string(), style)]
}

/// A call's target cut to `budget` columns, in its kind's colour
/// ([`target_spans`]): an address gives up its middle, anything else its end,
/// under the quiet `…` a cut row ends on.
fn fitted_target(kind: StepKind, target: &str, budget: usize, style: Style) -> Vec<Span> {
    if kind == StepKind::Fetch && super::ansi::str_width(target) > budget {
        return vec![Span::new(super::paths::center_truncate_path(target, budget), style)];
    }
    Line::new(target_spans(kind, target, style)).truncated(budget).spans
}

/// What a call is done to, in its kind's colour: a file's name in
/// [`palette::FILE_NAME`], a command as code ([`command_spans`]), anything
/// else in `style` (안 2 「길잡이」).
fn target_spans(kind: StepKind, target: &str, style: Style) -> Vec<Span> {
    match kind {
        StepKind::Read | StepKind::Edit => vec![Span::new(target, Style::new().fg(palette::FILE_NAME))],
        StepKind::Run => command_spans(target).unwrap_or_else(|| vec![Span::new(target, style)]),
        _ => vec![Span::new(target, style)],
    }
}

/// The most commands the `turns` view shows at once: the viewport's rows of
/// work, and the passed and failed runs a fold names.
pub(super) const COMMANDS_SHOWN: usize = LIVE_ROWS_MAX + NAMED_RUNS + NAMED_FAILURES;

/// A command's one row in the code's colours, or `None` where it is not
/// coloured ([`super::highlight::highlight_command_to_lines`], which keeps
/// what it parsed while the command shows).
fn command_spans(command: &str) -> Option<Vec<Span>> {
    super::highlight::highlight_command_to_lines(command)
        .and_then(|lines| lines.into_iter().next())
        .map(|line| line.spans)
}

/// A failed step's call in the fold, in the words its row said while the turn
/// ran — `Run(cat a.txt)`, the verb alone for a call with no target — cutting
/// `target` before `)` and `tail` so the closing paren and `exit N`/`failed`
/// always stay on the row (`avail` is the pane width minus the hung lead).
fn failed_cell_spans(step: &Step, avail: usize, recovered: bool) -> Vec<Span> {
    let tail = step_tail_in(step, false, false, recovered);
    if step.target.is_empty() {
        let mut row = vec![Span::bold(step.verb.clone())];
        row.extend(tail);
        return row;
    }
    let opening = super::tools::call_opening(&step.verb);
    let closing = super::tools::call_closing();
    let fixed = super::ansi::str_width(&opening)
        + super::ansi::str_width(closing)
        + tail.iter().map(Span::width).sum::<usize>();
    let budget = avail.saturating_sub(fixed).max(1);
    let mut row = Vec::from(verb_spans(&step.verb, &opening, Style::new().dim()));
    row.extend(fitted_target(step.kind, &step.target, budget, Style::new()));
    row.push(Span::dim(closing.to_string()));
    row.extend(tail);
    row
}

/// How much deeper than its step the row that says why it failed stands —
/// under the call's words, not beside them, in the viewport as in the fold.
const WHY_INDENT: &str = "  ";

fn why_style(step: &Step, recovered: bool) -> Style {
    use super::tools::ToolOutcomeKind;
    if recovered || step.declined {
        return Style::new().dim();
    }
    if super::style::current().style == super::style::TuiStyle::Marks
        && matches!(step.outcome_kind(), ToolOutcomeKind::NotRun | ToolOutcomeKind::Interrupted)
    {
        return Style::new().fg(palette::NOTICE_WARN).dim();
    }
    Style::new().fg(palette::TOOL_FAIL).dim()
}

/// The row under a failed step: what it said first.
pub(super) fn why_row(step: &Step, width: usize) -> Option<Line> {
    let why = step.error.as_ref()?;
    let glyphs = super::style::glyphs();
    let lead = format!("{}{WHY_INDENT}", glyphs.result_rest);
    Some(Line::new(vec![Span::raw(lead), Span::new(why.clone(), why_style(step, false))]).truncated(width))
}

/// `1 step`, `7 steps` — a fold's count, in its cell and on the working row,
/// and on the line a turn ends on: one word for one thing counted.
#[must_use]
pub fn steps_word(count: usize) -> String {
    counted(count, "step", "steps")
}

/// What follows a step's target on its row: an edit's counts, a command's
/// seconds, a failure's word.
///
/// `per_call` is the viewport's row of one call, which says what the call
/// brought back; the fold's cell sums its steps up and does not.
fn step_tail(step: &Step, quiet: bool, per_call: bool) -> Vec<Span> {
    step_tail_in(step, quiet, per_call, false)
}

fn step_tail_in(step: &Step, quiet: bool, per_call: bool, recovered: bool) -> Vec<Span> {
    let tint = |color: Color| if quiet { Style::new().fg(color).dim() } else { Style::new().fg(color) };
    if !step.ok {
        let base = step.failure.clone().unwrap_or_else(|| strings::TOOL_FAILED_RESULT.to_string());
        if recovered {
            let word = format!("{base} · {}", strings::TOOL_RETRIED_RESULT);
            return vec![Span::raw(RESULT_GAP), Span::dim(word)];
        }
        let style = if step.declined {
            Style::new().dim()
        } else if super::style::current().style == super::style::TuiStyle::Marks
            && matches!(
                step.outcome_kind(),
                super::tools::ToolOutcomeKind::NotRun | super::tools::ToolOutcomeKind::Interrupted
            )
        {
            tint(palette::NOTICE_WARN)
        } else {
            tint(palette::TOOL_FAIL)
        };
        return vec![Span::raw(RESULT_GAP), Span::new(base, style)];
    }
    if let Some((added, removed)) = step.change {
        let count = |color: Color| {
            if super::style::current().style == super::style::TuiStyle::Marks {
                Style::new().fg(color)
            } else {
                tint(color)
            }
        };
        return vec![
            Span::raw(RESULT_GAP),
            Span::new(format!("+{added}"), count(palette::CHANGE_ADDED)),
            Span::raw(" "),
            Span::new(format!("-{removed}"), count(palette::CHANGE_REMOVED)),
        ];
    }
    let mut tail = Vec::new();
    if let Some(result) = step.result.as_ref().filter(|_| per_call) {
        tail.push(Span::dim(format!("{RESULT_GAP}{result}")));
    }
    if let Some(took) = step.took.filter(|took| step.kind == StepKind::Run && took.as_secs() > 0) {
        tail.push(Span::dim(format!("{RESULT_GAP}{:.1}s", took.as_secs_f32())));
    }
    tail
}

/// `1 file`, `3 files`.
fn counted(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

#[cfg(test)]
thread_local! {
    /// How many cells this test's thread has drawn: the folded cell's rows are
    /// drawn once per width, not once per frame.
    static CELLS_DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The committed cell: the gap every cell opens with, the head row, and what
/// the steps came to. Empty when there were no steps.
#[must_use]
pub fn cell(steps: &[Step], width: usize, now: Instant) -> Vec<Line> {
    #[cfg(test)]
    CELLS_DRAWN.with(|drawn| drawn.set(drawn.get() + 1));
    if steps.is_empty() {
        return Vec::new();
    }
    // The head row ends where prose ends: its key rides on that column. The
    // rows under it name a file or a command and are cut, not wrapped — at
    // the pane's edge, so a wide pane does not cut what it has room for.
    let column = super::style::current().reading_width(width);
    let glyphs = super::style::glyphs();
    let avail = width.saturating_sub(super::ansi::str_width(glyphs.result_first));
    let mut body: Vec<Vec<Span>> = Vec::new();
    body.extend(looked_row(steps));
    body.extend(edit_rows(steps));
    body.extend(run_rows(steps, avail));
    body.extend(other_row(steps));
    let (summary, recovered) = summarize_steps(steps);
    // Keep non-ok steps visible in the fold, capping long runs like edits
    // and passed commands while the full list stays behind `ctrl+o`.
    let failed: Vec<(usize, &Step)> = steps.iter().enumerate().filter(|(_, step)| !step.ok).collect();
    if failed.len() > NAMED_FAILURES {
        body.push(vec![Span::new(
            format!("… +{}", counted(failed.len() - NAMED_FAILURES, "earlier failure", "earlier failures")),
            Style::new().fg(palette::TOOL_FAIL).dim(),
        )]);
    }
    for (idx, step) in failed.iter().skip(failed.len().saturating_sub(NAMED_FAILURES)) {
        let was_recovered = recovered[*idx];
        body.push(failed_cell_spans(step, avail, was_recovered));
        if let Some(why) = step.error.as_ref() {
            body.push(vec![Span::raw(WHY_INDENT), Span::new(why.clone(), why_style(step, was_recovered))]);
        }
    }

    let mut out = vec![Line::empty(), Line::new(head_row(steps, summary, column, now)).truncated(column)];
    for (index, mut row) in body.into_iter().enumerate() {
        let lead = if index == 0 { glyphs.result_first } else { glyphs.result_rest };
        row.insert(0, Span::dim(lead));
        out.push(Line::new(row).truncated(width));
    }
    out
}

/// The row the work stands under while the turn runs — `⏺ Working · 3 steps`,
/// with ` · 1 failed` / ` · 1 not run` / ` · 1 retried` once observed: the
/// words and the order of the row the fold's cell opens with when the turn is
/// said ([`cell`]), on the screen row it will be said on, so nothing moves
/// then but the words.
#[must_use]
pub fn working_head_summary(steps: usize, summary: StepSummary, width: usize) -> Line {
    let column = super::style::current().reading_width(width);
    let mark = super::style::glyphs().answer.trim_end();
    Line::new(head_spans(mark, Style::new().dim(), strings::WORKING.to_string(), steps, summary)).truncated(column)
}

/// A head row's words: its mark, what was done, how many steps, and any
/// factual outcome counts (unresolved failures, non-executions, interruptions,
/// and recovered retries).
fn head_spans(mark: &str, style: Style, done: String, steps: usize, summary: StepSummary) -> Vec<Span> {
    let mut head = vec![
        Span::new(mark.to_string(), style),
        Span::raw(" "),
        Span::bold(done),
        Span::dim(format!(" · {}", steps_word(steps))),
    ];
    if summary.failed > 0 {
        head.push(Span::new(format!(" · {} failed", summary.failed), Style::new().fg(palette::TOOL_FAIL)));
    }
    if summary.not_run > 0 {
        head.push(Span::new(
            format!(" · {} {}", summary.not_run, strings::TOOL_NOT_RUN_RESULT),
            Style::new().fg(palette::NOTICE_WARN),
        ));
    }
    if summary.interrupted > 0 {
        head.push(Span::new(
            format!(" · {} {}", summary.interrupted, strings::TOOL_INTERRUPTED_RESULT),
            Style::new().fg(palette::NOTICE_WARN),
        ));
    }
    if summary.retried > 0 {
        head.push(Span::dim(format!(" · {} {}", summary.retried, strings::TOOL_RETRIED_RESULT)));
    }
    head
}

/// The cell's first row: how long the steps took and how many there were,
/// and, where it fits, the key that shows them all.
fn head_row(steps: &[Step], summary: StepSummary, width: usize, now: Instant) -> Vec<Span> {
    let glyph_color = if summary.failed > 0 {
        palette::TOOL_FAIL
    } else if summary.not_run > 0 || summary.interrupted > 0 {
        palette::NOTICE_WARN
    } else {
        palette::TOOL_OK
    };
    let glyph_style = Style::new().fg(glyph_color).bold();
    let seconds = steps
        .iter()
        .map(|step| step.started)
        .min()
        .map_or(0, |began| now.saturating_duration_since(began).as_secs());
    let worked = if seconds > 0 {
        format!("{} {}", strings::WORKED_FOR, super::shimmer::fmt_elapsed_compact(seconds))
    } else {
        strings::WORKED.to_string()
    };
    let mut head = head_spans(super::style::glyphs().tool_done, glyph_style, worked, steps.len(), summary);
    let hint = [Span::bold(strings::KEY_VIEW), Span::dim(strings::TO_EXPAND)];
    let used: usize = head.iter().map(Span::width).sum();
    let hint_width: usize = hint.iter().map(Span::width).sum();
    if used + 2 + hint_width <= width {
        head.push(Span::raw(" ".repeat(width - used - hint_width)));
        head.extend(hint);
    }
    head
}

/// Looking around, in one row: `Read 3 files · searched 2 patterns`, each
/// verb bold.
fn looked_row(steps: &[Step]) -> Option<Vec<Span>> {
    let count = |kind: StepKind| steps.iter().filter(|step| step.ok && step.kind == kind).count();
    let mut row = Vec::new();
    for (kind, word, one, many) in [
        (StepKind::Read, "read", "file", "files"),
        (StepKind::Search, "searched", "pattern", "patterns"),
        (StepKind::List, "listed", "folder", "folders"),
        (StepKind::Fetch, "fetched", "page", "pages"),
    ] {
        let seen = count(kind);
        if seen > 0 {
            if !row.is_empty() {
                row.push(Span::dim(" · "));
            }
            let mut word = word.to_string();
            if let Some(first) = word.get_mut(0..1).filter(|_| row.is_empty()) {
                first.make_ascii_uppercase();
            }
            row.push(Span::bold(word));
            row.push(Span::dim(format!(" {}", counted(seen, one, many))));
        }
    }
    (!row.is_empty()).then_some(row)
}

/// What changed, by file, in the order the files were first touched; the
/// files past [`NAMED_EDITS`] are counted in one row.
fn edit_rows(steps: &[Step]) -> Vec<Vec<Span>> {
    let mut edits: Vec<(String, &str, usize, usize)> = Vec::new();
    for step in steps.iter().filter(|step| step.ok && step.kind == StepKind::Edit) {
        let (added, removed) = step.change.unwrap_or_default();
        match edits.iter_mut().find(|(path, ..)| *path == step.target) {
            Some(edit) => {
                edit.2 += added;
                edit.3 += removed;
            }
            None => edits.push((step.target.clone(), past_tense(&step.verb), added, removed)),
        }
    }
    let mut rows: Vec<Vec<Span>> = edits
        .iter()
        .take(NAMED_EDITS)
        .map(|(path, verb, added, removed)| {
            vec![
                Span::bold(*verb),
                Span::raw(" "),
                Span::new(path.clone(), Style::new().fg(palette::FILE_NAME)),
                Span::raw("  "),
                Span::new(format!("+{added}"), Style::new().fg(palette::CHANGE_ADDED)),
                Span::raw(" "),
                Span::new(format!("-{removed}"), Style::new().fg(palette::CHANGE_REMOVED)),
            ]
        })
        .collect();
    if edits.len() > NAMED_EDITS {
        let rest = &edits[NAMED_EDITS..];
        let (added, removed) = rest.iter().fold((0, 0), |sum, edit| (sum.0 + edit.2, sum.1 + edit.3));
        rows.push(vec![Span::dim(format!(
            "… +{} +{added} -{removed}",
            counted(rest.len(), "more file", "more files")
        ))]);
    }
    rows
}

/// What ran: the newest [`NAMED_RUNS`] that passed, by name, under a count
/// of the ones before them.
fn run_rows(steps: &[Step], avail: usize) -> Vec<Vec<Span>> {
    let runs: Vec<&Step> = steps.iter().filter(|step| step.ok && step.kind == StepKind::Run).collect();
    let mut rows = Vec::new();
    if runs.len() > NAMED_RUNS {
        rows.push(vec![Span::dim(format!(
            "… +{}",
            counted(runs.len() - NAMED_RUNS, "earlier command", "earlier commands")
        ))]);
    }
    for step in runs.iter().skip(runs.len().saturating_sub(NAMED_RUNS)) {
        let tail = step_tail(step, false, false);
        let prefix = format!("{} ", strings::RAN);
        let fixed = super::ansi::str_width(&prefix) + tail.iter().map(Span::width).sum::<usize>();
        let budget = avail.saturating_sub(fixed).max(1);
        let mut row = vec![Span::bold(strings::RAN), Span::raw(" ")];
        row.extend(fitted_target(StepKind::Run, &step.target, budget, Style::new()));
        row.extend(tail);
        rows.push(row);
    }
    rows
}

/// Everything else that went through, counted by its word.
fn other_row(steps: &[Step]) -> Option<Vec<Span>> {
    let mut others: Vec<(&str, usize)> = Vec::new();
    for step in steps.iter().filter(|step| step.ok && step.kind == StepKind::Other) {
        match others.iter_mut().find(|(verb, _)| *verb == step.verb) {
            Some(other) => other.1 += 1,
            None => others.push((step.verb.as_str(), 1)),
        }
    }
    if others.is_empty() {
        return None;
    }
    let text = others
        .iter()
        .map(|(verb, count)| if *count == 1 { (*verb).to_string() } else { format!("{verb} ×{count}") })
        .collect::<Vec<_>>()
        .join(" · ");
    Some(vec![Span::dim(text)])
}

/// A row's verb as the fold says it happened: `Edit` → `Edited`.
fn past_tense(verb: &str) -> &'static str {
    match verb {
        strings::TOOL_CREATE => strings::CREATED,
        strings::TOOL_DELETE => strings::DELETED,
        _ => strings::EDITED,
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{cell, live_room, steps_word, Step, StepKind, TurnFold, CELLS_DRAWN, HELD_ROWS, LIVE_ROWS_MAX, LIVE_ROWS_MIN};
    use crate::tui::ansi::Line;

    fn step(kind: StepKind, verb: &str, target: &str) -> Step {
        Step {
            kind,
            verb: verb.to_string(),
            target: target.to_string(),
            change: None,
            ok: true,
            declined: false,
            outcome: None,
            retry_key: None,
            failure: None,
            error: None,
            result: None,
            started: Instant::now(),
            took: None,
        }
    }

    fn plain(rows: &[Line]) -> Vec<String> {
        rows.iter().map(Line::plain).collect()
    }

    /// The working row reads the fold's counts on every frame. The fold keeps
    /// them as steps arrive, so a frame neither walks nor copies the steps —
    /// and the counts are the ones a recount of every step gives, with the
    /// live cell's steps added on top of a copy of the tally.
    #[test]
    fn the_folds_running_tally_matches_a_recount_of_every_step() {
        use super::{summarize_steps, StepSummary};
        let failed = |kind, verb: &str, target: &str| Step { ok: false, failure: Some("failed".into()), ..step(kind, verb, target) };
        let declined = |kind, verb: &str, target: &str| Step { ok: false, declined: true, ..step(kind, verb, target) };
        let steps = vec![
            failed(StepKind::Run, "Run", "cargo test"),
            step(StepKind::Read, "Read", "a.rs"),
            declined(StepKind::Run, "Run", "rm -rf build"),
            step(StepKind::Run, "Run", "cargo test"),
            failed(StepKind::Read, "Read", "missing.rs"),
        ];
        let mut fold = TurnFold::default();
        for (at, one) in steps.iter().enumerate() {
            fold.take_steps(vec![one.clone()]);
            assert_eq!(fold.summary(), summarize_steps(&steps[..=at]).0, "after step {at}");
        }
        assert_eq!(fold.summary(), StepSummary { failed: 1, not_run: 1, interrupted: 0, retried: 1 });
        assert_eq!(summarize_steps(&steps).1, [true, false, false, false, false]);

        let live = [step(StepKind::Read, "Read", "missing.rs")];
        let mut tally = fold.tally().clone();
        for one in &live {
            tally.add(one);
        }
        let combined: Vec<Step> = steps.iter().chain(&live).cloned().collect();
        assert_eq!(tally.summary(), summarize_steps(&combined).0);
        assert_eq!(fold.summary().failed, 1, "a live step must not move the fold's own counts");

        fold.flush(100, Instant::now());
        assert_eq!(fold.summary(), StepSummary::default());
    }

    /// A fetch is looking around, as a read is: the fold counts the pages
    /// in the row that counts the files read. It stood alone as `Fetch`
    /// beside the plan updates — every fetch zo's models make, since a
    /// fetch through `CapabilityInvoke` is a fetch (v1.1.150). A failed one
    /// keeps its row.
    #[test]
    fn the_fold_counts_fetched_pages_beside_the_files_read() {
        let now = Instant::now();
        let fetch = |target: &str| step(StepKind::Fetch, "Fetch", target);
        let one = plain(&cell(&[step(StepKind::Read, "Read", "a.rs"), fetch("example.com/a")], 100, now));
        assert!(one.iter().any(|row| row.ends_with("Read 1 file · fetched 1 page")), "{one:#?}");
        assert!(!one.iter().any(|row| row.trim_end().ends_with("Fetch")), "{one:#?}");
        let two = plain(&cell(&[fetch("example.com/a"), fetch("example.com/b")], 100, now));
        assert!(two.iter().any(|row| row.ends_with("Fetched 2 pages")), "{two:#?}");
        let mut gone = fetch("example.com/gone");
        gone.ok = false;
        gone.failure = Some("failed".to_string());
        let kept = plain(&cell(&[fetch("example.com/a"), gone], 100, now));
        assert!(kept.iter().any(|row| row.ends_with("Fetched 1 page")), "{kept:#?}");
        assert!(kept.iter().any(|row| row.contains("example.com/gone") && row.contains("failed")), "{kept:#?}");
        let plans = plain(&cell(&[step(StepKind::Other, "Plan", ""), step(StepKind::Other, "Plan", ""), fetch("example.com/a")], 100, now));
        assert!(plans.iter().any(|row| row.ends_with("Plan ×2")), "{plans:#?}");
    }

    #[test]
    fn a_fold_says_what_was_read_changed_and_run() {
        let began = Instant::now();
        let mut steps = vec![
            step(StepKind::Read, "Read", "src/lib.rs"),
            step(StepKind::Read, "Read", "src/parser.rs"),
            step(StepKind::Search, "Search", "break|continue in src"),
            Step { change: Some((1, 1)), ..step(StepKind::Edit, "Edit", "src/parser.rs") },
            Step { took: Some(Duration::from_millis(3_040)), ..step(StepKind::Run, "Run", "cargo test parser") },
        ];
        for step in &mut steps {
            step.started = began;
        }
        let rows = plain(&cell(&steps, 100, began + Duration::from_secs(8)));
        assert_eq!(rows[0], "", "the gap every cell opens with");
        assert!(rows[1].starts_with("✓ Worked for 8s · 5 steps"), "{}", rows[1]);
        assert!(rows[1].ends_with("ctrl+o to expand"), "{}", rows[1]);
        assert_eq!(rows[2], "  └ Read 2 files · searched 1 pattern");
        assert_eq!(rows[3], "    Edited src/parser.rs  +1 -1");
        assert_eq!(rows[4], "    Ran cargo test parser  3.0s");
        assert_eq!(rows.len(), 5);
    }

    #[test]
    fn a_step_that_failed_is_named_and_a_fold_with_no_clock_says_no_seconds() {
        let now = Instant::now();
        let steps = vec![
            Step { started: now, ..step(StepKind::Read, "Read", "a.rs") },
            Step {
                started: now,
                ok: false,
                failure: Some("exit 101".to_string()),
                ..step(StepKind::Run, "Run", "cargo test")
            },
        ];
        let rows = plain(&cell(&steps, 80, now));
        assert!(rows[1].starts_with("✓ Worked · 2 steps"), "a replayed fold has no seconds: {}", rows[1]);
        assert_eq!(rows[2], "  └ Read 1 file");
        assert_eq!(rows[3], "    Run cargo test  exit 101");
        assert!(cell(&[], 80, now).is_empty(), "no steps, no cell");
    }

    #[test]
    fn edits_of_one_file_add_up_and_the_files_past_the_fourth_are_counted() {
        let now = Instant::now();
        let mut steps: Vec<Step> = (0..6)
            .map(|n| Step { change: Some((2, 1)), ..step(StepKind::Edit, "Edit", &format!("src/f{n}.rs")) })
            .collect();
        steps.push(Step { change: Some((5, 0)), ..step(StepKind::Edit, "Edit", "src/f0.rs") });
        let rows = plain(&cell(&steps, 80, now));
        assert_eq!(rows[2], "  └ Edited src/f0.rs  +7 -1");
        assert_eq!(rows[5], "    Edited src/f3.rs  +2 -1");
        assert_eq!(rows[6], "    … +2 more files +4 -2");
    }

    #[test]
    fn a_short_text_is_held_and_a_long_one_passes() {
        let mut fold = TurnFold::default();
        let rows = |count: usize| (0..count).map(|n| Line::from_text(format!("row {n}"))).collect::<Vec<_>>();
        assert!(fold.take_text(rows(HELD_ROWS)).is_none(), "short enough to be a preamble");
        assert_eq!(fold.held().len(), HELD_ROWS);
        fold.text_closed();
        fold.preamble_joins_the_work();
        assert!(fold.held().is_empty(), "a tool call after it: the text is the call's preamble");
        assert_eq!(fold.live_rows(80, LIVE_ROWS_MAX).len(), HELD_ROWS, "and it stays in the viewport");
        let (cell, held) = fold.flush(80, Instant::now());
        assert!(cell.is_empty() && held.is_empty(), "the fold does not say it");
        assert!(!fold.is_pending());

        assert!(fold.take_text(rows(2)).is_none());
        let out = fold.take_text(rows(HELD_ROWS)).expect("it outgrew the hold");
        assert_eq!(out.len(), HELD_ROWS + 2, "everything held comes out, in order");
        assert_eq!(fold.take_text(rows(1)).map(|rows| rows.len()), Some(1), "and the rest passes");
        fold.text_closed();
        assert!(fold.take_text(rows(1)).is_none(), "the next block is held again");
    }

    /// Every finished step stays in the viewport, one under another, while
    /// there is room; past it the newest stay and the first row counts the
    /// rest. It showed the newest three and dropped the fourth's first — a
    /// row that had been on screen went away ("보였다 사라졌다", 2026-11-12).
    #[test]
    fn the_viewport_stacks_every_step_and_counts_the_ones_it_has_no_room_for() {
        let mut fold = TurnFold::default();
        assert!(fold.live_rows(80, LIVE_ROWS_MAX).is_empty() && fold.step_count() == 0);
        fold.take_steps((0..5).map(|n| step(StepKind::Read, "Read", &format!("f{n}.rs"))).collect());
        let rows = plain(&fold.live_rows(80, LIVE_ROWS_MAX));
        assert_eq!(rows, ["  └ Read f0.rs", "    Read f1.rs", "    Read f2.rs", "    Read f3.rs", "    Read f4.rs"]);
        // A sixth step adds a row under the fifth and takes none away.
        fold.take_steps(vec![step(StepKind::Run, "Ran", "cargo test")]);
        let grown = plain(&fold.live_rows(80, LIVE_ROWS_MAX));
        assert_eq!(grown[..5], rows[..]);
        assert_eq!(grown[5], "    Ran cargo test");
        // In three rows: the count of the four not shown, then the newest two.
        assert_eq!(
            plain(&fold.live_rows(80, 3)),
            ["  └ … 4 earlier", "    Read f4.rs", "    Ran cargo test"]
        );
        assert_eq!(fold.step_count(), 6);
        assert_eq!((steps_word(1), steps_word(5)), ("1 step".to_string(), "5 steps".to_string()));
        let (cell, held) = fold.flush(80, Instant::now());
        assert!(cell[1].plain().contains("6 steps") && held.is_empty());
        assert!(fold.live_rows(80, LIVE_ROWS_MAX).is_empty() && !fold.is_pending());
    }

    /// A short text a call followed stays where it stood, quiet, and the
    /// steps after it hang under it; its blank rows are left out, and the
    /// fold's cell does not say it. A text that follows a step opens the next
    /// group: one blank row stands above it, and none between a text and the
    /// steps under it.
    #[test]
    fn a_preamble_stays_among_the_steps_it_led_into() {
        let mut fold = TurnFold::default();
        let said = |fold: &mut TurnFold, words: &str| {
            let rows = vec![Line::empty(), Line::from_text(format!("• {words}"))];
            assert!(fold.take_text(rows).is_none(), "a short text is held");
            fold.text_closed();
            fold.preamble_joins_the_work();
        };
        said(&mut fold, "I will read the parser first.");
        assert!(fold.is_pending(), "a preamble before any step is shown already");
        fold.take_steps(vec![step(StepKind::Read, "Read", "src/parser.rs"), step(StepKind::Run, "Ran", "cargo test")]);
        said(&mut fold, "Now the fix.");
        fold.take_steps(vec![step(StepKind::Edit, "Edit", "src/parser.rs")]);
        let rows = fold.live_rows(80, LIVE_ROWS_MAX);
        assert_eq!(
            plain(&rows),
            [
                "• I will read the parser first.",
                "  └ Read src/parser.rs",
                "    Ran cargo test",
                "",
                "• Now the fix.",
                "  └ Edit src/parser.rs",
            ]
        );
        assert!(rows[0].spans.iter().all(|span| span.style.dim), "a preamble is quiet once its call began");
        // The blank row is counted with the row it stands above: in four
        // rows the newest group stays whole under the count of the three
        // rows not shown, and no blank row is left hanging at the top.
        assert_eq!(
            plain(&fold.live_rows(80, 4)),
            ["  └ … 3 earlier", "", "• Now the fix.", "  └ Edit src/parser.rs"]
        );
        // With no room for the group's blank row and its text, the step alone.
        assert_eq!(plain(&fold.live_rows(80, 3)), ["  └ … 4 earlier", "    Edit src/parser.rs"]);
        let (cell, held) = fold.flush(80, Instant::now());
        assert!(held.is_empty());
        assert!(!plain(&cell).iter().any(|row| row.contains("the fix") || row.contains("parser first")), "{cell:#?}");
    }

    /// A text's first words fold the work above them: the viewport shows the
    /// cell the work will be said as. A text that then leads into a call
    /// stays under it, a gap row above it, and the steps after it hang under
    /// it until the next text folds them in too — one cell, said as it
    /// stood, its clock stopped where it folded (t-136394).
    #[test]
    fn a_text_folds_the_work_above_it_and_what_folds_stays_folded() {
        let began = Instant::now();
        let at = |seconds: u64| began + Duration::from_secs(seconds);
        let started = |kind: StepKind, verb: &str, target: &str| Step { started: began, ..step(kind, verb, target) };
        let mut fold = TurnFold::default();
        fold.take_steps(vec![started(StepKind::Read, "Read", "dates.py"), started(StepKind::Read, "Read", "test_dates.py")]);
        fold.fold_above_a_text(at(2));
        let first = plain(&cell(&fold.steps, 80, at(2)));
        assert!(first[1].contains("Worked for 2s · 2 steps") && first[2].contains("Read 2 files"), "{first:?}");
        assert_eq!(plain(&fold.live_rows(80, LIVE_ROWS_MAX)), first[1..], "the cell, less its gap row");
        assert!(fold.take_text(vec![Line::empty(), Line::from_text("• I will add the rule.")]).is_none());
        fold.text_closed();
        fold.preamble_joins_the_work();
        fold.take_steps(vec![started(StepKind::Edit, "Edit", "dates.py")]);
        let rows = plain(&fold.live_rows(80, LIVE_ROWS_MAX));
        assert_eq!(rows[..first.len() - 1], first[1..], "{rows:?}");
        assert_eq!(rows[first.len() - 1..], ["", "• I will add the rule.", "  └ Edit dates.py"], "{rows:?}");
        fold.fold_above_a_text(at(5));
        let rows = plain(&fold.live_rows(80, LIVE_ROWS_MAX));
        assert!(rows[0].contains("Worked for 5s · 3 steps"), "{rows:?}");
        assert!(!rows.iter().any(|row| row.contains("add the rule")), "the text folded in with the work: {rows:?}");
        let (said, held) = fold.flush(80, at(9));
        assert_eq!(plain(&said)[1..], rows[..], "said as it stood, its clock where it stopped");
        assert!(held.is_empty() && !fold.is_pending() && !fold.is_folded());
    }

    /// A finished step's row is kept (t-138227): one key draws it once, and a
    /// change of any of the key's four parts — the width, the hung mark, the
    /// theme revision, the ground — once more; the viewport and an open
    /// cell's ended call draw it once for many frames; a row gone above the
    /// viewport lets it go and is drawn again when it comes back.
    #[test]
    fn a_kept_step_row_is_drawn_once_per_key_and_let_go_above_the_viewport() {
        use super::{kept_step_row, render_live_entries, KeptRow, Shown, STEP_ROWS_DRAWN};
        use crate::tui::ground::Ground;
        use crate::tui::tools::{Outcome, ToolCall, ToolGroup, ToolKind};
        let drawn = || STEP_ROWS_DRAWN.with(std::cell::Cell::get);
        let run = step(StepKind::Run, "Run", "cargo test");
        let row = KeptRow::default();
        let key = (80, "  ⎿ ", 1u64, Ground::Unknown);
        let before = drawn();
        let first = kept_step_row(&run, &row, key);
        for _ in 0..5 {
            assert_eq!(kept_step_row(&run, &row, key), first);
        }
        assert_eq!(drawn() - before, 1, "one row for six frames");
        let parts = [
            (81, key.1, key.2, key.3),
            (81, "    ", key.2, key.3),
            (81, "    ", 2, key.3),
            (81, "    ", 2, Ground::Lightness { light: true }),
        ];
        for (part, changed) in parts.into_iter().enumerate() {
            let at = drawn();
            let _ = kept_step_row(&run, &row, changed);
            let _ = kept_step_row(&run, &row, changed);
            assert_eq!(drawn() - at, 1, "part {part} of the key draws it again, once");
        }

        let mut fold = TurnFold::default();
        fold.take_steps(vec![run.clone()]);
        let at = drawn();
        for _ in 0..5 {
            let _ = fold.live_rows(80, LIVE_ROWS_MAX);
        }
        assert_eq!(drawn() - at, 1, "the viewport's step, once for five frames");

        let done = Outcome { ok: true, declined: false, not_run: false, output: String::new(), stderr: String::new(), change: None, exit_code: None };
        let command = |id: &str, text: &str| ToolCall::new(id.to_string(), ToolKind::Command { command: text.to_string(), background: false });
        let mut group = ToolGroup::new(command("a", "cargo test"));
        assert!(group.complete("a", done));
        group.push(command("b", "sleep 9"));
        let at = drawn();
        for _ in 0..5 {
            let entries = group.turns_live_entries(80, Duration::ZERO);
            let _ = render_live_entries(&entries, 80, false, None);
        }
        assert_eq!(drawn() - at, 2, "an open cell's ended call and its running one, once each for five frames");
        let spinner = |elapsed: u64| {
            let entries = group.turns_live_entries(80, Duration::from_millis(elapsed));
            let rows = render_live_entries(&entries, 80, false, None);
            let running = rows.iter().find(|row| row.plain().contains("sleep 9")).expect("the running row").clone();
            (running.spans[1].text.clone(), running.plain().replacen(&running.spans[1].text, "", 1))
        };
        // Past the call's own age, so the spinner's frame is the elapsed time's.
        let (early, early_rest) = spinner(1_000);
        let (later, later_rest) = spinner(1_080);
        assert!(early != later && early_rest == later_rest, "the kept running row turns its spinner: {early:?} {later:?}");

        // A second result for the ended call lets its kept rows go: frames that
        // change nothing draw nothing, and after the result arrives again that
        // call's row is drawn once more (review delta7 F1).
        let frames = |group: &ToolGroup| {
            for _ in 0..3 {
                let entries = group.turns_live_entries(80, Duration::ZERO);
                let _ = render_live_entries(&entries, 80, false, None);
            }
        };
        frames(&group);
        let at = drawn();
        frames(&group);
        assert_eq!(drawn() - at, 0, "kept rows draw nothing for frames that change nothing");
        let failed = Outcome { ok: false, declined: false, not_run: false, output: "boom".to_string(), stderr: String::new(), change: None, exit_code: Some(1) };
        assert!(group.complete("a", failed));
        let at = drawn();
        frames(&group);
        assert_eq!(drawn() - at, 1, "a result that arrives again draws the ended call's row again, once");

        // Above the viewport: let go; back in it: drawn again.
        let kept = |fold: &TurnFold, at: usize| matches!(&fold.live[at], Shown::Step(_, row) if row.borrow().is_some());
        let mut long = TurnFold::default();
        long.take_steps((0..3).map(|n| step(StepKind::Read, "Read", &format!("f{n}.rs"))).collect());
        let _ = long.live_rows(80, LIVE_ROWS_MAX);
        assert!(kept(&long, 0), "a shown step keeps its row");
        long.take_steps((3..40).map(|n| step(StepKind::Read, "Read", &format!("f{n}.rs"))).collect());
        let _ = long.live_rows(80, LIVE_ROWS_MAX);
        assert!(!kept(&long, 0) && kept(&long, 39), "the first went above and let its row go");
        let at = drawn();
        let all = long.live_rows(80, 100);
        assert!(all.iter().any(|row| row.plain().contains("f0.rs")) && kept(&long, 0), "it came back");
        assert!(drawn() - at >= 1, "drawn again");
    }

    /// The folded cell is drawn once per width, not once per frame: the
    /// viewport asks for it on every tick and every key (t-137927). A new
    /// width or a new fold draws it again, and `flush` · `clear` leave none.
    #[test]
    fn the_folded_cell_is_drawn_once_per_width_and_fold() {
        let drawn = || CELLS_DRAWN.with(std::cell::Cell::get);
        let began = Instant::now();
        let mut fold = TurnFold::default();
        fold.take_steps((0..12).map(|n| step(StepKind::Read, "Read", &format!("f{n}.rs"))).collect());
        fold.fold_above_a_text(began);
        let before = drawn();
        let first = plain(&fold.live_rows(80, LIVE_ROWS_MAX));
        for _ in 0..5 {
            assert_eq!(plain(&fold.live_rows(80, LIVE_ROWS_MAX)), first);
        }
        assert_eq!(drawn() - before, 1, "one cell for six frames at one width");
        let wide = plain(&fold.live_rows(120, LIVE_ROWS_MAX));
        assert_eq!(drawn() - before, 2, "a new width draws it again");
        assert_eq!(wide, plain(&cell(&fold.steps, 120, began))[1..]);
        assert_eq!(drawn() - before, 3);
        fold.take_steps(vec![step(StepKind::Edit, "Edit", "f0.rs")]);
        fold.fold_above_a_text(began);
        let refolded = plain(&fold.live_rows(120, LIVE_ROWS_MAX));
        assert_eq!(drawn() - before, 4, "a new fold draws it again");
        assert!(refolded.iter().any(|row| row.contains("f0.rs")) && refolded != wide, "{refolded:?}");
        let _ = fold.flush(120, began);
        assert!(!fold.is_folded() && fold.live_rows(120, LIVE_ROWS_MAX).is_empty(), "flush leaves no cell");
        fold.take_steps(vec![step(StepKind::Read, "Read", "g.rs")]);
        fold.fold_above_a_text(began);
        fold.clear();
        assert!(!fold.is_folded() && fold.live_rows(80, LIVE_ROWS_MAX).is_empty(), "clear leaves no cell");
    }

    /// A step's row is cut at the pane's edge, not at the prose column: on a
    /// pane 200 wide a command of 150 columns is shown whole, and one wider
    /// than the pane is cut there. The fold's cell names its commands the
    /// same way under a head row that keeps to the column ("글이 짤리는
    /// 현상", 2026-11-12 — rows cut at 100 on a pane with 200).
    #[test]
    fn a_steps_row_is_cut_at_the_panes_edge() {
        let command = format!("git -C /Users/dev/app show HEAD:{}", "crates/app/src/session/".repeat(5));
        assert!(command.chars().count() > 120 && command.chars().count() < 180, "{}", command.len());
        let mut fold = TurnFold::default();
        fold.take_steps(vec![Step {
            took: Some(Duration::from_millis(2_600)),
            ..step(StepKind::Run, "Run", &command)
        }]);
        let wide = plain(&fold.live_rows(200, LIVE_ROWS_MAX));
        assert_eq!(wide, [format!("  └ Run {command}  2.6s")]);
        let narrow = plain(&fold.live_rows(60, LIVE_ROWS_MAX));
        // The seconds stay on the row: the command gives up its own end.
        assert!(narrow[0].ends_with("…  2.6s") && narrow[0].chars().count() == 60, "{narrow:?}");
        let (cell, _) = fold.flush(200, Instant::now());
        assert!(plain(&cell).iter().any(|row| row.contains(&command)), "{cell:#?}");
    }

    #[test]
    fn the_viewport_gives_the_work_half_the_pane_within_its_bounds() {
        assert_eq!(live_room(4), LIVE_ROWS_MIN);
        assert_eq!(live_room(16), 8);
        assert_eq!(live_room(60), LIVE_ROWS_MAX);
    }

    #[test]
    fn render_live_entries_keeps_running_command_row_and_trims_oldest_tail_first() {
        use super::{render_live_entries, LiveEntry};
        use crate::tui::ansi::Span;
        let running = LiveEntry::Running {
            kept: std::rc::Rc::default(),
            spinner: Span::raw("⠋"),
            verb: "Run".to_string(),
            target: "cargo test".to_string(),
            kind: StepKind::Run,
            note: None,
            tail: ["t1", "t2", "t3", "t4"]
                .into_iter()
                .map(|line| Line::from_text(format!("    │ {line}")))
                .collect(),
        };
        let rows_4 = plain(&render_live_entries(&[running], 98, false, Some(4)));
        assert_eq!(rows_4.len(), 4, "{rows_4:#?}");
        assert!(rows_4[0].contains("Run cargo test"), "{rows_4:#?}");
        assert!(rows_4[1].ends_with("│ t2") && rows_4[3].ends_with("│ t4"), "{rows_4:#?}");

        let running_1 = LiveEntry::Running {
            kept: std::rc::Rc::default(),
            spinner: Span::raw("⠋"),
            verb: "Run".to_string(),
            target: "cargo test".to_string(),
            kind: StepKind::Run,
            note: None,
            tail: ["t1", "t2", "t3", "t4"]
                .into_iter()
                .map(|line| Line::from_text(format!("    │ {line}")))
                .collect(),
        };
        let rows_1 = plain(&render_live_entries(&[running_1], 98, false, Some(1)));
        assert_eq!(rows_1.len(), 1, "{rows_1:#?}");
        assert!(rows_1[0].contains("Run cargo test"), "{rows_1:#?}");
    }

    #[test]
    fn render_live_entries_reserves_command_tail_before_older_finished_siblings() {
        use super::{render_live_entries, LiveEntry};
        use crate::tui::ansi::Span;
        let mut entries: Vec<LiveEntry> = (0..6)
            .map(|i| LiveEntry::Step(std::rc::Rc::new(step(StepKind::Read, "Read", &format!("src/f{i}.rs"))), std::rc::Rc::default()))
            .collect();
        entries.push(LiveEntry::Running {
            kept: std::rc::Rc::default(),
            spinner: Span::raw("⠋"),
            verb: "Run".to_string(),
            target: "cargo test".to_string(),
            kind: StepKind::Run,
            note: None,
            tail: ["t1", "t2", "t3", "t4"]
                .into_iter()
                .map(|line| Line::from_text(format!("    │ {line}")))
                .collect(),
        });
        let rows = plain(&render_live_entries(&entries, 98, false, Some(7)));
        assert_eq!(rows.len(), 7, "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("Run cargo test")), "{rows:#?}");
        assert!(rows.iter().any(|row| row.ends_with("│ t4")), "newest tail line starved by finished reads: {rows:#?}");
    }

    #[test]
    fn render_live_entries_stops_backfill_at_first_unfit_entry_to_preserve_recency() {
        use super::{render_live_entries, LiveEntry};
        use crate::tui::ansi::Span;
        let fail = |target: &str| {
            let mut s = step(StepKind::Read, "Read", target);
            s.ok = false;
            s.error = Some("No such file".to_string());
            LiveEntry::Step(std::rc::Rc::new(s), std::rc::Rc::default())
        };
        let running = |target: &str| LiveEntry::Running {
            kept: std::rc::Rc::default(),
            spinner: Span::raw("⠋"),
            verb: "Read".to_string(),
            target: target.to_string(),
            kind: StepKind::Read,
            note: None,
            tail: Vec::new(),
        };
        let entries = vec![
            LiveEntry::Step(std::rc::Rc::new(step(StepKind::Read, "Read", "old_ok.rs")), std::rc::Rc::default()),
            fail("newer_fail.rs"),
            fail("kept_fail_1.rs"),
            fail("kept_fail_2.rs"),
            running("r1.rs"),
            running("r2.rs"),
            running("r3.rs"),
            running("r4.rs"),
        ];
        let rows = plain(&render_live_entries(&entries, 98, false, Some(10)));
        assert!(rows.len() <= 10, "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("2 earlier")), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("kept_fail_1.rs")), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("kept_fail_2.rs")), "{rows:#?}");
        assert!(
            !rows.iter().any(|row| row.contains("old_ok.rs")),
            "older ok step must not jump ahead of newer hidden failure: {rows:#?}"
        );
    }

    #[test]
    fn render_live_entries_reserves_tail_even_when_quiet_call_is_queued_behind_command() {
        use super::{render_live_entries, LiveEntry};
        use crate::tui::ansi::Span;
        let mut entries: Vec<LiveEntry> = (0..5)
            .map(|i| LiveEntry::Step(std::rc::Rc::new(step(StepKind::Read, "Read", &format!("src/f{i}.rs"))), std::rc::Rc::default()))
            .collect();
        entries.push(LiveEntry::Running {
            kept: std::rc::Rc::default(),
            spinner: Span::raw("⠋"),
            verb: "Run".to_string(),
            target: "cargo test".to_string(),
            kind: StepKind::Run,
            note: None,
            tail: ["t1", "t2", "t3", "t4"]
                .into_iter()
                .map(|line| Line::from_text(format!("    │ {line}")))
                .collect(),
        });
        entries.push(LiveEntry::Running {
            kept: std::rc::Rc::default(),
            spinner: Span::raw("⠋"),
            verb: "Run".to_string(),
            target: "git status".to_string(),
            kind: StepKind::Run,
            note: None,
            tail: Vec::new(),
        });
        let rows = plain(&render_live_entries(&entries, 98, false, Some(7)));
        assert_eq!(rows.len(), 7, "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("Run cargo test")), "{rows:#?}");
        assert!(rows.iter().any(|row| row.contains("Run git status")), "{rows:#?}");
        assert!(
            rows.iter().any(|row| row.ends_with("│ t4")),
            "quiet queued call behind command must not starve command tail: {rows:#?}"
        );
    }
}
