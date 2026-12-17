//! Every Jev seat's ledger, counted and put in one answer — `zo jev summary
//! --json` (docs/design/jev-settings-20260917.md §5).
//!
//! One reader, because the numbers have three audiences and they must agree:
//! the person who runs the command, the auto judge that promotes a seat on
//! them (§4), and the settings screen, which asks zo rather than counting for
//! itself (the window↔zo exec boundary). `tools/decision_shadow_summary.py`
//! read one seat of the seven and is replaced by this.
//!
//! A seat's ledger is found by its name and not by a road written here: the
//! seats zo owns append under the project's state directory, the seats the
//! window owns append under the Jev requests directory in the settings home,
//! and a reader that knew which was which would carry a second copy of a fact
//! the table already holds. Both roots are asked for the file the table names.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;
use zerocode_core::jev::count::{self, REQUESTS_DIR};
use zerocode_core::jev::custom::{quiet, store, AskWhen};
use zerocode_core::jev::promote::{self, Stand, Verdict};
use zerocode_core::jev::recent::{self, Decision};
use zerocode_core::jev::summary::{self, Tally};
use zerocode_core::jev::threshold::{self, AtLine, Calibrated};
use zerocode_core::jev::{CUSTOM_DECISIONS, JEV_USES, JevMode, JevUse};

/// What a reader of this report needs from the table's own counter, re-said
/// here so a caller does not have to take a dependency on the shared core to
/// read an answer this crate already built.
pub use zerocode_core::jev::promote::Agreement as SeatAgreement;
pub use zerocode_core::jev::recent::Decision as SeatDecision;
pub use zerocode_core::jev::summary::{
    JUDGED_EVERY_ROWS, Tally as SeatTally, asked_something, failures_in_a_row, summarize_last,
};
/// Why a seat rests and until when, as the door reads it (t-58193).
pub use super::jev_gate::{RestCause, Resting};

use super::shadow_ledger::shadow_ledger_dir;

/// How many days the wider window looks back (§5: "오늘/7일").
///
/// A week rather than a month because a seat's answer rate is a statement
/// about the model and the prompt as they are now, and both move faster than
/// a month: a window that outlives its subject reports an average of two
/// different things.
pub const WINDOW_DAYS: i64 = 7;

const MS_PER_DAY: i64 = 24 * 60 * 60 * 1000;

/// One local day of a seat's rows, for the trend the dashboard draws beside
/// the week (docs/design/jev-dashboard-and-perfection-20260921.md §2 (c)):
/// the same counter as the week, over the rows whose `at` fell in the day.
#[derive(Debug, Clone, PartialEq)]
pub struct DayTally {
    /// Midnight the day began at, in the person's own zone.
    pub start_ms: i64,
    pub tally: Tally,
    /// The comparisons the seat's rows carried that day — the marks its own
    /// writer left, counted the way the judge counts them.
    pub agreement: promote::Agreement,
    /// Why that day's rows that compared nothing say so, word by word
    /// ([`summary::not_compared_words`], t-9556).
    pub not_compared_by: BTreeMap<String, usize>,
}

