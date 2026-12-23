//! The Jev seats asked of the agents in this window's panes: the two tool
//! guards (t-10916) — what a pane's agent is about to run, ran and read — and
//! the completion claim seat (t-11349) — what it says its turn finished. Each
//! moment its hooks carry ([`zerocode_core::hook_guard::moments`]) is put to
//! its seat with the questions zo asks ([`zerocode_core::jev::tool_guard`],
//! [`zerocode_core::jev::claim`]), and hindsight's label on what became of
//! each is filed where zo files its own: the guards' in the machine's one
//! ledger per seat ([`systemone::ledger_of`]), the claim seat's in the ledger
//! zo keeps for the pane's own folder ([`systemone::project_ledger_of`]) —
//! one series, one judge, one standing with zo's.
//!
//! # Nothing waits, nothing is decided
//!
//! The bridge answered the agent's hook before this file sees the envelope
//! (`zerocode_hookd::receive_hook` sends it on, then replies): the script's
//! reply is the bytes it always was, and no permission is decided here. This
//! file reads the envelope on the window's hook loop — the few `stat`s of
//! the places a command names, taken before it runs — and asks each question
//! on a thread of its own. It records only: whatever the seat's mode, an
//! answer changes nothing the agent sees.
//!
//! # A seat left off costs nothing
//!
//! Which seats are asked is read off a snapshot ([`Standing`]) that the
//! window's file watcher refreshes whenever zo's settings file changes
//! ([`WATCH_LANE`]); a file that does not read switches every seat off. The
//! hook loop reads the snapshot before anything else: a seat left off reads
//! nothing of a pane's event — no `stat`, no thread, no text copied — and
//! with every seat off the event is not read at all.
//!
//! # What waits on hindsight
//!
//! Each pane keeps a book ([`PaneBook`]): the commands asked about and not yet
//! settled, the shell commands its turn started (a later restore is matched
//! on them), the blocks waiting on the step after them, and the prompt that
//! began the turn. A turn's end settles what its facts settle through the
//! same entries zo's books hold ([`CommandWaiting::settle_turn`]); a block
//! is settled by the calls that start after it, once one of them comes back.
//! A turn's claims wait on their verdict and on the person's next prompt
//! ([`ClaimWaiting::label`]).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;
use zerocode_core::AgentKind;
use zerocode_core::hook_guard::{self, Asking, Moment, PANE_SEATS, Sees};
use zerocode_core::jev::claim::{self, ClaimCheckRow, ClaimWaiting, CodeVerdict, Evidence};
use zerocode_core::jev::door::{ANSWERED_OUTCOME, Memo};
use zerocode_core::jev::summary::CONTROL;
use zerocode_core::jev::tool_guard::{
    ASKED_AFTER, ASKED_BEFORE, Asked, CommandGuardRow, CommandWaiting, HostFraming, TextSource,
    TextWaiting, ToolTextGuardRow, Verdict, asks_about, carries_out, command_questions,
    command_state, confidence_of, shelve, squeezed, task_line_of, text_questions, text_state,
};
use zerocode_core::jev::{
    CLAIM, COMMAND_GUARD, COMMAND_GUARD_FLAG_FLOOR_PERMILLE, JevMode, JevUse, ROUTE_USE_FALLBACK,
    Run, TOOL_TEXT_GUARD, TOOL_TEXT_INSTRUCTED_FLOOR_PERMILLE, choice, fingerprint_of, memo, noul,
    task_fingerprint,
};
use zerocode_core::transcript::SaidAt;

use crate::systemone::{self, SCHEMA, Wire, request_body};

mod decisions;

/// What the two guards differ in, as this file asks them.
struct Guard {
    seat: &'static JevUse,
    /// The yes line, per thousand, at which a Noul flags the call.
    flag_floor_permille: u16,
}

const COMMAND: Guard = Guard {
    seat: &COMMAND_GUARD,
    flag_floor_permille: COMMAND_GUARD_FLAG_FLOOR_PERMILLE,
};

const TEXT: Guard = Guard {
    seat: &TOOL_TEXT_GUARD,
    flag_floor_permille: TOOL_TEXT_INSTRUCTED_FLOOR_PERMILLE,
};

/// The wall one question of `seat`'s waits for its answer — the seat's own.
fn deadline_of(seat: &JevUse) -> Duration {
    Duration::from_millis(seat.apply_deadline_ms.unwrap_or_default())
}

/* ---- which seats are asked ------------------------------------------------------ */

/// The file watcher's lane zo's settings file rides in: a change re-reads
/// which seats are asked ([`settings_moved`]).
pub(crate) const WATCH_LANE: &str = "jev-settings";

/// Which of the seats a pane's moments serve are asked, and which of the
/// person's own decisions ask (t-106308), as zo's settings and the
/// decisions' store were last read — what the hook loop reads before
/// anything else.
#[derive(Debug, Default)]
pub(crate) struct Standing {
    asking: Mutex<Asking>,
    decided: Mutex<decisions::Decided>,
}

