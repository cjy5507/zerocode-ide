//! A synthetic profile sized like a long-lived machine, for measuring a boot
//! (t-20078). Test-only: it is the reproduction's data maker, not product code.
//!
//! It writes into a folder NAMED BY THE CALLER and nowhere else — never the
//! person's state folders. The harness points `HOME` (and the ledger's own
//! data-root variable) at that folder before it starts a window, so the
//! window reads the synthetic files and the person's are not on any road.
//!
//! The sizes are the ones the slow restarts had — the ledger's of 2026-12-24
//! (t-221555), the terminals' of 2026-10-01 — named below so nobody has to
//! remember why a number is what it is. Rows and bytes were counted; nothing
//! of what the rows say was read.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use zerocode_core::orchestration::{
    AckedRow, DispatchRow, InboxRow, Ledger, MessageKind, MessageRow, ServedAnswer, ServedRow,
    TaskRow, Text, WorkerRow,
};

use crate::pane_layout::{PaneNode, SplitDirection, TabLayout, WakeAgent};

/// The folder the profile is written into. Unset means the test does nothing:
/// a plain `cargo test` must never write a profile anywhere.
const PROFILE_DIR_ENV: &str = "ZEROCODE_BOOT_PROFILE_DIR";

/// The workspaces (colon-separated, existing checkouts) the layouts are filed
/// under. The harness makes them; the generator only names them in the file.
const PROFILE_WORKTREES_ENV: &str = "ZEROCODE_BOOT_PROFILE_WORKTREES";

/// What the 2026-12-24 machine's ledger held: a store of 130 MB that took 0.9
/// to 2.8 s to open. Most of it is letters, read and acknowledged long ago.
const LEDGER_RUNS: usize = 218;
const LEDGER_TASKS: usize = 4_445;
const LEDGER_LETTERS: usize = 68_700;
const LEDGER_RECEIPTS: usize = 9_970;

/// Bytes in one row's longest text, on average: a letter's body, a task's
/// spec, a worker's archived screen, a receipt's kept answer.
const LETTER_BYTES: usize = 516;
const SPEC_BYTES: usize = 4_100;
const ARCHIVE_BYTES: usize = 2_500;
const RECEIPT_BYTES: usize = 250;

/// Letters one acknowledgement spent: 68,700 over the 25,900 it kept.
const LETTERS_PER_ACK: usize = 3;

/// Terminals with stored scrollback across all workspaces: the person's
/// restart put back about twenty.
const TERMINALS: usize = 20;

/// Scrollback kept per terminal: pane-layouts.json was 4.8 MB over about
/// twenty terminals, so roughly 250 KB each once the escapes are spelled in
/// JSON — under the capture's own cap ([`zerocode_pty::SCROLLBACK_BUFFER_BYTE_LIMIT`]), which the file
/// would otherwise drop on read.
const SCROLLBACK_BYTES_PER_TERMINAL: usize = 180 * 1024;

/// Leaves in one synthetic tab: two side by side, the common split.
const LEAVES_PER_TAB: usize = 2;

/// A line of scrollback with a colour change in it, repeated: terminal
/// output is mostly short coloured lines, and the escape bytes are what make
/// the stored text and its replay cost like the real thing.
const SCROLLBACK_LINE: &str =
    "\u{1b}[32m✔\u{1b}[0m build step finished in 1.2s \u{1b}[2m(cached)\u{1b}[0m\r\n";

fn scrollback() -> String {
    SCROLLBACK_LINE
        .repeat(SCROLLBACK_BYTES_PER_TERMINAL / SCROLLBACK_LINE.len() + 1)
        .chars()
        .take(SCROLLBACK_BYTES_PER_TERMINAL)
        .collect()
}

/// The programs the conversations were running, alternated: the person's
/// restart woke a mix, and each wake is one more process the boot starts.
const WAKE_AGENTS: [&str; 2] = ["claude", "codex"];

/// A session id in the shape the wake accepts (a UUID); the number makes each
/// tab's conversation its own.
fn session_id(number: usize) -> String {
    format!("00000000-0000-4000-8000-{number:012}")
}

fn tab(number: usize, awake: bool, buffers: usize) -> TabLayout {
    let agent = WAKE_AGENTS[number % WAKE_AGENTS.len()];
    TabLayout {
        id: None,
        root: PaneNode::Split {
            direction: SplitDirection::Vertical,
            first: Box::new(PaneNode::Leaf),
            second: Box::new(PaneNode::Leaf),
            ratio: None,
        },
        titles: HashMap::new(),
        names: HashMap::new(),
        agents: HashMap::from([(
            0,
            WakeAgent {
                agent: agent.to_string(),
                key: "session_id".to_string(),
                id: session_id(number),
                transcript_path: None,
                interrupted: false,
            },
        )]),
        running: HashMap::from([(0, agent.to_string())]),
        active: 0,
        expanded: None,
        pinned: false,
        focused: false,
        terms: HashMap::new(),
        buffers: (0..buffers.min(LEAVES_PER_TAB))
            .map(|leaf| (leaf, scrollback()))
            .collect(),
        owed: Vec::new(),
        awake,
    }
}

