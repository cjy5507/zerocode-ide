//! t-221555: the ledger is opened behind the window, and who asks for it
//! meanwhile waits — or, on the main thread, is told it is not open yet.
//!
//! The gates here are the tests' own: this binary shares one open window, and
//! shutting that window's gate would hold every other test. The opening run
//! whole, with the window's gate, is `boot_profile`'s measurement.

use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use super::super::{AUTHORITY_DIR, AUTHORITY_STORE_FILE, LedgerGate, Prepared, StillOpening};
use super::*;

/// Long enough for anything that is going to happen to have happened.
const PATIENCE: Duration = Duration::from_secs(20);

fn a_gate() -> &'static LedgerGate {
    Box::leak(Box::new(LedgerGate::new()))
}

/// A data root whose authority store is a file on the disk.
fn a_root_with_a_ledger(name: &str) -> Prepared {
    let root = std::env::temp_dir().join(format!("ledger-opening-{name}-{}", std::process::id()));
    let vault = root.join(AUTHORITY_DIR);
    std::fs::create_dir_all(&vault).expect("the vault");
    std::fs::write(vault.join(AUTHORITY_STORE_FILE), b"rows").expect("the store");
    Prepared {
        local_data_root: root.clone(),
        root,
        vault,
        legacy: None,
    }
}

#[test]
fn a_window_that_opens_no_ledger_keeps_nobody_waiting() {
    let gate = a_gate();
    assert!(gate.pass(true));
    assert!(gate.pass(false));
}

#[test]
fn who_asks_while_the_ledger_opens_waits_and_the_main_thread_is_told_it_is_not_open() {
    let gate = a_gate();
    gate.shut();
    assert!(
        !gate.pass(false),
        "the main thread was told the ledger is open"
    );
    let (said, heard) = channel();
    let asking = std::thread::spawn(move || said.send(gate.pass(true)).expect("the answer"));
    assert_eq!(
        heard.recv_timeout(Duration::from_millis(80)),
        Err(RecvTimeoutError::Timeout),
        "an answer came before the ledger was open"
    );
    gate.open();
    assert_eq!(heard.recv_timeout(PATIENCE), Ok(true));
    asking.join().expect("the asker");
}

/// The page's commands run on the async runtime's few threads. A handful of
/// early questions about the ledger must not hold back the commands the first
/// paint needs.
#[test]
fn a_wait_inside_the_async_runtime_leaves_its_thread_to_the_others() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .build()
        .expect("a runtime");
    let gate = a_gate();
    gate.shut();
    let waiting = runtime.spawn(async move { gate.pass(true) });
    let (said, heard) = channel();
    runtime.spawn(async move { said.send(()) });
    let answered = heard.recv_timeout(PATIENCE).is_ok();
    // Before the assertion: a runtime whose thread still waits never ends.
    gate.open();
    assert!(answered, "one waiting question held the whole runtime");
    assert!(runtime.block_on(waiting).expect("the waiter"));
}

/// "There is no ledger" is the answer that wakes a conversation twice. An
/// opening that died is a ledger on the disk this window could not read.
#[test]
fn an_opening_that_dies_says_the_ledger_is_unread_and_lets_everybody_through() {
    let prepared = a_root_with_a_ledger("dies");
    let gate = a_gate();
    // The word a stand-down leaves on this thread goes with this guard.
    let _said_here = Degraded;
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _opening = StillOpening::begin(gate, &prepared);
        assert!(!gate.pass(false), "the gate stood open during the opening");
        panic!("the store broke");
    }));
    assert!(died.is_err());
    assert!(
        gate.pass(false),
        "who waited for a dead opening waits forever"
    );
    let stood = stood_down_here().expect("the window stood down");
    assert!(
        stood.said.contains("its opening ended before it was done"),
        "{}",
        stood.said
    );
    assert_eq!(stood.unread.as_deref(), Some(stood.said.as_str()));
    let _ = std::fs::remove_dir_all(&prepared.root);
}

#[test]
fn an_opening_that_ended_stands_nothing_down() {
    let prepared = a_root_with_a_ledger("ends");
    let gate = a_gate();
    let _said_here = Degraded;
    let mut opening = StillOpening::begin(gate, &prepared);
    opening.settled = true;
    drop(opening);
    assert!(gate.pass(false));
    assert!(stood_down_here().is_none());
    let _ = std::fs::remove_dir_all(&prepared.root);
}
