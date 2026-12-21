//! The provider's rest in the window's wire (t-200652): an answer that names a
//! wait holds every seat but the walk's until it has passed, and what the
//! provider answers next ends it. Every case asks a loopback endpoint of its
//! own; no request leaves the machine.
//!
//! The cases read only what the wire answers and what the endpoint heard, so
//! they say the same of a wire that keeps no rest: that is the red they were
//! written against.

use std::time::Duration;

use serde_json::json;
use zerocode_core::jev::{COMMAND_GUARD, DESKTOP, JevUse, STALL};

use super::*;

const LIMITED_FOR_TWO_MINUTES: &str = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 120";
const LIMITED_WITH_NO_WAIT: &str = "HTTP/1.1 429 Too Many Requests";
const ANSWERED: &str = "HTTP/1.1 200 OK";

fn an_answer() -> String {
    json!({"model": ANSWERING_VERSION, "answers": {},
           "usage": {"input_tokens": 1, "output_tokens": 0}})
    .to_string()
}

/// A zo home consenting to one workspace, with the two seats that ask in the
/// background and the walk's own switched on.
struct Machine {
    home: tempfile::TempDir,
    workspace: tempfile::TempDir,
    wire: Wire,
}

impl Machine {
    fn at(endpoint: &Endpoint) -> Self {
        let home = tempfile::tempdir().expect("a zo home");
        let workspace = tempfile::tempdir().expect("a workspace");
        let settings = home.path().join("settings.json");
        std::fs::write(
            &settings,
            zerocode_core::jev::fixtures::with(
                json!({"smart": {"jev": {"workspaces": [door::resolved_path(workspace.path())]}}}),
                &[&COMMAND_GUARD, &STALL, &DESKTOP],
            )
            .to_string(),
        )
        .expect("settings");
        let wire = Wire::at(&endpoint.base(), "test-key", Some(settings));
        Self {
            home,
            workspace,
            wire,
        }
    }

    fn ask(&self, seat: &JevUse) -> Asked {
        self.wire.ask(
            seat,
            Some(self.workspace.path()),
            request_body(&json!({"screen": "a quiet pane"}), &json!({})),
            Duration::from_secs(5),
        )
    }

    /// The requests the door counted today.
    fn counted(&self) -> u64 {
        count::sent(&count::requests_path(self.home.path(), &today()))
    }
}

/// The provider answers `429` with the time its quota is back. Every seat of
/// the window but the walk's is refused `resting` from then on: nothing is
/// sent and nothing is counted. The walk probes, because a person waits on it.
#[test]
fn a_wait_the_provider_named_holds_every_seat_of_the_window_but_the_walks() {
    let endpoint = Endpoint::serving(LIMITED_FOR_TWO_MINUTES, "{}".to_string(), 0);
    let machine = Machine::at(&endpoint);

    let first = machine.ask(&COMMAND_GUARD);
    assert_eq!(first.answer, Err(RATE_LIMITED.to_string()));
    assert_eq!(first.spent.requests, 1);
    assert_eq!(first.spent.retry_after_ms, Some(120_000));
    assert_eq!(endpoint.count(), 1);
    let counted = machine.counted();
    assert_eq!(counted, 1);

    for seat in [&COMMAND_GUARD, &STALL] {
        let held = machine.ask(seat);
        assert_eq!(
            held.answer,
            Err(Refused::Resting.token().to_string()),
            "{}",
            seat.id
        );
        assert_eq!(held.spent.requests, 0, "{}: nothing is sent", seat.id);
    }
    assert_eq!(endpoint.count(), 1, "the endpoint heard nothing more");
    assert_eq!(machine.counted(), counted, "a resting seat is not counted");

    let walk = machine.ask(&DESKTOP);
    assert_eq!(walk.answer, Err(RATE_LIMITED.to_string()));
    assert_eq!(walk.spent.requests, 1, "the walk probes through the rest");
    assert_eq!(
        walk.spent.retry_after_ms,
        Some(120_000),
        "and hears the wait itself"
    );
    assert_eq!(endpoint.count(), 2);
}

/// What the provider answers to the walk's probe ends the rest: the seats
/// that were held ask again the moment it answers.
#[test]
fn an_answer_to_the_walks_probe_ends_the_rest() {
    let endpoint = Endpoint::answering_in_turn(
        &[LIMITED_FOR_TWO_MINUTES, ANSWERED],
        |_: &str| an_answer(),
        0,
    );
    let machine = Machine::at(&endpoint);

    assert_eq!(
        machine.ask(&STALL).answer,
        Err(RATE_LIMITED.to_string()),
        "the quota is spent"
    );
    assert_eq!(
        machine.ask(&COMMAND_GUARD).answer,
        Err(Refused::Resting.token().to_string())
    );
    assert_eq!(endpoint.count(), 1);

    assert!(
        machine.ask(&DESKTOP).answer.is_ok(),
        "the provider answers the walk"
    );
    assert!(
        machine.ask(&COMMAND_GUARD).answer.is_ok(),
        "and the seats ask again"
    );
    assert_eq!(endpoint.count(), 3);
}

/// A refusal that names no wait says nothing of how long to be quiet: the
/// seats go on asking, as they did.
#[test]
fn a_refusal_that_named_no_wait_holds_nothing() {
    let endpoint = Endpoint::serving(LIMITED_WITH_NO_WAIT, "{}".to_string(), 0);
    let machine = Machine::at(&endpoint);

    assert_eq!(machine.ask(&STALL).answer, Err(RATE_LIMITED.to_string()));
    assert_eq!(
        machine.ask(&COMMAND_GUARD).answer,
        Err(RATE_LIMITED.to_string())
    );
    assert_eq!(endpoint.count(), 2);
}

/// A seat the person switched off is refused for that, and says so, whatever
/// the provider asked: the rest is the last question the door asks.
#[test]
fn a_seat_that_is_off_says_off_before_it_says_resting() {
    let endpoint = Endpoint::serving(LIMITED_FOR_TWO_MINUTES, "{}".to_string(), 0);
    let machine = Machine::at(&endpoint);
    assert_eq!(machine.ask(&STALL).answer, Err(RATE_LIMITED.to_string()));

    let settings = machine.home.path().join("settings.json");
    std::fs::write(
        &settings,
        zerocode_core::jev::fixtures::with(
            json!({"smart": {"jev": {"workspaces": [door::resolved_path(machine.workspace.path())]}}}),
            &[&COMMAND_GUARD, &DESKTOP],
        )
        .to_string(),
    )
    .expect("settings without the stall seat");
    assert_eq!(
        machine.ask(&STALL).answer,
        Err(Refused::Off.token().to_string())
    );
    assert_eq!(endpoint.count(), 1);
}