/// The layouts file's content: every terminal's scrollback spread over the
/// named workspaces, tabs after the first standing awake so the boot's
/// "put back the workspaces behind" road has work too.
fn layouts(worktrees: &[String]) -> HashMap<String, Vec<TabLayout>> {
    let mut filed: HashMap<String, Vec<TabLayout>> = HashMap::new();
    let tabs = TERMINALS.div_ceil(LEAVES_PER_TAB);
    for at in 0..tabs {
        let worktree = worktrees[at % worktrees.len()].clone();
        filed
            .entry(worktree)
            .or_default()
            .push(tab(at, at >= worktrees.len(), LEAVES_PER_TAB));
    }
    filed
}

/// `at`, spelled out to `bytes` characters: every row its own text.
fn words(at: usize, bytes: usize) -> Text {
    Text::from(format!("{at:0>bytes$}"))
}

/// A state or a kind by the word the ledger stores it under.
fn named<T: serde::de::DeserializeOwned>(word: &str) -> T {
    serde_json::from_value(serde_json::Value::from(word)).expect("a word the ledger stores")
}

/// The runs, each with its finished tasks, their workers and their read mail.
/// Laid down as rows and put through the ledger's own [`Ledger::rebuild`]: one
/// verb for each of 90,000 of them would be minutes of planning.
fn ledger(now_ms: i64) -> Ledger {
    let mut ledger = Ledger::new();
    for at in 0..LEDGER_RUNS {
        ledger.create_run(&format!("boot-profile-{at}"), now_ms);
    }
    let mut rows = ledger.export();
    let runs: Vec<String> = rows.runs.iter().map(|run| run.id.clone()).collect();
    let mut next = rows.next_id;
    let mut mint = |prefix: &str| {
        next += 1;
        format!("{prefix}{next}")
    };
    for at in 0..LEDGER_TASKS {
        let run = &runs[at % runs.len()];
        let (task, worker, dispatch) = (mint("t-"), mint("w-"), mint("dp-"));
        rows.tasks.push(TaskRow {
            run: run.clone(),
            id: task.clone(),
            spec: words(at, SPEC_BYTES),
            title: Text::from(format!("slice {at}")),
            deps: Vec::new(),
            parent: None,
            status: named("completed"),
            result: words(at, LETTER_BYTES),
            failures: 0,
            created_ms: now_ms,
            result_author: None,
            closed: None,
        });
        rows.workers.push(WorkerRow {
            run: run.clone(),
            id: worker.clone(),
            team: "boot-profile".to_string(),
            agent: "claude".to_string(),
            pane: format!("%{}", at + 2),
            started_by: None,
            state: named("released"),
            started_ms: now_ms,
            dispatch: None,
            model: None,
            effort: None,
            written_superseded: None,
            session: None,
            ready_by_ms: None,
            hook_unreachable_since_ms: None,
            pane_missing_since_ms: None,
            taken_over: false,
            checkout: None,
            in_worktree: false,
            quiet_at: None,
            archive: Some(words(at, ARCHIVE_BYTES)),
            adopted_by: None,
            on_quota_wall: None,
            quota_wait: false,
            exit_unconfirmed: None,
        });
        rows.dispatches.push(DispatchRow {
            run: run.clone(),
            id: dispatch,
            task,
            worker,
            started_ms: now_ms,
            ended_ms: Some(now_ms),
            succeeded: Some(true),
            retry_of: None,
            remote: None,
            source: None,
            session_history: None,
        });
    }
    for (at, run) in runs.iter().enumerate() {
        let address = format!("run:{run}");
        let letters = LEDGER_LETTERS / LEDGER_RUNS + usize::from(at < LEDGER_LETTERS % LEDGER_RUNS);
        let ids: Vec<String> = (0..letters).map(|_| mint("m-")).collect();
        for (letter, id) in ids.iter().enumerate() {
            rows.messages.push(MessageRow {
                run: run.clone(),
                id: id.clone(),
                from: "worker:w-boot-profile".to_string(),
                to: address.clone(),
                kind: MessageKind::Status,
                body: words(letter, LETTER_BYTES),
                subject: Text::default(),
                priority: Default::default(),
                payload: Text::default(),
                thread: None,
                task: None,
                dispatch: None,
                author_seat: None,
                from_run: None,
                room: None,
                created_ms: now_ms,
            });
        }
        let acks = ids.chunks(LETTERS_PER_ACK).len();
        for (seq, batch) in ids.chunks(LETTERS_PER_ACK).enumerate() {
            rows.acked.push(AckedRow {
                run: run.clone(),
                address: address.clone(),
                delivery: mint("d-"),
                messages: Some(batch.to_vec()),
                seq: u32::try_from(seq).expect("an acknowledgement's turn"),
                current: seq + 1 == acks,
            });
        }
        rows.inboxes.push(InboxRow {
            run: run.clone(),
            address,
            pending: Vec::new(),
            open: None,
        });
    }
    for at in 0..LEDGER_RECEIPTS {
        rows.served.push(ServedRow {
            caller: Some(Text::from("boot-profile")),
            request: Text::from(format!("request-{at}")),
            answer: ServedAnswer::Inline(format!("{at:0>RECEIPT_BYTES$}")),
            fingerprint: Some(Text::from(format!("{at:0>64}"))),
            verb: None,
            filed_ms: Some(now_ms),
            expired: false,
        });
    }
    rows.next_id = next + 1;
    Ledger::rebuild(rows).expect("the synthetic ledger adds up")
}

