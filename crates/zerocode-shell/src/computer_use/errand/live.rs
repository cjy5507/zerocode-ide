//! The judge behind [`super::ActionJudge`] that actually asks
//! (docs/design/jev-browser-action-20260917.md §2.1): a stopped walk's
//! question, sent down the window's one System One wire
//! ([`crate::systemone`]) and read back through the question that was asked.
//!
//! The question, the answer space and every validation rule come from
//! `zerocode_core::browser_action`; the socket, the deadline, the failure words
//! and the Jev door every request passes are the wire's. This file holds the
//! browser row's name for the request and nothing else.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use zerocode_core::branching::BranchAsk;
use zerocode_core::jev::door::JevSettings;
use zerocode_core::jev::{BRANCHING, BRANCHING_APPLY_DEADLINE_MS, JevUse, Run};
use zerocode_core::screen_action::ActionAsk;

use super::{ACTION_DEADLINE, ActionJudge, Compared, Done, Judged, Pending, Spent};
use crate::api_routers::RouterKeys;
use crate::systemone::{SCHEMA, Wire, request_body};

/// What a successful body says about the question, or why it says nothing.
/// Every shape rule is `browser_action`'s: this reads the envelope and hands
/// the answers straight to the question that was asked.
#[must_use]
pub fn read_body(ask: &ActionAsk, body: &str) -> Judged {
    let Ok(parsed) = serde_json::from_str::<Value>(body) else {
        return Judged::Refused(SCHEMA.to_string());
    };
    let Some(answers) = parsed.get("answers") else {
        return Judged::Refused(SCHEMA.to_string());
    };
    match ask.read_all(answers) {
        Ok(read) => Judged::Chose(read),
        // An answer that broke one of the closed choice's rules is refused by
        // THAT rule's own word. One word for every refusal puts the cause out
        // of reach of the row that records it, and the cause is the row's
        // whole value: a sum the wire's rounding explains and an option nobody
        // offered are not the same event, and only one of them is ours to fix.
        Err(why) => Judged::Refused(why.token().to_string()),
    }
}

/// The request body, as the endpoint takes it.
#[must_use]
pub fn request_of(ask: &ActionAsk) -> Value {
    request_body(&ask.state, &ask.questions)
}

/// What a successful body says about a forked step's comparison, read the
/// way [`read_body`] reads a press: the envelope here, every shape rule the
/// question's own ([`BranchAsk::read`]).
#[must_use]
pub fn read_compared(ask: &BranchAsk, body: &str) -> Compared {
    let Ok(parsed) = serde_json::from_str::<Value>(body) else {
        return Compared::Refused(SCHEMA.to_string());
    };
    let Some(answers) = parsed.get("answers") else {
        return Compared::Refused(SCHEMA.to_string());
    };
    match ask.read(answers) {
        Ok(choice) => Compared::Chose(choice),
        Err(why) => Compared::Refused(why.token().to_string()),
    }
}

/// Where a test points the door: zo's settings file and the workspace the
/// stopped walk runs for.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doorway {
    pub settings: Option<PathBuf>,
    pub workspace: Option<PathBuf>,
    pub seat: &'static JevUse,
}

#[cfg(test)]
impl Default for Doorway {
    fn default() -> Self {
        Self {
            settings: None,
            workspace: None,
            seat: &zerocode_core::jev::BROWSER,
        }
    }
}

/// The judge that actually asks. Built once per walk, so a walk that is
/// barred or never asks does not read the keychain at all.
pub struct LiveJudge {
    wire: Wire,
    /// The workspace the walk runs for — the folder it was asked from, as the
    /// Computer Use door said it; `None` consents to nothing.
    workspace: Option<PathBuf>,
    /// The Jev use table's row for the surface being walked: whose consent
    /// the door checks, and whose ledger the row lands in.
    seat: &'static JevUse,
    spent: Option<Spent>,
    /// Whether the walk repeats one walked before (t-6385): what the Jev
    /// table says a use stands at then ([`zerocode_core::jev::JevUse::repeat`]).
    run: Run,
    /// A walk never carries a choice across a change of the person's model pin.
    model: String,
}

impl LiveJudge {
    /// Read the key the settings pane keeps; the door reads zo's settings file
    /// for the walk's `workspace`, and `seat` is the surface's own row.
    #[must_use]
    pub fn new(keys: &dyn RouterKeys, workspace: Option<&Path>, seat: &'static JevUse) -> Self {
        Self::over(Wire::new(keys), workspace, seat)
    }

    /// The same judge asking down `wire`: the window's reads zo's own settings
    /// ([`Self::new`]); a test hands it a wire over a file of its own.
    #[must_use]
    pub(crate) fn over(wire: Wire, workspace: Option<&Path>, seat: &'static JevUse) -> Self {
        // The walk's first look is longer than a handshake: connect now,
        // so the first question pays for its answer alone.
        wire.warm();
        let model = JevSettings::from_root(&wire.settings_root())
            .resolved()
            .model;
        Self {
            wire,
            workspace: workspace.map(Path::to_path_buf),
            seat,
            spent: None,
            run: Run::Fresh,
            model,
        }
    }