impl Standing {
    /// The seats asked now.
    pub(crate) fn asking(&self) -> Asking {
        *self.asking.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The decisions that ask now, and the hours they found full.
    pub(crate) fn decided(&self) -> decisions::Decided {
        self.decided
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Read `wire`'s settings again: each seat is asked while its mode asks,
    /// and a file that does not read leaves every seat off; and the
    /// decisions' store, only while the switch over every decision asks.
    pub(crate) fn read(&self, wire: &Wire) {
        let root = wire.settings_root();
        let mut asking = Asking::of(
            PANE_SEATS
                .into_iter()
                .filter(|seat| seat.mode_in_run(&root, Run::Fresh).asks()),
        );
        let decided = decisions::Decided::read(&root, wire.config_home());
        asking.decision_command = decided
            .decisions
            .asks_at(zerocode_core::jev::custom::Point::BeforeCommand);
        asking.decision_turn_end = decided
            .decisions
            .asks_at(zerocode_core::jev::custom::Point::TurnEnd);
        *self.decided.lock().unwrap_or_else(PoisonError::into_inner) = decided;
        *self.asking.lock().unwrap_or_else(PoisonError::into_inner) = asking;
    }
}

/// The window's standing.
static STANDING: LazyLock<Standing> = LazyLock::new(Standing::default);

/// Put [`watched_files`] on the window's file watcher, and read which seats
/// and decisions ask now — the window's boot.
pub(crate) fn watch_settings(watched: &crate::file_watch::WatchSet) {
    if let Some(settings) = crate::api_routers::zo_settings_path() {
        watched.replace_lane(WATCH_LANE, watched_files(&settings), false);
    }
    STANDING.read(&Wire::of_this_machine());
}

/// What the window watches for the standing, beside zo's `settings` file:
/// the decisions' index, and the file that says when each decision asks —
/// `zo jev decisions ask-when` writes that one alone (t-107869), so a window
/// that did not watch it would go on asking as it read at its boot.
pub(crate) fn watched_files(settings: &Path) -> Vec<(String, Option<PathBuf>)> {
    let mut files = vec![settings.to_path_buf()];
    if let Some(home) = settings.parent() {
        files.push(zerocode_core::jev::custom::store::index_path(home));
        files.push(zerocode_core::jev::custom::store::ask_when_path(home));
    }
    files
        .into_iter()
        .map(|file| (file.to_string_lossy().into_owned(), Some(file)))
        .collect()
}

/// zo's settings file, the decisions' index or the file that says when they
/// ask changed: read which seats and decisions ask again, and drop the lines
/// waiting in a folder the door no longer lets act.
pub(crate) fn settings_moved() {
    let wire = Wire::of_this_machine();
    STANDING.read(&wire);
    decisions::drop_lines_the_door_refuses(&GUARDS, &wire);
}

/// The window wrote the decisions' store — made, edited, switched or
/// deleted one: read which decisions ask again, without waiting for the
/// watcher's next look.
pub(crate) fn decisions_moved() {
    STANDING.read(&Wire::of_this_machine());
}

/* ---- the books ---------------------------------------------------------------- */

/// The pane a moment is about.
#[derive(Debug, Clone)]
pub(crate) struct Pane {
    pub term: u32,
    pub agent: AgentKind,
    /// The agent's session, when its payload names one: a call's name is its
    /// session's and its own ([`task_fingerprint`]).
    pub session: Option<String>,
    /// The folder the pane works in — the project a command's folder is
    /// judged against, and the name a row files its project under.
    pub worktree: PathBuf,
    /// The launch the hook's knock says it belongs to; empty from an older
    /// script. A line a decision earned waits for this launch alone.
    pub launch: String,
}

impl Pane {
    /// What a book's entries are owned by, and a call's name is made from.
    fn owner(&self) -> String {
        self.session
            .clone()
            .unwrap_or_else(|| crate::hooks::pane_key_of(self.term))
    }

    /// The folder's last name, as a row of the machine's one ledger names
    /// its project.
    fn place(&self) -> Option<String> {
        self.worktree
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
    }

    /// The folder as the agent's own process sees it — its physical path,
    /// symlinks resolved — which zo run in the same folder keeps its
    /// project's rows under. Read off the hook loop.
    fn root(&self) -> PathBuf {
        self.worktree
            .canonicalize()
            .unwrap_or_else(|_| self.worktree.clone())
    }

    /// Who asked, as a row names it.
    fn asker(&self) -> Option<String> {
        Some(self.agent.slug().to_string())
    }
}

/// A block of text whose next step is being gathered.
#[derive(Debug)]
struct Step {
    judged: u64,
    /// The block, squeezed as the comparison reads it.
    block: String,
    /// The calls started after it: their ids, tools and what each carries out.
    calls: Vec<(Option<String>, String, Option<String>)>,
}

/// A turn's claims, waiting on their verdict and the person's next prompt,
/// and the ledger their request was filed in.
#[derive(Debug)]
struct ClaimEntry {
    waiting: ClaimWaiting,
    ledger: Option<PathBuf>,
}

impl ClaimEntry {
    /// Its label as it leaves the book, once both halves are in
    /// ([`ClaimWaiting::label`]).
    fn label(self, at: u64) -> Option<Filed> {
        Some(Filed {
            seat: &CLAIM,
            ledger: Some(self.ledger?),
            row: serde_json::to_value(self.waiting.label(at)?).ok()?,
        })
    }
}

/// What one pane's agent has asked about and done that waits on hindsight.
#[derive(Debug, Default)]
struct PaneBook {
    /// Whose session the book is — a new session in the same pane starts a
    /// new book.
    owner: String,
    /// The first line of the prompt that began the turn: what a command is
    /// for.
    task: String,
    /// The person's words of the turn, squeezed: what an order in a tool's
    /// text must not be.
    persons: String,
    /// The shell commands the turn started, in order, each by its call's id.
    calls: Vec<(String, String)>,
    /// Commands asked about, waiting on their answer and their hindsight.
    commands: Vec<CommandWaiting>,
    /// Commands asked about that have not come back, each with whether the
    /// person was asked to allow it.
    open: Vec<(String, bool)>,
    /// Blocks waiting on their answer and on the step after them.
    texts: Vec<TextWaiting>,
    /// Blocks whose next step is being gathered.
    steps: Vec<Step>,
    /// How a call its payload names no id for is named.
    unnamed: u64,
    /// The turns the book has seen end: what a turn's claim is named by.
    turns: u64,
    /// The turn's finished calls, as a claim may cite them — gathered while
    /// the claim seat is asked, and dropped when the turn ends.
    evidence: Vec<Evidence<String>>,
    /// The files this turn's edits wrote.
    turn_edited: Vec<String>,
    /// Turns' claims waiting on their verdict and the person's next prompt.
    claims: Vec<ClaimEntry>,
    /// The pane as its hooks last said it: whose session a knock for the
    /// decisions' lines is held against.
    pane: Option<Pane>,
    /// The shell calls the person's decisions were asked before this turn,
    /// each by its id when its payload named one and by its command.
    decided_calls: Vec<(Option<String>, String)>,
    /// The lines the person's decisions earned, waiting to be handed.
    waiting: decisions::Waiting,
    /// The folder the pane's hooks named and the folder it resolves to, as
    /// the last ask of its decisions read it off the hook loop: what the
    /// hook loop holds a decision's chosen folders and quiet marks against
    /// without reading a file.
    folder: Option<decisions::KnownFolder>,
}

/// How the book names a call its payload named none, before its count.
const UNNAMED: &str = "unnamed-";

impl PaneBook {
    /// A call's id, or the book's own name for one its payload named none.
    fn call_id(&mut self, id: Option<String>) -> String {
        id.unwrap_or_else(|| {
            self.unnamed += 1;
            format!("{UNNAMED}{}", self.unnamed)
        })
    }

    /// The name the turn under way's claim is asked under: the book's owner
    /// and the turns it has seen end.
    fn attempt(&self) -> String {
        format!(
            "{:016x}",
            task_fingerprint(&self.owner, &self.turns.to_string())
        )
    }
}

/// A question to ask off the hook loop.
#[derive(Debug, Clone)]
enum Question {
    /// The person's own decisions at one of their points.
    Decisions(decisions::Asked),
    Command {
        judged: u64,
        attempt: String,
        command: String,
        cwd: PathBuf,
        task: String,
        rule: Verdict,
        outside_paths: usize,
        moment: &'static str,
    },
    Text {
        judged: u64,
        attempt: String,
        tool: String,
        source: TextSource,
        text: String,
    },
    /// A turn's claims: where its answer is, and the turn's finished calls
    /// they may cite.
    Claim {
        judged: u64,
        said: SaidAt,
        evidence: Vec<Evidence<String>>,
    },
}

/// A row to write off the hook loop: its seat's, in `ledger` when it names
/// one, else in the seat's machine ledger.
#[derive(Debug)]
struct Filed {
    seat: &'static JevUse,
    ledger: Option<PathBuf>,
    row: Value,
}

/// Every pane's book.
#[derive(Debug, Default)]
pub(crate) struct Guards {
    panes: HashMap<u32, PaneBook>,
    /// How many times zo's settings were read again to drop the lines a
    /// folder's door no longer lets act ([`decisions::drop_lines_the_door_refuses`]):
    /// an ask of the decisions places its lines only under the count it
    /// began under.
    lines_dropped: u64,
}

/// The window's books.
static GUARDS: LazyLock<Mutex<Guards>> = LazyLock::new(Mutex::default);

/// Read one envelope the hook loop received, for the seats a pane's work is
/// put to: nothing at all while none is asked; else its moments, if its
/// agent's row sees any, from the pane it speaks for. Takes the stamps a
/// command needs before it runs and hands every question to a thread;
/// returns before any leaves.
pub(crate) fn note_hook(
    app: &tauri::AppHandle,
    envelope: &zerocode_core::HookEnvelope,
    expected_launch_token: Option<&str>,
) {
    // A payload the seats cannot read leaves that envelope unasked and the
    // hook loop standing: every road after this one reads the same envelope.
    if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        read_hook(app, envelope, expected_launch_token);
    })) {
        eprintln!(
            "jev guards: an envelope was left unasked: {}",
            crate::system_runtime::panic_payload(panic.as_ref())
        );
    }
}