fn target() -> Option<PathBuf> {
    std::env::var_os(PROFILE_DIR_ENV)
        .filter(|named| !named.is_empty())
        .map(PathBuf::from)
}

fn write_profile(dir: &Path, worktrees: &[String]) {
    std::fs::create_dir_all(dir).expect("profile folder");
    let layouts = serde_json::to_vec(&layouts(worktrees)).expect("layouts");
    std::fs::write(
        dir.join(crate::app_paths::artifact_file::PANE_LAYOUTS),
        layouts,
    )
    .expect("layouts file");
    let ledger = serde_json::to_vec(&ledger(crate::now_epoch_ms())).expect("ledger");
    std::fs::write(dir.join("orchestration.json"), ledger).expect("ledger file");
}

#[test]
#[ignore = "writes a profile into ZEROCODE_BOOT_PROFILE_DIR; the boot harness runs it"]
fn writes_the_synthetic_boot_profile() {
    let Some(dir) = target() else {
        panic!("{PROFILE_DIR_ENV} names the folder the profile is written into");
    };
    let worktrees: Vec<String> = std::env::var(PROFILE_WORKTREES_ENV)
        .unwrap_or_default()
        .split(':')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect();
    assert!(
        !worktrees.is_empty(),
        "{PROFILE_WORKTREES_ENV} names the checkouts"
    );
    write_profile(&dir, &worktrees);
}

/// What opening that ledger costs, step by step and without a window — and,
/// because it needs a process whose ledger nothing else reads, the one run of
/// the opening as the window makes it: the caller goes on at once, and who
/// asks meanwhile is answered by the opened ledger. The first run in a folder
/// moves the ledger file into the store; the runs after it are ordinary boots.
#[test]
#[ignore = "a measurement: opens the profile's ledger and prints the steps"]
fn measures_the_ledgers_open() {
    let dir = target().unwrap_or_else(|| panic!("{PROFILE_DIR_ENV} names the profile"));
    super::begin();
    super::step("open_began");
    let (told, opened) = std::sync::mpsc::channel();
    crate::orchestration::open_behind_the_window(&dir, crate::now_epoch_ms(), move |_| {
        let _ = told.send(());
    });
    super::step("open_handed_off");
    assert!(
        crate::orchestration::ledger_revision().is_some(),
        "who asked while the ledger opened was told there is none"
    );
    super::step("asker_answered");
    opened.recv().expect("the opening's own last word");
    let steps = super::recorder()
        .timeline
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .to_json()["steps"]
        .take();
    assert!(
        steps["ledger_last_window_settled"].is_number(),
        "the profile's ledger did not open: {steps}"
    );
    println!("ledger-open {steps}");
}

#[test]
fn the_ledger_is_sized_like_the_machine_it_stands_for() {
    let ledger = ledger(1);
    let rows = ledger.export();
    assert_eq!(rows.runs.len(), LEDGER_RUNS);
    assert_eq!(rows.tasks.len(), LEDGER_TASKS);
    assert_eq!(rows.messages.len(), LEDGER_LETTERS);
    assert_eq!(rows.served.len(), LEDGER_RECEIPTS);
}

#[test]
fn the_profile_is_sized_like_the_machine_it_stands_for() {
    let filed = layouts(&["/synthetic/one".to_string(), "/synthetic/two".to_string()]);
    let terminals: usize = filed.values().flatten().map(|tab| tab.buffers.len()).sum();
    assert_eq!(terminals, TERMINALS);
    let bytes = serde_json::to_vec(&filed).expect("layouts").len();
    // 4.8 MB on the machine; within a fifth of it is "like".
    assert!(
        (3_800_000..=5_800_000).contains(&bytes),
        "layouts are {bytes} bytes"
    );
    assert!(
        filed.values().flatten().all(|tab| tab
            .buffers
            .values()
            .all(|held| held.len() <= zerocode_pty::SCROLLBACK_BUFFER_BYTE_LIMIT)),
        "a buffer past the capture's cap is dropped on read"
    );
}