/// One seat, counted.
#[derive(Debug, Clone, PartialEq)]
pub struct SeatReport {
    pub id: &'static str,
    pub setting: &'static str,
    pub mode: JevMode,
    /// The ledger file the table names for this seat.
    pub ledger: &'static str,
    /// Where it was found, when it exists. A seat that has never been asked
    /// has no file, which is not an error and not a zero answer rate.
    pub found: Option<PathBuf>,
    /// Today's and the week's rows of the seat's current series — the rows
    /// asked under the words the seat asks now ([`promote::on_the_newest_version`],
    /// t-6877), which is what the judge reads; a rubric that moved on starts
    /// the card again as it starts the judge.
    pub today: Tally,
    pub week: Tally,
    /// The time of the earliest row of the seat's current series the week
    /// counted (t-60961) — later than the week's start where the ledger began
    /// inside it, as a judgment server's new port begins one. `None` when the
    /// week counted no row.
    pub counted_since_ms: Option<i64>,
    /// What the week's billed input tokens cost, when the price table names
    /// the judgment's model — every row's, whatever words asked it.
    pub cost_usd: Option<f64>,
    /// The model the seat asks for — the person's pin (`smart.jevModel`) or
    /// the vendor's alias (t-6187). The same for every seat, and on every
    /// seat's line because it is the other half of what the line says: which
    /// id was asked, and which version answered.
    pub asked_model: String,
    /// The version the newest request that names one was answered by
    /// ([`promote::on_the_newest_version`]) — `None` for a seat whose rows
    /// name no version, which is every row written before versions were.
    pub model: Option<String>,
    /// The version the seat's rows were cut away from at the last change of
    /// version, when there was one.
    pub cut: Option<String>,
    /// The share the seat's answers must bound above before `auto` may rise
    /// (§4), in parts per thousand — `None` for a seat that never rises.
    pub rise_floor_permille: Option<u16>,
    /// Whether the judged window's lower bound clears that line. `None` when
    /// the seat never rises or the window is empty.
    pub clears_rise_floor: Option<bool>,
    /// The window the judge read — the last requests the seat's floor can be
    /// cleared on — with how often the judgment agreed with the reader it
    /// would replace over it. `None` for a seat that never rises. It is not
    /// the week: the week is a clock and the window is a count, and the
    /// numbers a seat is promoted on are these.
    pub judged: Option<promote::Judged>,
    /// How often, over the week, a row of this seat said its judgment agreed
    /// with what then happened — every row that carries the seat's `agreed`
    /// mark ([`summary::agreement_since`]), whether the seat rises or not.
    /// The judged window's agreement above is the number a seat is promoted
    /// on; this one is the number a seat that never rises (recall) still
    /// earns, and the one a week's trend is read from (t-5806).
    pub agreement_week: promote::Agreement,
    /// Why the week's rows that compared nothing say so, word by word
    /// ([`summary::not_compared_words`], t-9556) — `agreement_week`'s
    /// `not_compared`, told apart.
    pub not_compared_week: BTreeMap<String, usize>,
    /// The week's requests of the current series, by who asked them
    /// ([`summary::askers_since`], t-10916): zo, or the agent of a window
    /// pane — a seat several programs ask keeps each one's share.
    pub askers_week: BTreeMap<String, usize>,
    /// The requests the judgment's cadence counts: every one the newest
    /// answering version was asked ([`promote::asked_toward_judgment`]).
    pub asked_toward_judgment: usize,
    /// The cheapest reader the seat is held against, as the table names it
    /// ([`zerocode_core::jev::Baseline::kind`], t-6342).
    pub baseline: &'static str,
    /// How many disagreeing marks the table asks the seat's record to hold.
    pub negatives_wanted: Option<usize>,
    /// Where the seat stands, read back from its own transitions under the
    /// words it asks now ([`promote::standing`]).
    pub stand: Stand,
    /// Whether the seat acts right now: its mode, and for `auto` its standing.
    pub applies: bool,
    /// Why the seat rests now and until when, as the door for the project
    /// reads it ([`with_rests`], t-58193): `None` while it may ask, and in a
    /// report no project's door was asked for.
    pub resting: Option<Resting>,
    /// Today and the [`WINDOW_DAYS`]` - 1` days before it, oldest first.
    pub days: Vec<DayTally>,
    /// The last requests, newest first — as many as the caller asked for
    /// ([`report_with_recent`]); none for a caller that wants the numbers.
    pub recent: Vec<Decision>,
    /// What the seat's graded answers say of its act line, beside the line
    /// the product reads for it now (t-9468) — `None` for a seat that never
    /// rises or names no bands.
    pub calibration: Option<SeatCalibration>,
}