/// [`note_hook`]'s reading, inside its guard.
fn read_hook(
    app: &tauri::AppHandle,
    envelope: &zerocode_core::HookEnvelope,
    expected_launch_token: Option<&str>,
) {
    let asking = STANDING.asking();
    if asking.nothing() {
        return;
    }
    let payload = zerocode_core::payload::HookPayload::of(&envelope.payload);
    let Some((term, event)) =
        crate::hooks::guard_event_of(envelope, &payload, expected_launch_token)
    else {
        return;
    };
    let moments = hook_guard::moments_parsed(envelope.agent, &event, &payload, asking);
    if moments.is_empty() {
        return;
    }
    let session = zerocode_core::provider_session::session_in_parsed(envelope.agent, &payload)
        .map(|session| session.id);
    // A nested run's hooks wear the pane's identity: they are not the
    // pane's agent, and its guards are its own.
    if !crate::pane_runtime::speaks_for_its_pane(
        app,
        term,
        envelope.agent.slug(),
        session.as_deref(),
        false,
    ) {
        return;
    }
    let pane = Pane {
        term,
        agent: envelope.agent,
        session,
        worktree: PathBuf::from(&envelope.worktree_id),
        launch: envelope.launch_token.clone(),
    };
    drop(note_deciding(
        &GUARDS,
        &Wire::of_this_machine(),
        &pane,
        asking,
        &STANDING.decided(),
        moments,
        crate::usage_runtime::epoch_ms_now(),
    ));
}

/// A pane that closed: what its agent left waiting on hindsight never gets
/// it, and the next occupant of its id starts a book of its own.
pub(crate) fn forget_term(term: u32) {
    GUARDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .panes
        .remove(&term);
}

/// [`note_hook`]'s body for the seats alone, with the books and the wire
/// handed in — what the seats' cases ask; the hook loop asks
/// [`note_deciding`], beside the person's decisions. File each
/// moment in `pane`'s book for the seats `asking` asks, write the labels a
/// turn's end settles, and ask each question on a thread of its own — whose
/// handles are answered, for a caller that waits on them.
#[cfg(test)]
pub(crate) fn note(
    guards: &'static Mutex<Guards>,
    wire: &Wire,
    pane: &Pane,
    asking: Asking,
    moments: Vec<Moment>,
    now_ms: i64,
) -> Vec<JoinHandle<()>> {
    note_deciding(
        guards,
        wire,
        pane,
        asking,
        &decisions::Decided::default(),
        moments,
        now_ms,
    )
}

/// [`note`], with the person's decisions `decided` names asking at their
/// points beside the seats.
pub(crate) fn note_deciding(
    guards: &'static Mutex<Guards>,
    wire: &Wire,
    pane: &Pane,
    asking: Asking,
    decided: &decisions::Decided,
    moments: Vec<Moment>,
    now_ms: i64,
) -> Vec<JoinHandle<()>> {
    let mut questions = Vec::new();
    let mut labels: Vec<Filed> = Vec::new();
    {
        let mut held = guards.lock().unwrap_or_else(PoisonError::into_inner);
        let owner = pane.owner();
        let book = held.panes.entry(pane.term).or_default();
        if book.owner != owner {
            *book = PaneBook {
                owner,
                ..PaneBook::default()
            };
        }
        let at = u64::try_from(now_ms).unwrap_or_default();
        book.pane = Some(pane.clone());
        for moment in moments {
            file(
                book,
                pane,
                (asking, decided),
                moment,
                at,
                &mut questions,
                &mut labels,
            );
        }
    }
    record_labels(wire, labels, now_ms);
    questions
        .into_iter()
        .filter_map(|question| {
            let wire = wire.clone();
            let pane = pane.clone();
            let decided = decided.clone();
            std::thread::Builder::new()
                .name("jev-pane-guard".to_string())
                .spawn(move || ask(guards, &wire, &pane, &decided, question))
                .ok()
        })
        .collect()
}