    /// The same judge, asking in `run` — a recipe walked again, a walk its
    /// caller marked as a replay — so the uses the Jev table moves in a
    /// repeated run stand where it says (t-6385).
    #[must_use]
    pub const fn in_run(mut self, run: Run) -> Self {
        self.run = run;
        self
    }

    /// A judge pointed at one origin with one key, behind the door `doorway`
    /// names — how a test crosses a real socket.
    #[cfg(test)]
    #[must_use]
    pub fn at(base: &str, key: &str, doorway: Doorway) -> Self {
        let wire = Wire::at(base, key, doorway.settings);
        let model = JevSettings::from_root(&wire.settings_root())
            .resolved()
            .model;
        Self {
            wire,
            workspace: doorway.workspace,
            seat: doorway.seat,
            spent: None,
            run: Run::Fresh,
            model,
        }
    }

    /// Whether this judge can ask at all — what a caller reads to skip a look
    /// it would only throw away.
    #[must_use]
    pub fn armed(&self) -> bool {
        self.wire.armed()
    }

    /// The wire this walk asks down, for the two questions the caller has to
    /// answer from the same settings file and the same config home the
    /// questions go through: whether the seat is acting
    /// ([`crate::systemone::applies`]) and where its ledger lives
    /// ([`super::write_rows`]). Borrowed rather than built a second time —
    /// two wires could read the settings at two different moments and have
    /// a walk press on one answer while recording under the other.
    #[must_use]
    pub const fn wire(&self) -> &Wire {
        &self.wire
    }

    /// The question, down the wire.
    fn choose_plain(&mut self, ask: &ActionAsk, deadline: Instant) -> Judged {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Judged::Refused(crate::systemone::TIMEOUT.to_string());
        }
        let asked = self
            .wire
            .ask(self.seat, self.workspace.as_deref(), request_of(ask), left);
        self.spent = Some(asked.spent);
        match asked.answer {
            Ok(body) => read_body(ask, &body),
            Err(token) => Judged::Refused(token),
        }
    }
}

impl LiveJudge {
    /// This judge's twin for a thread of its own: the same wire, workspace
    /// and seat, with nothing yet asked — what a question begun ahead of the
    /// walk runs on ([`ActionJudge::begin`]).
    fn twin(&self) -> Self {
        Self {
            wire: self.wire.clone(),
            workspace: self.workspace.clone(),
            seat: self.seat,
            spent: None,
            run: self.run,
            model: self.model.clone(),
        }
    }
}

impl ActionJudge for LiveJudge {
    fn permits_application(&self) -> bool {
        JevSettings::from_root(&self.wire.settings_root())
            .resolved()
            .model
            == self.model
            && self.wire.permits_workspace_now(self.workspace.as_deref())
            && crate::systemone::applies_in(&self.wire, self.seat, self.run)
    }

    fn branching_now(&self, configured: super::Branching) -> super::Branching {
        if !configured.mode.asks() {
            return configured;
        }
        let mode = BRANCHING.mode_in(&self.wire.settings_root());
        super::Branching {
            mode,
            acting: configured.acting
                && self.permits_application()
                && crate::systemone::applies(&self.wire, &BRANCHING),
            act_line: configured.act_line,
        }
    }

    fn choose(&mut self, ask: &ActionAsk) -> Judged {
        self.choose_within(ask, ACTION_DEADLINE)
    }

    fn choose_within(&mut self, ask: &ActionAsk, left: Duration) -> Judged {
        self.spent = None;
        let left = left.min(ACTION_DEADLINE);
        if left.is_zero() {
            return Judged::Refused(crate::systemone::TIMEOUT.to_string());
        }
        self.choose_plain(ask, Instant::now() + left)
    }

    fn begin(&mut self, ask: &ActionAsk) -> Option<Pending> {
        let (done, waited) = std::sync::mpsc::channel();
        let mut twin = self.twin();
        let ahead = ask.clone();
        std::thread::Builder::new()
            .name("jev-ahead".to_string())
            .spawn(move || {
                let judged = twin.choose(&ahead);
                let _ = done.send(Done {
                    judged,
                    spent: twin.spent,
                });
            })
            .ok()?;
        Some(Pending::new(ask.clone(), waited))
    }

    fn finish(&mut self, done: Done) -> Judged {
        self.spent = done.spent;
        done.judged
    }

    /// The forked step's comparison (t-6044): the same wire, the same
    /// workspace's consent, under the branching seat's own row and wall.
    fn compare(&mut self, ask: &BranchAsk) -> Compared {
        let asked = self.wire.ask(
            &BRANCHING,
            self.workspace.as_deref(),
            request_body(&ask.state, &ask.questions),
            Duration::from_millis(BRANCHING_APPLY_DEADLINE_MS),
        );
        self.spent = Some(asked.spent);
        match asked.answer {
            Ok(body) => read_compared(ask, &body),
            Err(token) => Compared::Refused(token),
        }
    }

    fn spent(&self) -> Option<Spent> {
        self.spent.clone()
    }
}

#[cfg(test)]
mod tests;