/// A seat's graded answers read at every line of the grid
/// ([`threshold::calibrate`]), and the answers at the lines a reader weighs
/// them against: the seat's own fixed act line, the line the answers draw,
/// and the line the table beside its ledger holds.
#[derive(Debug, Clone, PartialEq)]
pub struct SeatCalibration {
    /// The grid and the line — or why none.
    pub calibrated: Calibrated,
    /// The answers at the act line the seat's bands fix
    /// ([`zerocode_core::jev::ConfidenceBands::act_from_permille`]) — the
    /// line before any label moved it.
    pub fixed: Option<AtLine>,
    /// The answers at the line the graded answers draw, when they draw one.
    pub drawn: Option<AtLine>,
    /// The line the product reads for the seat now — the table's row,
    /// under the words the seat asks now ([`threshold::Thresholds::line_of`]).
    pub table_line: Option<u16>,
    /// The answers at that line: what the seat acts on now, and how often
    /// the marks of what it acts on say it was wrong.
    pub at_table_line: Option<AtLine>,
    /// The row the replay writes for the seat ([`threshold::row`]) — for a
    /// seat whose stage reads a line; none for one whose stage reads none.
    pub row: Option<Value>,
}

impl SeatReport {
    /// What the judge says of the judged window — `None` for a seat whose
    /// `auto` can never rise, which is not a seat with a bad verdict.
    #[must_use]
    pub fn verdict(&self) -> Option<Verdict> {
        self.judged.as_ref().map(|judged| judged.verdict)
    }

    /// How many more rows before the next auto judgment (§4), for a seat that
    /// can rise at all — counted on every request the ledger holds, which is
    /// the count the judge's cadence runs on, and read from the judge itself
    /// so the countdown and the judgment land on the same row.
    #[must_use]
    pub fn rows_to_next_judgment(&self) -> Option<usize> {
        promote::rows_to_next_judgment(zerocode_core::jev::jev_use(self.id)?, self.asked_toward_judgment)
    }
}

/// The deadline the seat's apply stage falls back on, read from that stage
/// rather than written here.
///
/// A seat has one exactly when it has somewhere to act: today that is the
/// routing judgment, whose 1.5 s the router already spells. A contract holds
/// the two together, so a seat that gains a rise line without an apply stage
/// to time it cannot slip through.
#[must_use]
pub fn deadline_ms_for(seat: &JevUse) -> Option<u64> {
    seat.apply_deadline_ms
}

/// Both roots a seat's ledger may live under, in the order they are asked:
/// this machine's one place first — a seat whose rows the machine keeps is
/// the same seat whichever project asks, and a project's own file of the
/// same name is one it kept before its rows moved there (the tool guards,
/// t-10916) — then the project's own state.
#[must_use]
pub fn ledger_roots(cwd: &Path) -> [PathBuf; 2] {
    [runtime::judgment_evidence_dir(&runtime::default_config_home().join(REQUESTS_DIR)), shadow_ledger_dir(cwd)]
}

/// The rows of one ledger, newest last, skipping lines that do not parse —
/// a half-written line at the tail is a crash's leftover, not a reason to
/// refuse the other nine hundred.
#[must_use]
pub fn read_rows(path: &Path) -> Vec<Value> {
    let rows = zerocode_core::jev::journal::read(path).unwrap_or_default();
    if path.file_name().is_some_and(|name| name == zerocode_core::jev::PROJECT_RULES.ledger) {
        zerocode_core::jev::project_rules::observed_rows(rows)
    } else {
        rows
    }
}

/// Whether `seat`'s ledger says it has been raised to acting: its last
/// transition a rise, decided on the words the seat asks now, read with only
/// the transition lines parsed ([`promote::standing_in`], t-6877). A ledger
/// that cannot be read never rose.
#[must_use]
pub fn raised_in(seat: &JevUse, ledger: &Path) -> bool {
    std::fs::read_to_string(ledger).is_ok_and(|text| promote::standing_in(seat, &text) == Stand::Applying)
}

/// Count every seat in the table, looking for each seat's ledger under the
/// given roots.
///
/// Ledger roots are handed in. The custom decisions store is read from zo's
/// canonical settings home ([`runtime::default_config_home`]), independently
/// of those roots. Tests hand a temporary config home to the same reader.
#[must_use]
pub fn report(
    roots: &[PathBuf],
    sessions: Option<&Path>,
    settings: Option<&Value>,
    now_ms: i64,
    offset_s: i64,
) -> Vec<SeatReport> {
    report_with_recent(roots, sessions, settings, now_ms, offset_s, 0)
}