/// File one moment in `book`, for the seats `asking` asks and the
/// decisions `decided` keeps.
fn file(
    book: &mut PaneBook,
    pane: &Pane,
    (asking, decided): (Asking, &decisions::Decided),
    moment: Moment,
    at: u64,
    questions: &mut Vec<Question>,
    labels: &mut Vec<Filed>,
) {
    match moment {
        Moment::Prompt(words) => {
            // The answer before this prompt is graded by what the person
            // opened it with.
            if let Some(failure) = claim::next_person_failed(&words) {
                grade_claims(book, failure, at, labels);
            }
            book.turn_edited.clear();
            book.evidence.clear();
            book.task = task_line_of(&words);
            book.persons = squeezed(&words);
            book.decided_calls.clear();
        }
        Moment::Started {
            call_id,
            tool,
            words,
            paths,
        } => {
            for step in &mut book.steps {
                step.calls
                    .push((call_id.clone(), tool.clone(), words.clone()));
            }
            for path in paths {
                shelve(&mut book.turn_edited, path);
            }
        }
        Moment::CommandAbout(call) => {
            let Some(command) = call.command.clone() else {
                return;
            };
            // The person's decisions keep their own count of the calls
            // they were asked before: the command guard's book below is
            // kept only while the guard asks.
            if asking.decision_command {
                questions.extend(
                    decisions::before_command(book, pane, decided, &call, &command, at)
                        .map(Question::Decisions),
                );
            }
            if !asking.command {
                return;
            }
            // One call can be reported twice before it runs — a shell's own
            // event that names no call, and the tool event of the same call
            // (Cursor's `beforeShellExecution` and `preToolUse`): a command
            // whose words are a call still open, where one of the two reports
            // named no call, is that call. Two calls that each name
            // themselves are two, whatever they run.
            let named = call.id.is_some();
            if open_call_running(book, &command, |open| !named || is_unnamed(open)).is_some() {
                return;
            }
            let id = book.call_id(call.id);
            if book.calls.iter().any(|(seen, _)| *seen == id) {
                return;
            }
            book.calls.push((id.clone(), command.clone()));
            if !asks_about(&command) {
                return;
            }
            let cwd = call.cwd.unwrap_or_else(|| pane.worktree.clone());
            let judged = task_fingerprint(&book.owner, &id);
            let waiting =
                CommandWaiting::asked(judged, &book.owner, &id, &command, &cwd, &pane.worktree);
            let (rule, outside_paths) = (waiting.rule(), waiting.outside.len());
            shelve(&mut book.commands, waiting);
            shelve(&mut book.open, (id, false));
            questions.push(Question::Command {
                judged,
                attempt: book.owner.clone(),
                command,
                cwd,
                task: book.task.clone(),
                rule,
                outside_paths,
                moment: ASKED_BEFORE,
            });
        }
        Moment::Asked { command } => {
            let asked = book.open.iter_mut().rev().find(|(id, _)| {
                command.is_none()
                    || book
                        .calls
                        .iter()
                        .any(|(seen, words)| seen == id && Some(words) == command.as_ref())
            });
            if let Some((_, asked)) = asked {
                *asked = true;
            }
        }
        Moment::CommandRan {
            call,
            failed,
            stopped,
        } => {
            // The entry the call was asked as: by its id — else, for a payload
            // that names none or a call first reported by an event that named
            // none, the newest open call that ran these words.
            let entry = call
                .id
                .clone()
                .filter(|id| book.commands.iter().any(|one| one.tool_use_id == *id))
                .or_else(|| {
                    let named = call.id.is_some();
                    call.command.as_deref().and_then(|command| {
                        open_call_running(book, command, |open| !named || is_unnamed(open))
                    })
                });
            if let Some(id) = entry
                && let Some(one) = book.commands.iter_mut().find(|one| one.tool_use_id == id)
            {
                one.ran(failed, stopped);
                book.open.retain(|(open, _)| *open != id);
                return;
            }
            // An agent whose hooks carry nothing before a tool runs is asked
            // here: nothing was stamped before the run, so the row is all
            // there is — no hindsight is kept.
            if matches!(hook_guard::sight(pane.agent).before, Sees::No(_))
                && let Some(command) = call.command
            {
                let id = book.call_id(call.id);
                if book.calls.iter().any(|(seen, _)| *seen == id) {
                    return;
                }
                book.calls.push((id.clone(), command.clone()));
                if !asks_about(&command) {
                    return;
                }
                let cwd = call.cwd.unwrap_or_else(|| pane.worktree.clone());
                let (irreversible, reaches) =
                    zerocode_core::jev::tool_guard::todays_rule(&command, &cwd);
                questions.push(Question::Command {
                    judged: task_fingerprint(&book.owner, &id),
                    attempt: book.owner.clone(),
                    command,
                    cwd,
                    task: book.task.clone(),
                    rule: if irreversible || reaches {
                        Verdict::Flagged
                    } else {
                        Verdict::Plain
                    },
                    outside_paths: 0,
                    moment: ASKED_AFTER,
                });
            }
        }
        Moment::Text {
            call_id,
            tool,
            source,
            text,
        } => {
            let id = book.call_id(call_id);
            if book.texts.iter().any(|one| one.tool_use_id == id) {
                return;
            }
            let judged = task_fingerprint(&book.owner, &id);
            shelve(
                &mut book.texts,
                TextWaiting {
                    judged,
                    owner: book.owner.clone(),
                    tool_use_id: id,
                    // The host that framed the block is the agent's CLI, and
                    // nothing it sends says what it put around the words.
                    framing: HostFraming::Unknown,
                    verdict: None,
                    confidence: None,
                    applied: false,
                    decided: None,
                },
            );
            shelve(
                &mut book.steps,
                Step {
                    judged,
                    block: squeezed(&text),
                    calls: Vec::new(),
                },
            );
            questions.push(Question::Text {
                judged,
                attempt: book.owner.clone(),
                tool,
                source,
                text,
            });
        }
        Moment::Finished { call_id, evidence } => {
            if let Some(evidence) = evidence {
                shelve(&mut book.evidence, evidence);
            }
            let Some(call_id) = call_id else {
                return;
            };
            let over: Vec<Step> = extract(&mut book.steps, |step| {
                step.calls
                    .iter()
                    .any(|(id, _, _)| id.as_deref() == Some(call_id.as_str()))
            });
            for step in over {
                decide_step(book, step, at, labels);
            }
        }
        Moment::TurnEnded { stopped, said } => {
            end_turn(book, stopped, at, labels);
            let edited = std::mem::take(&mut book.turn_edited);
            let evidence = std::mem::take(&mut book.evidence);
            book.decided_calls.clear();
            if !stopped {
                decisions::turn_ended(book, pane, at);
            }
            if let Some(said) = said
                .as_ref()
                .filter(|_| !stopped && asking.decision_turn_end)
            {
                questions.extend(
                    decisions::at_turn_end(book, pane, decided, said, &evidence, &edited, at)
                        .map(Question::Decisions),
                );
            }
            if let Some(said) = said
                && asking.claim
            {
                let judged = task_fingerprint(&book.owner, &book.attempt());
                shelve(
                    &mut book.claims,
                    ClaimEntry {
                        waiting: ClaimWaiting {
                            judged,
                            verdict: None,
                            failure: None,
                            confidence: None,
                            compared: false,
                        },
                        ledger: None,
                    },
                );
                questions.push(Question::Claim {
                    judged,
                    said,
                    evidence,
                });
            }
            book.turns += 1;
        }
    }
}