/// [`report`], with each seat's last `recent` requests read alongside its
/// numbers — the dashboard's ask, in the same pass over the same rows, so
/// the list under the table and the table above it are one reading of the
/// file.
#[must_use]
pub fn report_with_recent(
    roots: &[PathBuf],
    sessions: Option<&Path>,
    settings: Option<&Value>,
    now_ms: i64,
    offset_s: i64,
    recent: usize,
) -> Vec<SeatReport> {
    read_ledgers(&runtime::default_config_home(), roots, sessions, settings, now_ms, offset_s, recent).seats
}

/// The JSON report uses the same index and ledger snapshot for the custom
/// total and each of its questions. The text report needs only the seats.
#[must_use]
pub fn dashboard(
    roots: &[PathBuf],
    sessions: Option<&Path>,
    settings: Option<&Value>,
    now_ms: i64,
    offset_s: i64,
    recent: usize,
) -> (Vec<SeatReport>, Vec<DecisionReport>) {
    let home = runtime::default_config_home();
    let snapshot = read_ledgers(&home, roots, sessions, settings, now_ms, offset_s, recent);
    let decisions = custom_reports(&home, snapshot.entries, &snapshot.custom_rows, now_ms, offset_s);
    (snapshot.seats, decisions)
}

struct LedgerSnapshot {
    seats: Vec<SeatReport>,
    entries: Vec<store::Entry>,
    custom_rows: Vec<Value>,
}

fn read_ledgers(
    config_home: &Path,
    roots: &[PathBuf],
    sessions: Option<&Path>,
    settings: Option<&Value>,
    now_ms: i64,
    offset_s: i64,
    recent: usize,
) -> LedgerSnapshot {
    let entries = store::list(config_home).unwrap_or_default();
    let mut custom_rows = Vec::new();
    let mut seats = Vec::with_capacity(JEV_USES.len());
    for seat in &JEV_USES {
        let (mut row, rows) = one_with(seat, roots, sessions, settings, now_ms, offset_s, recent);
        if seat.id == CUSTOM_DECISIONS.id {
            row.mode = custom_mode(&entries, row.mode);
            row.applies = row.mode.applies();
            custom_rows = rows;
        }
        seats.push(row);
    }
    LedgerSnapshot { seats, entries, custom_rows }
}

fn custom_mode(decisions: &[store::Entry], configured: JevMode) -> JevMode {
    if !configured.asks() {
        return JevMode::Off;
    }
    if decisions.iter().any(|decision| decision.mode.applies()) {
        configured
    } else if decisions.iter().any(|decision| decision.mode.asks()) {
        JevMode::Shadow
    } else {
        JevMode::Off
    }
}

/// One of a person's own decisions (t-62170), counted off the one ledger
/// every decision writes: the version it asks with now, and apart from it
/// each earlier version a row names — a changed word is a new question, so
/// its answers are not added to the old one's.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionReport {
    pub id: String,
    pub name: String,
    /// Its own mode, as the person set it.
    pub mode: JevMode,
    pub current: VersionReport,
    /// Every earlier version a row names whose question is another, the
    /// newest first.
    pub earlier: Vec<VersionReport>,
    /// When it asks ([`zerocode_core::jev::custom::ask_when`]): always, when
    /// the store's file says nothing.
    pub ask_when: AskWhen,
    /// The moments its words left out today and over the week — counted on
    /// this machine, whichever project they were in.
    pub left_out: LeftOut,
}

/// The moments a decision's words left out ([`count::count_left_out`]):
/// asks that sent no request and wrote no row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LeftOut {
    pub today: u64,
    pub week: u64,
}

/// One version of a decision, counted.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionReport {
    /// The version: its definition's hash.
    pub definition: String,
    /// Its rows today and over the week, counted by the one counter every
    /// seat's table is ([`summary::summarize_rows`]): the asks, the requests
    /// they sent with retries, how many handed the decision's line
    /// ([`summary::applied_of`]), and the asks that went unanswered by
    /// outcome — the hour's bound among them — so the screen reads a
    /// decision's row the way it reads a feature's. A refusal that repeats
    /// counts once per span ([`quiet::counted_once`]): an hour found full
    /// is one ask and one hour's bound however many rows said so, and
    /// whichever programs wrote them.
    pub today: SeatTally,
    pub week: SeatTally,
    /// Its last request, when it made one.
    pub latest: Option<Decision>,
}

/// Group borrowed rows once, even with a full list of custom decisions.
fn custom_reports(
    config_home: &Path,
    decisions: Vec<store::Entry>,
    rows: &[Value],
    now_ms: i64,
    offset_s: i64,
) -> Vec<DecisionReport> {
    if decisions.is_empty() {
        return Vec::new();
    }
    let mut asks_when = store::ask_when(config_home).unwrap_or_default();
    let mut grouped = BTreeMap::<&str, Vec<(&str, &Value)>>::new();
    for row in rows {
        if let Some((id, version)) = super::custom_decisions::named_by(row) {
            grouped.entry(id).or_default().push((version, row));
        }
    }
    let today = start_of_day_ms(now_ms, offset_s);
    let week = now_ms - WINDOW_DAYS * MS_PER_DAY;
    let offset_minutes = i32::try_from(offset_s / 60).unwrap_or(0);
    decisions
        .into_iter()
        .map(|entry| {
            let named = grouped.remove(entry.id.as_str()).unwrap_or_default();
            let count = |versions: &[&str], definition: &str| {
                let held: Vec<&Value> =
                    named.iter().filter(|(version, _)| versions.contains(version)).map(|(_, row)| *row).collect();
                // Custom decisions keep their outcome inline. Read only the
                // last request, not a deep copy of every row in the series.
                let latest = held.iter().rev().copied().find(|row| asked_something(row).is_some())
                    .and_then(|row| recent::recent(std::slice::from_ref(row), 1).pop());
                VersionReport {
                    definition: definition.to_string(),
                    today: summary::summarize_rows(quiet::counted_once(held.iter().copied(), today, offset_minutes), today),
                    week: summary::summarize_rows(quiet::counted_once(held.iter().copied(), week, offset_minutes), week),
                    latest,
                }
            };
            // A version that asks the same question as the one asking now —
            // only its hourly bound, act-from line, folders or name moved —
            // is the same series, its answers counted with it (t-107869).
            let current = store::definition(config_home, &entry.definition).ok();
            let meaning = current.as_ref().and_then(|now| now.meaning().ok());
            let same_question = |version: &str| {
                meaning.is_some()
                    && store::definition(config_home, version)
                        .ok()
                        .filter(|then| then.id == entry.id)
                        .and_then(|then| then.meaning().ok())
                        == meaning
            };
            let mut series: Vec<&str> = vec![entry.definition.as_str()];
            let mut earlier: Vec<&str> = Vec::new();
            for &(version, _) in named.iter().rev() {
                if series.contains(&version) || earlier.contains(&version) {
                    continue;
                }
                if same_question(version) {
                    series.push(version);
                } else {
                    earlier.push(version);
                }
            }
            let days = count::left_out_over(config_home, &entry.id, &count::day_of(now_ms, offset_minutes), count::LEFT_OUT_DAYS);
            DecisionReport {
                current: count(&series, &entry.definition),
                earlier: earlier.iter().map(|&version| count(&[version], version)).collect(),
                ask_when: asks_when
                    .remove(&entry.id)
                    .zip(current.as_ref())
                    .map(|(said, now)| said.kept_at(now.at))
                    .unwrap_or_default(),
                left_out: LeftOut { today: days.first().copied().unwrap_or(0), week: days.iter().sum() },
                id: entry.id,
                name: entry.name,
                mode: entry.mode,
            }
        })
        .collect()
}

/// `seats` with each one's rest as the door for words from `cwd` reads it now
/// (`JevDoor::resting_now`, t-58193), the one reading the
/// door refuses a seat on: a seat whose words ask nothing rests for nothing.
/// Read apart from [`report_with_recent`], which is handed its roots and
/// never the project whose ledgers the door reads, and only by a caller that
/// stands in one.
#[must_use]
pub fn with_rests(mut seats: Vec<SeatReport>, cwd: &Path) -> Vec<SeatReport> {
    let door = super::jev_gate::JevDoor::reading(cwd);
    for seat in &mut seats {
        let asked = JEV_USES.iter().find(|one| one.id == seat.id).filter(|_| seat.mode.asks());
        seat.resting = asked.and_then(|one| door.resting_now(one));
    }
    seats
}