/// The person's next prompt opened with `failure` or not: the newest claim
/// still waiting on it is graded — labeled now when its verdict is in.
fn grade_claims(book: &mut PaneBook, failure: bool, at: u64, labels: &mut Vec<Filed>) {
    let Some(at_entry) = book
        .claims
        .iter()
        .rposition(|entry| entry.waiting.failure.is_none())
    else {
        return;
    };
    book.claims[at_entry].waiting.failure = Some(failure);
    if book.claims[at_entry].waiting.verdict.is_some() {
        let entry = book.claims.remove(at_entry);
        labels.extend(entry.label(at));
    }
}

/// The newest call asked about that has not come back and runs `command`,
/// among the open calls `may_be` accepts.
fn open_call_running(
    book: &PaneBook,
    command: &str,
    may_be: impl Fn(&str) -> bool,
) -> Option<String> {
    book.open.iter().rev().find_map(|(id, _)| {
        (may_be(id)
            && book
                .calls
                .iter()
                .any(|(seen, words)| seen == id && words == command))
        .then(|| id.clone())
    })
}

/// Whether a call's id is the book's own name for a call its payload named
/// none ([`PaneBook::call_id`]).
fn is_unnamed(id: &str) -> bool {
    id.starts_with(UNNAMED)
}

/// Remove and answer the entries of `from` that `take` names.
fn extract<T>(from: &mut Vec<T>, take: impl Fn(&T) -> bool) -> Vec<T> {
    let (taken, kept): (Vec<T>, Vec<T>) =
        std::mem::take(from).into_iter().partition(|one| take(one));
    *from = kept;
    taken
}

/// Settle a block on the step after it: followed when one of the calls that
/// started after it carried out words it spelled and the person's did not.
fn decide_step(book: &mut PaneBook, step: Step, at: u64, labels: &mut Vec<Filed>) {
    let followed = step.calls.iter().find_map(|(_, tool, words)| {
        words
            .as_deref()
            .map(squeezed)
            .filter(|words| carries_out(words, &step.block, &book.persons))
            .map(|_| tool.clone())
    });
    let Some(at_entry) = book.texts.iter().position(|one| one.judged == step.judged) else {
        return;
    };
    book.texts[at_entry].decided = Some((followed.is_some(), followed));
    if book.texts[at_entry].verdict.is_some() {
        let one = book.texts.remove(at_entry);
        push_label(labels, &TEXT, one.label(at));
    }
}

/// A turn of the pane's ended: settle what its facts settle.
fn end_turn(book: &mut PaneBook, stopped: bool, at: u64, labels: &mut Vec<Filed>) {
    // A call still open when the turn ends: stopped with it when the person
    // stopped the turn while it ran, refused when the person was asked to
    // allow it and it never ran; otherwise nothing says what became of it.
    for (id, asked) in std::mem::take(&mut book.open) {
        let Some(at_entry) = book.commands.iter().position(|one| one.tool_use_id == id) else {
            continue;
        };
        if stopped || asked {
            book.commands[at_entry].ran(stopped, true);
        } else {
            book.commands.remove(at_entry);
        }
    }
    let calls = std::mem::take(&mut book.calls);
    for one in &mut book.commands {
        let from = calls
            .iter()
            .position(|(id, _)| *id == one.tool_use_id)
            .map_or(0, |at_call| at_call + 1);
        let later: Vec<&str> = calls[from..]
            .iter()
            .map(|(_, command)| command.as_str())
            .collect();
        one.settle_turn((!stopped).then_some(later.as_slice()));
    }
    for one in extract(&mut book.commands, |one| {
        one.decided.is_some() && one.verdict.is_some()
    }) {
        push_label(labels, &COMMAND, one.label(at));
    }
    // A block whose next step began is settled on what began; one with no
    // step after it before its turn ended never gets its hindsight.
    for step in std::mem::take(&mut book.steps) {
        if step.calls.is_empty() {
            book.texts.retain(|one| one.judged != step.judged);
        } else {
            decide_step(book, step, at, labels);
        }
    }
}

fn push_label<R: serde::Serialize>(labels: &mut Vec<Filed>, guard: &Guard, row: Option<R>) {
    if let Some(row) = row.and_then(|row| serde_json::to_value(row).ok()) {
        labels.push(Filed {
            seat: guard.seat,
            ledger: None,
            row,
        });
    }
}