/// Every ledger file a seat has under a folder of Computer Use sessions —
/// `<sessions>/<session>/<seat.ledger>`, oldest session first.
///
/// The window's screen seats (browser, desktop, emulator) append beside each
/// walk's evidence rather than under one root, and a counter that looked
/// only under the roots read all three as "never asked" with 41 rows on this
/// machine (2026-09-20). Session folders are named by their start time, so
/// their name order is their time order.
#[must_use]
pub fn session_ledgers(sessions: &Path, ledger: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(sessions) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path().join(ledger))
        .filter(|path| path.is_file())
        .collect();
    found.sort();
    found
}

/// A seat's ledger and its rows: the file the table names under the first
/// root that has it, else the copies beside each Computer Use session. The
/// one place the choice is made, so the numbers, the days and the recent
/// list are read from the same rows.
#[must_use]
pub fn rows_of(seat: &JevUse, roots: &[PathBuf], sessions: Option<&Path>) -> (Option<PathBuf>, Vec<Value>) {
    if seat.id == zerocode_core::jev::CUSTOM_DECISIONS.id {
        let mut seen = std::collections::HashSet::new();
        let mut found = None;
        let mut rows = Vec::new();
        for root in roots {
            let path = root.join(seat.ledger);
            if path.is_file() {
                let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if seen.insert(key) {
                    if found.is_none() {
                        found = Some(path.clone());
                    }
                    rows.extend(read_rows(&path));
                }
            }
        }
        seat.marked_now(&mut rows);
        return (found, rows);
    }
    let under_roots = roots.iter().map(|root| root.join(seat.ledger)).find(|path| path.is_file());
    let per_session = sessions.map(|dir| session_ledgers(dir, seat.ledger)).unwrap_or_default();
    let found = under_roots.clone().or_else(|| per_session.first().cloned());
    // The root is the seat's ledger and the session folders hold a COPY of
    // the same rows: since 2026-09-21 a screen seat's walk writes both at
    // once (`computer_use::errand::write_rows`,
    // docs/design/jev-seats-accuracy-wave-20260921.md §4, decision 3), and
    // the window always hands this counter its sessions folder. Adding the
    // two would count every walk twice: a judgment window that fills at
    // twice the rate on the same evidence, and a week's bill read at double
    // what the door was actually asked. The root is read when it has the
    // file; the session copies are what a seat whose rows predate that
    // change still has, and they are read only then.
    let mut rows: Vec<Value> = match under_roots.as_deref() {
        Some(ledger) => read_rows(ledger),
        None => per_session.iter().flat_map(|ledger| read_rows(ledger)).collect(),
    };
    // Marked as the seat's label writer marks them today (t-11010), so the
    // numbers here and the judge in the window read one mark per fact.
    seat.marked_now(&mut rows);
    (found, rows)
}

/// Today and the days before it, oldest first, each counted by the week's
/// own counter over the rows whose `at` fell in it. Calendar days in the
/// person's zone, not seven rolling spans: a trend is read against the day
/// a person remembers doing something.
#[must_use]
pub fn days_of(rows: &[&Value], now_ms: i64, offset_s: i64) -> Vec<DayTally> {
    let today = start_of_day_ms(now_ms, offset_s);
    (0..WINDOW_DAYS)
        .rev()
        .map(|back| {
            let start_ms = today - back * MS_PER_DAY;
            let end_ms = start_ms + MS_PER_DAY;
            let held: Vec<&Value> = rows
                .iter()
                .copied()
                .filter(|row| {
                    let at = summary::AT.read(row).and_then(Value::as_i64).unwrap_or(0);
                    (start_ms..end_ms).contains(&at)
                })
                .collect();
            DayTally {
                start_ms,
                tally: summary::summarize_rows(held.iter().copied(), i64::MIN),
                agreement: summary::agreement_rows(held.iter().copied(), i64::MIN),
                not_compared_by: summary::not_compared_words(held.iter().copied(), i64::MIN),
            }
        })
        .collect()
}

fn one_with(
    seat: &'static JevUse,
    roots: &[PathBuf],
    sessions: Option<&Path>,
    settings: Option<&Value>,
    now_ms: i64,
    offset_s: i64,
    recent: usize,
) -> (SeatReport, Vec<Value>) {
    let provider = judgment_provider::Provider::from_root(settings.unwrap_or(&Value::Null)).ok();
    let uses_jev = provider.as_ref().is_some_and(|provider| provider.kind == judgment_provider::ProviderKind::Jev);
    let legacy_sessions = uses_jev
        && settings.and_then(|root| root.get("smart"))
            .and_then(|smart| smart.get(judgment_provider::SETTINGS_KEY)).is_none();
    let sessions = if legacy_sessions { sessions } else { None };
    let (found, rows) = rows_of(seat, roots, sessions);
    // Edited criteria count their own requests in the dashboard. They are
    // manually enabled and never borrow the shipped question's promotion.
    let mut effective = *seat;
    if let Some(rubric) = settings.and_then(|root| zerocode_core::jev::builtin::in_root(root, seat.id)).and_then(|saved| saved.rubric(seat.rubric_version)) {
        effective.rubric_version = rubric;
        effective.promotes = false;
    }
    let seat = &effective;

    // The act line the product reads for the seat: the table beside the
    // ledger the rows came from (t-9468).
    let line = found.as_deref().and_then(|ledger| threshold::line_beside(seat, ledger));
    // The card counts the series the judge reads (t-6877): the rows asked
    // under the words the seat asks now and the marks that grade them, from
    // the one reader every number on the card and the judge share. The bill
    // alone is every row's: a request asked under older words still cost
    // what it cost.
    let version = promote::on_the_newest_version(seat, &rows);
    let today = summary::summarize_rows(version.rows.iter().copied(), start_of_day_ms(now_ms, offset_s));
    let week_since_ms = now_ms - WINDOW_DAYS * MS_PER_DAY;
    let week = summary::summarize_rows(version.rows.iter().copied(), week_since_ms);
    // Each row's time read as every counter reads it, the core's `at_or_after`
    // (private to zerocode-core's jev/summary.rs): a row that names none is at the epoch.
    let counted_since_ms = version
        .rows
        .iter()
        .map(|row| summary::AT.read(row).and_then(Value::as_i64).unwrap_or(0))
        .filter(|at| *at >= week_since_ms)
        .min();
    let agreement_week = summary::agreement_rows(version.marks.iter().copied(), week_since_ms);
    let not_compared_week = summary::not_compared_words(version.marks.iter().copied(), week_since_ms);
    let askers_week = summary::askers_since(version.rows.iter().copied(), week_since_ms);
    // A proxy can serve the same model name at a different price. Only the
    // published Decisions endpoint has the catalog's Google list rate.
    let google_decisions = provider.as_ref().is_some_and(|provider| {
        provider.kind == judgment_provider::ProviderKind::Remote
            && provider.protocol == judgment_provider::Protocol::GeminiDecisions
            && provider.model.starts_with("gemini-decision-")
            && provider.request_url() == "https://generativelanguage.googleapis.com/v1beta/decisions"
    });
    let asked_model = provider.map_or_else(String::new, |provider| provider.model);
    let billed = summary::summarize(&rows, week_since_ms);
    let cost_usd = ((uses_jev || google_decisions) && billed.unmetered_requests == 0)
        .then(|| cost_of(billed.input_tokens, &asked_model))
        .flatten();
    let asked_toward_judgment = version.asked();
    // The judge's own reading of the same rows, not a second Evidence built
    // here from the week: routing reads its agreement off the probe beside
    // the judgment, every other rising seat off the `agreed` marks its own
    // writer left (the window's orchestration seats).
    let judged = if !seat.promotes {
        None
    } else if seat.id == zerocode_core::jev::ROUTING.id {
        super::decision_shadow::judge_rows_at(&rows, line)
    } else {
        promote::judge_seat_in(seat, &rows, line)
    };
    let clears_rise_floor = seat.answer_floor_permille.and_then(|floor| {
        judged.as_ref()?.window.answered_lower_bound().map(|bound| clears(bound, floor))
    });
    let stand = promote::standing(seat, &rows);
    let report = SeatReport {
        id: seat.id,
        setting: seat.setting,
        mode: settings.map_or(JevMode::default(), |root| seat.mode_in(root)),
        ledger: seat.ledger,
        found,
        today,
        week,
        counted_since_ms,
        cost_usd,
        model: version.model.map(str::to_string),
        cut: version.cut.map(str::to_string),
        asked_model,
        rise_floor_permille: seat.answer_floor_permille,
        clears_rise_floor,
        judged,
        agreement_week,
        not_compared_week,
        askers_week,
        asked_toward_judgment,
        baseline: seat.baseline.kind(),
        negatives_wanted: seat.negatives_wanted,
        stand,
        applies: seat
            .mode_in(settings.unwrap_or(&Value::Null))
            .applies_with(stand == Stand::Applying),
        resting: None,
        days: days_of(&version.rows, now_ms, offset_s),
        recent: recent::recent(&rows, recent),
        calibration: calibration_of(seat, &version, line, now_ms),
    };
    (report, rows)
}