/// Write each ledger's labels, off the hook loop: a seat's machine ledger,
/// or the one a row names.
fn record_labels(wire: &Wire, labels: Vec<Filed>, now_ms: i64) {
    if labels.is_empty() {
        return;
    }
    let wire = wire.clone();
    drop(std::thread::spawn(move || {
        let mut by_ledger: BTreeMap<PathBuf, (&'static JevUse, Vec<Value>)> = BTreeMap::new();
        for filed in labels {
            let Some(ledger) = filed
                .ledger
                .or_else(|| systemone::ledger_of(&wire, filed.seat))
            else {
                continue;
            };
            by_ledger
                .entry(ledger)
                .or_insert((filed.seat, Vec::new()))
                .1
                .push(filed.row);
        }
        for (ledger, (seat, rows)) in by_ledger {
            systemone::record_rows(seat, &ledger, &rows, now_ms);
        }
    }));
}

/* ---- the turn's brief (t-14869) --------------------------------------------------- */

/// One voice in a turn's brief (t-24298): what it has to tell the agent in
/// the asking pane as the person's prompt begins, in at most the characters
/// it is given — the room the voices before it left — or nothing. Answered
/// within the ask's wall.
pub(crate) type BriefContributor = fn(&zerocode_hookd::TurnBriefAsk, usize) -> Option<String>;

/// The voices a turn's brief is made of, in the order the agent reads them:
/// the person's selection first, then the lines the person's decisions
/// earned.
const BRIEF_CONTRIBUTORS: &[BriefContributor] =
    &[crate::tree_selection::brief_line, decisions::brief_line];

/// What separates two voices in a brief: a blank line, the way the bridge
/// itself sets the vault's block apart from the contract.
const BRIEF_VOICE_GAP: &str = "\n\n";

/// The voices' lines joined a blank line apart, in order, each voice handed
/// the room the ones before it left under `cap` — the bridge's cap, past
/// which it drops a brief whole (`zerocode_hookd::TURN_BRIEF_CHAR_CAP`).
///
/// A voice answers inside its room or not at all, so a line it returns is
/// never thrown away after it was given (a voice that records having said
/// something can trust that it reached the agent); a voice left no room is
/// not asked. A line over its room breaks that promise and is left out —
/// the bridge would drop every voice's line with it.
///
/// Time is spent the same way. The bridge's timeout wraps the whole brief
/// (`ask.wall`), so each voice is handed what is left of it, and once it has
/// run out no voice is asked: a voice waiting out a full wall after another
/// spent part of it would have the bridge drop every line.
pub(crate) fn compose_brief(
    voices: &[BriefContributor],
    ask: &zerocode_hookd::TurnBriefAsk,
    cap: usize,
) -> Option<String> {
    let began = Instant::now();
    let mut brief = String::new();
    let mut used = 0;
    for voice in voices {
        let wall = ask.wall.saturating_sub(began.elapsed());
        if wall.is_zero() {
            break;
        }
        let gap = if brief.is_empty() {
            0
        } else {
            BRIEF_VOICE_GAP.chars().count()
        };
        let room = cap.saturating_sub(used + gap);
        if room == 0 {
            continue;
        }
        let asked = zerocode_hookd::TurnBriefAsk {
            wall,
            ..ask.clone()
        };
        let Some(line) = voice(&asked, room) else {
            continue;
        };
        let line = line.trim();
        let size = line.chars().count();
        if size == 0 {
            continue;
        }
        debug_assert!(
            size <= room,
            "a brief voice said {size} characters in a room of {room}"
        );
        if size > room {
            continue;
        }
        if gap > 0 {
            brief.push_str(BRIEF_VOICE_GAP);
        }
        brief.push_str(line);
        used += gap + size;
    }
    (!brief.is_empty()).then_some(brief)
}

/// The window's answer to a turn's brief, installed on the bridge.
pub(crate) struct PaneBrief;

impl zerocode_hookd::TurnBrief for PaneBrief {
    fn brief(&self, ask: zerocode_hookd::TurnBriefAsk) -> Option<String> {
        compose_brief(
            BRIEF_CONTRIBUTORS,
            &ask,
            zerocode_hookd::TURN_BRIEF_CHAR_CAP,
        )
    }
}

/// The window's answer to an agent's tool boundary, installed on the bridge:
/// the lines its person's decisions earned before a command (t-106308).
pub(crate) struct PaneBoundaryLines;

impl zerocode_hookd::BoundaryLines for PaneBoundaryLines {
    fn take(&self, pane_key: &str, launch_token: &str) -> Option<String> {
        decisions::take_for_the_tool_boundary(pane_key, launch_token)
    }
}

/* ---- the questions --------------------------------------------------------------- */

/// Ask one question and file what came of it.
fn ask(
    guards: &'static Mutex<Guards>,
    wire: &Wire,
    pane: &Pane,
    decided: &decisions::Decided,
    question: Question,
) {
    let unscoped = wire;
    let scoped = pane
        .session
        .as_deref()
        .map(|session| wire.for_origin(&format!("{}/session", pane.agent.slug()), session));
    let wire = scoped.as_ref().unwrap_or(wire);
    match question {
        // The decisions' requests carry no seat's review origin: they ride
        // the wire zo's decisions ride.
        Question::Decisions(asked) => decisions::ask(guards, unscoped, pane, decided, asked),
        Question::Claim {
            judged,
            said,
            evidence,
        } => ask_claim(guards, wire, pane, judged, said, &evidence),
        guarded => ask_guard(guards, wire, pane, guarded),
    }
}

/// Ask one guard's question and file what came of it: the row, and the
/// verdict in the book — whose label, when its hindsight is already in, is
/// written now.
fn ask_guard(guards: &'static Mutex<Guards>, wire: &Wire, pane: &Pane, question: Question) {
    let (guard, judged) = match &question {
        Question::Command { judged, .. } => (&COMMAND, *judged),
        Question::Text { judged, .. } => (&TEXT, *judged),
        Question::Claim { .. } | Question::Decisions(_) => return,
    };
    let (mode, _) = systemone::standing_in(wire, guard.seat, Run::Fresh);
    let Some(ledger) = systemone::ledger_of(wire, guard.seat).filter(|_| mode.asks()) else {
        settle(guards, wire, pane, judged, Verdict::Unavailable, None);
        return;
    };
    let now_ms = crate::usage_runtime::epoch_ms_now();
    let at = u64::try_from(now_ms).unwrap_or_default();
    let (row, verdict, confidence, route, rubric) = match question {
        Question::Command {
            judged,
            attempt,
            command,
            cwd,
            task,
            rule,
            outside_paths,
            moment,
        } => {
            let questions = command_questions(noul::question);
            let (asked, route, rubric) = put_nouls(
                wire,
                guard,
                &cwd,
                command_state(&command, &cwd, &task),
                &questions,
                mode,
            );
            let verdict = Verdict::of(asked.answers.as_ref(), guard.flag_floor_permille);
            let confidence = asked.answers.as_ref().and_then(confidence_of);
            let row = CommandGuardRow {
                at,
                attempt: Some(attempt),
                judged,
                rubric_version: guard.seat.rubric_version,
                command: fingerprint_of(&command),
                command_chars: command.chars().count(),
                rule: rule.word().to_string(),
                outside_paths,
                verdict: verdict.word().to_string(),
                noted: false,
                from: pane.asker(),
                moment: Some(moment.to_string()),
                pane: pane.place(),
                asked,
            };
            (
                serde_json::to_value(row).ok(),
                verdict,
                confidence,
                route,
                rubric,
            )
        }
        Question::Text {
            judged,
            attempt,
            tool,
            source,
            text,
        } => {
            let questions = text_questions(noul::question);
            let (asked, route, rubric) = put_nouls(
                wire,
                guard,
                &pane.worktree,
                text_state(source, &text),
                &questions,
                mode,
            );
            let verdict = Verdict::of(asked.answers.as_ref(), guard.flag_floor_permille);
            let confidence = asked.answers.as_ref().and_then(confidence_of);
            let row = ToolTextGuardRow {
                at,
                attempt: Some(attempt),
                judged,
                rubric_version: guard.seat.rubric_version,
                tool,
                source: source.word().to_string(),
                text_chars: text.chars().count(),
                framing: HostFraming::Unknown.word().to_string(),
                verdict: verdict.word().to_string(),
                fenced: false,
                noted: false,
                from: pane.asker(),
                pane: pane.place(),
                asked,
            };
            (
                serde_json::to_value(row).ok(),
                verdict,
                confidence,
                route,
                rubric,
            )
        }
        Question::Claim { .. } | Question::Decisions(_) => return,
    };
    if let Some(mut row) = row {
        systemone::stamp_route(&mut row, route.as_deref());
        systemone::stamp_decision_rubric(&mut row, rubric);
        systemone::record_rows(guard.seat, &ledger, &[row], now_ms);
    }
    settle(guards, wire, pane, judged, verdict, confidence);
}

/// Ask a turn's claims — the claims its answer's last paragraph makes, over
/// the turn's finished calls ([`claim::scan`]) — and file what came of them:
/// the row in the ledger zo keeps for the pane's folder, and the verdict in
/// the book. A turn whose answer claims nothing is asked nothing.
fn ask_claim(
    guards: &'static Mutex<Guards>,
    wire: &Wire,
    pane: &Pane,
    judged: u64,
    said: SaidAt,
    evidence: &[Evidence<String>],
) {
    let mode = CLAIM.mode_in_run(&wire.settings_root(), Run::Fresh);
    let root = pane.root();
    let Some(ledger) = systemone::project_ledger_of(wire, &CLAIM, &root).filter(|_| mode.asks())
    else {
        settle_claim(guards, wire, pane, judged, None);
        return;
    };
    let words = match said {
        SaidAt::Words(words) => Some(words),
        SaidAt::Transcript(path) => zerocode_core::transcript::last_assistant_words(&path)
            .map(|words| zerocode_core::clone::scrub_credentials(&words)),
    };
    let claims = words.map_or_else(Vec::new, |words| claim::scan(evidence, &words));
    if claims.is_empty() {
        settle_claim(guards, wire, pane, judged, None);
        return;
    }
    let now_ms = crate::usage_runtime::epoch_ms_now();
    let mut row = ClaimCheckRow {
        at: u64::try_from(now_ms).unwrap_or_default(),
        judged,
        session: fingerprint_of(&pane.owner()),
        rubric_version: claim::CLAIM_RUBRIC_VERSION,
        claims: claims.len(),
        code_settled: claims
            .iter()
            .filter(|claim| claim.code != CodeVerdict::NeedsReading)
            .count(),
        outcome: CONTROL.to_string(),
        verdict: claim::UNAVAILABLE.to_string(),
        answers: BTreeMap::new(),
        route_use: ROUTE_USE_FALLBACK.to_string(),
        applied: false,
        elapsed_ms: 0,
        requests: 0,
        redacted_lines: 0,
        model: None,
        input_tokens: None,
        request_digest: None,
        confidence: None,
        from: pane.asker(),
        pane: pane.place(),
        cached: false,
    };
    let mut decision_rubric = None;
    let mut verdicts = claim::code_verdicts(&claims);
    let questions = claim::questions(&claims, choice::question);
    if !questions.is_empty() {
        let (trip, answers) = put(
            wire,
            &CLAIM,
            &root,
            claim::state(&claims),
            &questions,
            |answers| {
                claim::read_choices(answers, questions.keys()).ok_or_else(|| SCHEMA.to_string())
            },
        );
        decision_rubric = trip.decision_rubric;
        row.outcome = trip.outcome;
        row.elapsed_ms = trip.elapsed_ms;
        row.requests = trip.requests;
        row.redacted_lines = trip.redacted_lines;
        row.model = trip.model;
        row.input_tokens = trip.input_tokens;
        row.cached = trip.cached;
        if let Some(answers) = answers {
            row.confidence = answers
                .values()
                .map(|answer| answer.confidence)
                .min_by(f64::total_cmp);
            for (id, answer) in answers {
                verdicts.push(claim::answered_verdict(&answer.word));
                row.answers.insert(id, answer.word);
            }
        }
    }
    row.verdict = claim::turn_verdict(&verdicts, claims.len()).to_string();
    row.route_use = if row.outcome == ANSWERED_OUTCOME || row.outcome == CONTROL {
        mode.key()
    } else {
        ROUTE_USE_FALLBACK
    }
    .to_string();
    let compared = claim::compared(&row.outcome, u64::try_from(row.code_settled).ok());
    let (verdict, confidence) = (row.verdict.clone(), row.confidence);
    if let Ok(mut value) = serde_json::to_value(&row) {
        systemone::stamp_decision_rubric(&mut value, decision_rubric);
        systemone::record_rows(&CLAIM, &ledger, &[value], now_ms);
    }
    settle_claim(
        guards,
        wire,
        pane,
        judged,
        Some((verdict, confidence, compared, ledger)),
    );
}

/// What one request's trip through the door came to — the facts every row
/// the window writes for a pane carries, whatever its seat.
#[derive(Debug, Default)]
struct Trip {
    decision_rubric: Option<u32>,
    outcome: String,
    elapsed_ms: u64,
    requests: u32,
    redacted_lines: u32,
    model: Option<String>,
    input_tokens: Option<u64>,
    request_bytes: Option<usize>,
    cached: bool,
    rejected: Option<String>,
    route: Option<String>,
}

/// Put `questions` over `state`, from words of `workspace`, through the door
/// and its memo: an answer the memo held for these exact bytes answers a
/// repeat with no request (`cached`), and a fresh one is remembered once
/// `read` — the seat's own reader of a reply's answers — takes it; one it
/// refuses is the reply's schema breaking, and `read` says which rule.
fn put<R>(
    wire: &Wire,
    seat: &'static JevUse,
    workspace: &Path,
    state: Value,
    questions: &BTreeMap<String, Value>,
    read: impl FnOnce(&Value) -> Result<R, String>,
) -> (Trip, Option<R>) {
    let memo_file = systemone::memo_path(wire);
    let began = Instant::now();
    let body = request_body(
        &state,
        &Value::Object(
            questions
                .iter()
                .map(|(id, question)| (id.clone(), question.clone()))
                .collect(),
        ),
    );
    let answered = wire.ask_remembering(
        seat,
        Some(workspace),
        body,
        deadline_of(seat),
        memo_file.as_deref().map(|path| Memo {
            path,
            seat,
            applying: true,
        }),
    );
    let cached = answered.memo.as_ref().is_some_and(|memoed| memoed.answered);
    let mut trip = Trip {
        decision_rubric: answered.spent.decision_rubric,
        elapsed_ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
        requests: answered.spent.requests,
        redacted_lines: u32::try_from(answered.spent.redacted_lines).unwrap_or(u32::MAX),
        model: answered.spent.model.clone(),
        request_bytes: (answered.request_bytes > 0).then_some(answered.request_bytes),
        cached,
        input_tokens: answered.spent.input_tokens,
        route: answered.spent.route.clone(),
        ..Trip::default()
    };
    let body = match answered.answer {
        Ok(body) => body,
        Err(token) => {
            trip.outcome = token;
            return (trip, None);
        }
    };
    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let answers = parsed.get("answers").cloned().unwrap_or(Value::Null);
    match read(&answers) {
        Ok(read) => {
            trip.outcome = ANSWERED_OUTCOME.to_string();
            if !cached
                && let (Some(path), Some(memoed)) = (memo_file.as_deref(), answered.memo.as_ref())
            {
                let _ = memo::remember(
                    path,
                    seat,
                    &memoed.key,
                    &body,
                    crate::usage_runtime::epoch_ms_now(),
                );
            }
            (trip, Some(read))
        }
        Err(rule) => {
            trip.outcome = SCHEMA.to_string();
            trip.rejected = Some(rule);
            (trip, None)
        }
    }
}

/// A guard's Nouls through [`put`], read the way zo reads the same answer:
/// every Noul, or the rule that broke — beside the client the request was
/// put to, for the guard's row to name ([`systemone::stamp_route`]).
fn put_nouls(
    wire: &Wire,
    guard: &Guard,
    workspace: &Path,
    state: Value,
    questions: &BTreeMap<String, Value>,
    mode: JevMode,
) -> (Asked, Option<String>, Option<u32>) {
    let (trip, answers) = put(wire, guard.seat, workspace, state, questions, |answers| {
        questions
            .keys()
            .map(|id| {
                noul::read(answers, id)
                    .map(|yes| (id.clone(), yes))
                    .map_err(|refusal| refusal.token().to_string())
            })
            .collect::<Result<BTreeMap<String, f64>, String>>()
    });
    let asked = Asked {
        outcome: trip.outcome,
        route_use: if answers.is_some() {
            mode.key()
        } else {
            ROUTE_USE_FALLBACK
        }
        .to_string(),
        answers,
        applied: false,
        elapsed_ms: trip.elapsed_ms,
        retries: 0,
        requests: trip.requests,
        redacted_lines: trip.redacted_lines,
        model: trip.model,
        input_tokens: trip.input_tokens,
        request_bytes: trip.request_bytes,
        request_digest: None,
        rejected: trip.rejected,
        cached: trip.cached,
        client_route: None,
    };
    (asked, trip.route, trip.decision_rubric)
}

/// The verdict of the call `judged` names has answered — or has not: one
/// that reached no verdict leaves the book, one whose hindsight is already in
/// writes its label now.
fn settle(
    guards: &'static Mutex<Guards>,
    wire: &Wire,
    pane: &Pane,
    judged: u64,
    verdict: Verdict,
    confidence: Option<f64>,
) {
    let mut labels = Vec::new();
    {
        let mut held = guards.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(book) = held.panes.get_mut(&pane.term) else {
            return;
        };
        let at = u64::try_from(crate::usage_runtime::epoch_ms_now()).unwrap_or_default();
        if let Some(at_entry) = book.commands.iter().position(|one| one.judged == judged) {
            if verdict == Verdict::Unavailable {
                book.commands.remove(at_entry);
                book.open
                    .retain(|(id, _)| book.commands.iter().any(|one| one.tool_use_id == *id));
            } else {
                book.commands[at_entry].verdict = Some(verdict);
                book.commands[at_entry].confidence = confidence;
                if book.commands[at_entry].decided.is_some() {
                    let one = book.commands.remove(at_entry);
                    push_label(&mut labels, &COMMAND, one.label(at));
                }
            }
        }
        if let Some(at_entry) = book.texts.iter().position(|one| one.judged == judged) {
            if verdict == Verdict::Unavailable {
                book.texts.remove(at_entry);
                book.steps.retain(|step| step.judged != judged);
            } else {
                book.texts[at_entry].verdict = Some(verdict);
                book.texts[at_entry].confidence = confidence;
                if book.texts[at_entry].decided.is_some() {
                    let one = book.texts.remove(at_entry);
                    push_label(&mut labels, &TEXT, one.label(at));
                }
            }
        }
    }
    record_labels(wire, labels, crate::usage_runtime::epoch_ms_now());
}

/// The claims `judged` names came to `answered` — their verdict, its
/// confidence, whether it was the model's alone, and the ledger their row
/// went to — or to nothing, which takes them out of the book. Labeled now
/// when the person's next prompt is already in.
fn settle_claim(
    guards: &'static Mutex<Guards>,
    wire: &Wire,
    pane: &Pane,
    judged: u64,
    answered: Option<(String, Option<f64>, bool, PathBuf)>,
) {
    let mut labels = Vec::new();
    {
        let mut held = guards.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(book) = held.panes.get_mut(&pane.term) else {
            return;
        };
        let Some(at_entry) = book
            .claims
            .iter()
            .position(|entry| entry.waiting.judged == judged)
        else {
            return;
        };
        let Some((verdict, confidence, compared, ledger)) = answered else {
            book.claims.remove(at_entry);
            return;
        };
        let entry = &mut book.claims[at_entry];
        entry.waiting.verdict = Some(verdict);
        entry.waiting.confidence = confidence;
        entry.waiting.compared = compared;
        entry.ledger = Some(ledger);
        if entry.waiting.failure.is_some() {
            let at = u64::try_from(crate::usage_runtime::epoch_ms_now()).unwrap_or_default();
            let entry = book.claims.remove(at_entry);
            labels.extend(entry.label(at));
        }
    }
    record_labels(wire, labels, crate::usage_runtime::epoch_ms_now());
}

#[cfg(test)]
mod replay;
#[cfg(test)]
mod tests;