/// What `seat`'s graded answers say of its act line, read off the series the
/// judge reads ([`promote::OnVersion::graded`]), beside the line the product
/// reads now (`line`).
fn calibration_of(
    seat: &JevUse,
    version: &promote::OnVersion<'_>,
    line: Option<u16>,
    now_ms: i64,
) -> Option<SeatCalibration> {
    let graded = version.graded();
    let answered = version.answered();
    let calibrated = threshold::calibrate(seat, &graded, &answered)?;
    let at = |from: u16| AtLine::of(&graded, &answered, from);
    Some(SeatCalibration {
        fixed: seat.confidence_bands.map(|bands| at(bands.act_from_permille)),
        drawn: calibrated.line.ok().map(at),
        table_line: line,
        at_table_line: line.map(at),
        row: seat
            .reads_act_line
            .then(|| threshold::row(seat, &calibrated, now_ms)),
        calibrated,
    })
}

/// Whether a bound in `[0, 1]` reaches a line written per thousand. Compared
/// in the line's own units, so the answer does not turn on a float's last bit.
#[must_use]
pub fn clears(bound: f64, floor_permille: u16) -> bool {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let bound_permille = (bound * 1000.0).floor() as u64;
    bound_permille >= u64::from(floor_permille)
}

/// Midnight of the local day `now_ms` falls in — "today" as the person
/// reading the screen means it, not as UTC means it.
///
/// The offset is handed in rather than read here: this workspace has no
/// calendar crate and forbids `unsafe`, so the one place that asks the OS
/// asks it once per process, and a pure function is what a test can pin at
/// a boundary (a row at 23:59:59.999 and the one a millisecond later).
#[must_use]
pub fn start_of_day_ms(now_ms: i64, offset_s: i64) -> i64 {
    let local = now_ms + offset_s * 1000;
    local - local.rem_euclid(MS_PER_DAY) - offset_s * 1000
}

/// What a window's billed input cost, at the rate of the model the seat asks
/// for.
///
/// The System One rate table is read and not the chat one: a judgment call
/// bills input only and is never a candidate the plan scorer could rank, and
/// the two are kept apart on purpose (`api::systemone_rate`). Asked of the
/// chat table this answered `None` for every seat and the card drew no cost at
/// all, against a price that has been written down since the launch post.
///
/// Priced by the id the seat ASKS with — the person's pin, or the alias — not
/// the one the wire answers with: the bill is for the request. A pinned
/// version bills at its family's row, and a dated id no row names is
/// unpriced rather than billed at a neighbour's rate (`api::systemone_rate`).
pub(super) fn cost_of(input_tokens: u64, asked: &str) -> Option<f64> {
    Some(api::systemone_rate(asked)?.input_cost_usd(input_tokens))
}

#[cfg(test)]
mod tests;

/// Every seat's ledger on this machine graded again by t-6342's rules — the
/// label audit's measurement (`tools/label-audit`).
#[cfg(test)]
mod label_audit_tests;

/// A line's own word, as a function a caller can hand to `map` — the word
/// itself is the line's to say, and this only saves a reader from naming the
/// core's path to reach it.
#[must_use]
pub fn line_token(line: promote::Line) -> &'static str {
    line.token()
}
