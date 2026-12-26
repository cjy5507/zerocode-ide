use super::*;
use zerocode_core::capabilities::{PointerRoute, SubmitAck};
use zerocode_core::readiness::{AuthState, Purpose};

/// How long past a delivery's own deadline a caller waits for the pane's
/// receipt: the pane's patience ([`zerocode_pty::ready::SUBMIT_RECEIPT_PATIENCE`])
/// and the posts again of the hook the receipt rides
/// ([`zerocode_hookd::HOOK_RETRY_SPAN`], t-78634), which can bring it that
/// much later. One number for every caller that waits on a delivery's
/// outcome — a summons' briefing, the same typed again, a line sent to a
/// pane, an ssh send, the explain door — so a receipt one of them has not
/// waited for is not lost to it (review t-79535 P3-6).
pub(crate) const RECEIPT_WAIT: Duration =
    zerocode_pty::ready::SUBMIT_RECEIPT_PATIENCE.saturating_add(zerocode_hookd::HOOK_RETRY_SPAN);

/// A screen change, as the webview receives it. `delta` obeys the shift
/// contract documented on [`zerocode_pty::GridDelta`].
#[derive(Serialize, Clone)]
pub(super) struct ScreenPayload {
    pub(super) lane: LaneId,
    pub(super) delta: zerocode_pty::GridDelta,
}

/// A shell that exited on its own.
#[derive(Serialize, Clone)]
pub(super) struct TermGone {
    pub(super) term: TermId,
}

/// One live Codex worker whose native pointer fast path was unavailable.
///
/// The PTY fallback keeps delivery working; this event keeps that degradation
/// from existing only in the window's black-box log.
#[derive(Serialize, Clone)]
pub(super) struct CodexRouteDegraded {
    pub(super) term: TermId,
    pub(super) reason: String,
}

/// One live shell shown by Terminal → Manage Sessions.
///
/// The renderer receives only the small facts it can display. Process paths,
/// argv and environment stay behind the native boundary.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub(super) struct ManagedTerminalSession {
    pub(super) term: TermId,
    pub(super) running: Option<bool>,
    pub(super) agent: Option<&'static str>,
    pub(super) program: Option<String>,
}

/// A shell rang the bell.
///
/// The same field as [`TermGone`] and deliberately not the same type: these
/// two sentences are as different as a program can make them, and a window
/// reading `TermGone` off a bell would be one careless edit from treating a
/// ring as a death. Announced for every shell on the round it rang
/// (`announce_term_news`): a frame waits for its screen to pull it, and a
/// background tab — the one place a bell means "come here" — is exactly the
/// screen that does not pull.
#[derive(Serialize, Clone)]
pub(super) struct TermBell {
    pub(super) term: TermId,
}

/// A terminal's program renamed itself (`OSC 0`/`OSC 2`).
///
/// Announced for every shell on the round it happened, for the same reason
/// as [`TermBell`]: the tab strip names a hidden tab by this word, and without
/// a line of its own a hidden tab would wear yesterday's title until somebody
/// looked at it. The frame still carries the title as state, which is what a
/// window that starts reading later is seeded with.
#[derive(Serialize, Clone)]
pub(super) struct TermTitle {
    pub(super) term: TermId,
    pub(super) title: String,
}

/// The tail of a shell nobody is reading, for the surface that shows them all.
///
/// A SNAPSHOT, and that is the whole difference from a pulled frame. Taking a
/// delta clears it, so a delta taken and not delivered is gone for good —
/// throttling deltas would leave a card permanently wrong about a screen it
/// can never be told the rest of. These rows are read off the grid instead,
/// which still holds the truth, and they replace whatever the card was
/// showing.
#[derive(Serialize, Clone)]
pub(super) struct TermPreview {
    pub(super) term: TermId,
    pub(super) rows: Vec<zerocode_pty::GridRow>,
}

/// How often a previewed shell's tail crosses to the window.
///
/// The full tier is display rate and this one must not be: four agents at
/// display rate on the thread that owes the next keystroke is the cost the
/// gate below exists to refuse, and re-buying it through a second door would
/// be the same defect wearing a different name. Four beats a second reads as
/// live to a person and is a fraction of the frames it stands in for.
pub(super) const TERM_PREVIEW_INTERVAL_MS: i64 = 250;

/// How many rows of a previewed shell cross with it.
///
/// A card is a few lines tall. Sending a whole screen and cropping it in the
/// window would pay the cost this bound exists to avoid, on the very thread it
/// exists to protect.
pub(super) const TERM_PREVIEW_ROWS: usize = 6;

/// A validated OSC 52 request from either terminal backend.
///
/// The source address is intentionally absent: the system clipboard is global
/// and the renderer's only decision is the live terminal preference. Parsing,
/// bounding, UTF-8 decoding and per-terminal coalescing already happened in
/// the shared grid before this text crossed the webview boundary.
#[derive(Serialize, Clone)]
pub(super) struct ClipboardWritePayload {
    pub(super) text: String,
}

/// A run whose agent just said its turn ended — the row is stamped, and the
/// window refreshes what it shows of the job.
#[derive(Serialize, Clone)]
pub(super) struct AutomationCompleted {
    pub(super) id: String,
    pub(super) run: String,
    pub(super) term: TermId,
}

/// A scheduled job that just started, and the shell it started in.
#[derive(Serialize, Clone)]
pub(super) struct AutomationStarted {
    pub(super) id: String,
    /// Everything the by-hand door already answers with, spelled once.
    ///
    /// Flattened rather than restated field by field: the window adopts a run
    /// the same way whichever road it arrived on, and two records with the
    /// same job would be two records that come to disagree — with the
    /// scheduled one drifting, because nobody is watching it at 9am.
    #[serde(flatten)]
    pub(super) run: StartedRun,
}

/// What starting a run produced — the terminal, what it is called, and where
/// it happens.
#[derive(Serialize, Clone)]
pub(super) struct StartedRun {
    pub(super) term: TermId,
    /// The job's own name, because the tab this shell gets wears it. A run
    /// that shows up on the strip as `터미널 7` is a run nobody can tell from
    /// the shell they opened themselves.
    pub(super) name: String,
    /// The checkout the run ACTUALLY happens in — the freshly cut worktree for
    /// `NewPerRun`, the stored workspace otherwise. The window files the tab
    /// under it, which is what makes the board attribute the card to the
    /// checkout the agent is working in rather than to whatever happened to be
    /// on screen when the schedule fired.
    pub(super) root: String,
    /// The checkout a `NewPerRun` job cut for itself, so the sidebar can show
    /// it and the person can jump. Absent for a run in an existing workspace.
    pub(super) worktree: Option<String>,
    /// The Flow the window is walking itself, for a run that has no terminal:
    /// the window shows such a run on the Flow console instead of a tab.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) flow: Option<String>,
}

/// A scheduled job that could not start at all.
#[derive(Serialize, Clone)]
pub(super) struct AutomationFailed {
    pub(super) id: String,
    pub(super) error: String,
}

/// A scheduled firing the precheck deliberately stopped.
#[derive(Serialize, Clone)]
pub(super) struct AutomationSkipped {
    pub(super) id: String,
}

/// One scheduled job, plus what the window cannot work out for itself.
///
/// `cron` and `next_run_at` are derived rather than stored: deriving them here
/// keeps one implementation of "what does this schedule mean" — the window
/// showing a next-run time its backend disagrees with would be worse than
/// showing none.
#[derive(Serialize, Clone)]
pub(super) struct AutomationRow {
    #[serde(flatten)]
    pub(super) automation: Automation,
    pub(super) cron: String,
    /// Whether the next run leaves evidence — the policy read against the
    /// prompt, so the overview can say what "프롬프트에 따라" came to.
    pub(super) leaves_evidence: bool,
    /// Local minutes since the epoch, or `None` when it is switched off or
    /// names no minute in the coming year.
    pub(super) next_run_at: Option<i64>,
    /// How many times this job has run, as far as the ledger remembers.
    ///
    /// On the row for the reason Orca puts it there (`usageSummary.knownRuns >
    /// 0 ? "N/M runs" : …`, AutomationsPage-CJka0o7M.js:29143): a schedule
    /// that has never fired and one that fires nightly look identical from a
    /// next-run time alone, and the difference is the first thing anybody
    /// checks when a job seems not to be working.
    pub(super) runs: usize,
    /// How the newest run went, when its folder holds a verdict — a Flow's
    /// walk, or a QA scenario's. Absent for a run that left none: the list
    /// then says only when it last ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) last_verdict: Option<bool>,
    /// Whether the Flow of a job an agent asked for reads differently from the
    /// one the person allowed: the job waits for them, and the list says so.
    /// Absent on a job that does not wait — every job the person wrote.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) flow_changed: bool,
    /// On a job that waits: the hash of its Flow's document as this list read
    /// it — what 「다시 승인」 asks about and hands back, so the yes is held to
    /// the document the question was drawn from. Absent when the job does not
    /// wait, and when the document cannot be read or is no Flow: there is then
    /// nothing to allow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) flow_stands: Option<String>,
    /// On a job that waits: whether that document may spend money when it is
    /// walked — the question says so, as the card of a request does.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) flow_money: bool,
    /// On a job that waits: which document that is, beyond its title — its
    /// file's name, its steps and what it names (`schedule::About`), said in
    /// the question as on the card of a request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) flow_about: Option<computer_use::recipes::schedule::About>,
    /// On a job that waits: the title that document gives itself, as the
    /// card's rule shows it — the name 「다시 승인」 asks by. It comes off the
    /// reading the yes is held to (`flow_stands`), not off a Flow list the
    /// page read at another time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) flow_title: Option<String>,
    /// On a job that waits: how many letters that draw nothing were left out
    /// of that title and of what `flow_about` shows; the question says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) flow_hidden: Option<usize>,
}

/// A prompt that finished its journey into a shell, either way — or that is
/// parked behind a working agent until its turn ends (t-47952).
///
/// The failure is the half worth carrying: a prompt that timed out left an
/// agent sitting with nothing to do, and without this the window has no way to
/// tell that from a task still being thought about.
#[derive(Serialize, Clone)]
pub(super) struct PromptSettled {
    pub(super) term: TermId,
    pub(super) delivered: bool,
    /// Whether the words reached the composer at all — true for a delivery
    /// that pasted and then withheld its Enter, whose words are on the line
    /// where the person can read them.
    pub(super) pasted: bool,
    /// Why the words have not landed: the guard's token
    /// (`zerocode_pty::ready::Refusal::token`) for a withheld write — the
    /// window words it (`TERM_WITHHELD`) — or the pump's own word for words
    /// parked behind a working agent (`busy`) and for a program that never
    /// said it was ready (`not_ready`). `None` for a delivery that landed.
    pub(super) why: Option<&'static str>,
    /// The words that never landed, when they did not and were the
    /// person's — so the person asked to paste them has them.
    pub(super) text: Option<String>,
    /// Whether the words were the person's own (t-52566): their send, a
    /// prompt they launched an agent with, an automation of theirs. The
    /// window's own — the mail pointer's advice, a restart's continuation, a
    /// briefing — are the road that sent them to answer for: no words come
    /// back, and the window says neither their park nor their timeout.
    pub(super) theirs: bool,
}

/// What closing a lane tells the webview.
#[derive(Serialize, Clone)]
pub(super) struct ClosedPayload {
    pub(super) lane: LaneId,
    /// The child refused to die. Surfaced rather than logged, because a
    /// process nobody is showing should be the user's fact, not a secret.
    pub(super) orphaned: bool,
}

pub(super) fn emit_lane_event(app: &AppHandle, event: LaneEvent) {
    // A send to a window that is closing may fail; there is nobody left to
    // paint for, so the error has no consumer either.
    match event {
        LaneEvent::Updated(lane) => {
            // The bell, for the half of the product that does not report
            // through hooks. A supervised lane's stops are the same two stops —
            // and until this, only hook-reporting agents could reach the person
            // outside the window.
            //
            // Ringing follows a CHANGE, not an update: a lane is republished
            // for anything it holds — a title the program just set, a session
            // id arriving — so ringing per update would ring the same
            // permission gate on every repaint. A lane's FIRST appearance does
            // ring: an agent that opens straight into a permission gate is
            // exactly the one nobody is watching.
            let state = app.state::<AppState>();
            // The decision — change or repeat, ring or stay quiet — lives in
            // the core's LaneBell, where tests CALL it; this door only feeds
            // it the truth. And the REGISTRY is the truth, not the event: an
            // Updated is a snapshot, and snapshots queue — the pump can be
            // holding a stale Streaming while a command thread has already
            // gated the lane, rung for it, and recorded it, and bookkeeping
            // from the snapshot would then walk the memory backwards until a
            // harmless title update rings an answered gate again.
            // (Found by review, with the interleaving written out.)
            //
            // The truth is read UNDER the bell's own lock, so two threads
            // emitting for one lane serialize here and the later one reads
            // the newer truth. Lock order is bell → registry, and nothing
            // holds the registry while taking the bell — close_lane's
            // forget runs after its registry block ends.
            let rang = {
                let mut bell = state.lane_bell();
                let current = state.registry().lane(lane.id).map(|held| held.state);
                bell.observe(lane.id, current)
            };
            // The ring happens OUTSIDE the locks — it talks to the OS.
            if let Some(ring) = rang {
                // The lane's own words about what it is doing, and no question:
                // a lane's permission prompt reaches the person as a modal in
                // this window, so the notification's job is to get them back to
                // it, not to restate it on a lock screen.
                let said = (!lane.title.is_empty()).then(|| lane.title.clone());
                let worktree = lane
                    .worktree_id
                    .clone()
                    .unwrap_or_else(|| state.project_root().display().to_string());
                // 레인은 판 번호가 없다 — Reopen의 안내는 워크트리까지다.
                ring_now(
                    app,
                    RingNotice {
                        worktree: &worktree,
                        term: None,
                        agent: lane.agent.slug(),
                        ring,
                        interrupted: LANE_NEVER_INTERRUPTED,
                        ask: None,
                        said,
                    },
                );
            }
            let _ = app.emit("lane:updated", lane);
        }
        LaneEvent::Screen { lane, delta } => {
            if delta.bell {
                app.state::<AppState>()
                    .native_tray()
                    .note_activity(app, native_tray::ActivitySource::TerminalBell);
            }
            let _ = app.emit("lane:screen", ScreenPayload { lane, delta });
        }
        LaneEvent::ClipboardWrite { text, .. } => {
            let _ = app.emit_to(
                MAIN_WINDOW_LABEL,
                TERMINAL_CLIPBOARD_WRITE_EVENT,
                ClipboardWritePayload { text },
            );
        }
    }
}

/* ---- an orchestrating agent's teammates ----
 *
 * The window's end of `zerocode_shell::agent_teams`. A leader asks its fake
 * `tmux` for a pane; the bridge hands the request here; this cuts the pane and
 * tells the window about it. Kept beside `hook_loop` because it is the same
 * shape — a task fed by the bridge, holding the one `AppHandle` that can reach
 * both the terminals and the webview. */

/// What the window is told when a teammate's pane exists.
///
/// `parent` is the shell whose leaf gets divided, never a tab id: the window
/// finds the tab from the shell, which is the one lookup that cannot be wrong
/// after a tab was renamed, moved between groups or restored.
#[derive(Clone, serde::Serialize)]
pub(super) struct TermSplit {
    pub(super) parent: TermId,
    pub(super) term: TermId,
    /// `"vertical"` cuts left|right, `"horizontal"` top over bottom — the
    /// window's own two words.
    pub(super) direction: &'static str,
    /// Which agent was asked for, when one was. The pane's bar starts as that
    /// agent's name and the tab's name otherwise — the measured rule
    /// (terminals.ts hands a split no title of its own) — and the shell's OSC
    /// title overwrites either the moment it speaks. Never the program+pane
    /// pair: "cd %2" on a bar was the reported bug.
    pub(super) agent: Option<String>,
    /// Which helper this pane IS, when the split said — zo's pane lane names
    /// its child by the `SubagentStart` hook's own `agent_id`
    /// (`-e ZO_AGENT_ID=<id>`). The window folds that helper's hook row and
    /// this pane's row into ONE row by it (t-3024); `null` for every other
    /// split, which draws as it always did.
    pub(super) helper: Option<String>,
}

/// An orchestration worker terminal belongs to the checkout it runs in, not
/// to a visual split of the coordinator's tab. The parent is still carried for
/// agent lineage and supervision, while the renderer mounts this terminal as
/// a background tab under `worktree`.
#[derive(Clone, serde::Serialize)]
pub(super) struct TermWorker {
    pub(super) parent: TermId,
    pub(super) term: TermId,
    pub(super) worktree: String,
    pub(super) agent: Option<String>,
    /// `None` for an ordinary summons; restart restorations say whether the
    /// provider conversation resumed or a fresh one received the handoff.
    pub(super) resumed: Option<&'static str>,
    /// Which helper this pane IS, when the split said (`-e ZO_AGENT_ID`) —
    /// the same word `term:split` carries. Without it the window could not
    /// fold a worker-surface helper's roster row onto its pane: the row kept
    /// the parent's clock and its click went to the parent's pane, while the
    /// helper's own tab stood unreached (2026-09-13, "implement#0 눌러도
    /// 안 보임").
    pub(super) helper: Option<String>,
    /// What the placement seat is asked about, for a fresh summons — the
    /// surface asks the door and seats the pane where the answer says when
    /// the seat acts (`judge_worker_room`); `None` seats it as a tab.
    pub(super) seat: Option<agent_teams::WorkerSeatWords>,
    /// The model a restoration's launch names, when it names one — what the
    /// window shows on the pane until its agent says, so a conversation that
    /// last ran a superseded release does not wear that release's name off
    /// its transcript while the CLI runs the one the launch named (t-46882).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) model: Option<String>,
}

/// The window carrying out what a team asked for.
///
/// A struct rather than closures because the trait is what lets the protocol
/// be tested without any of this — see `agent_teams`'s own `Recorder`.
pub(super) struct TeamWindow {
    pub(super) app: AppHandle,
}

/// A fresh checkout of the leader's repository, for one summoned worker.
///
/// The same machinery as the automations' per-run checkouts, choice for
/// choice: [`Orchestrator::open`] resolves the repository from whatever
/// checkout the leader sits in, the person's workspace-creation preferences
/// place the tree where every other checkout of theirs goes, and
/// `create_from` with no base cuts from `HEAD`. (The window's 새 워크트리
/// action layers its own branch prefix and setup script on top; those belong
/// to a person clicking, not to a summons — the automations draw the same
/// line.) An `Err` carries git's own refusal — a leader outside any
/// repository, a name space exhausted — and the caller turns it into a
/// refused split rather than a shared tree.
///
/// A leader already seated in a LINKED worktree resolves to that worktree's
/// own top, so the family directory is named after the leader's checkout
/// rather than the main one — cosmetic, and the registry is shared either
/// way: `git worktree list` sees every cut wherever the family sits.
pub(super) fn worker_worktree(
    leader_root: &Path,
    name: &str,
    prefs: &WorkspaceCreationPrefs,
) -> Result<(Orchestrator, PathBuf), String> {
    let orchestrator = Orchestrator::open(leader_root).map_err(|refusal| refusal.to_string())?;
    let orchestrator = apply_workspace_creation_prefs(orchestrator, prefs)?;
    let task = WorktreeTask::from_spec(name, None, None);
    let cut = orchestrator
        .create_from(&task, None)
        .map_err(|refusal| refusal.to_string())?;
    record_cut_base(&Host::for_workspace(leader_root), leader_root, &cut, None);
    Ok((orchestrator, cut.path))
}

/// Ask the one ownership rule who made a listed checkout.
pub(super) fn worktree_ownership(
    orchestrator: &Orchestrator,
    worktree: &Worktree,
) -> zerocode_core::Ownership {
    let root = orchestrator.worktree_root().to_string_lossy();
    let path = worktree.path.to_string_lossy();
    zerocode_core::classify(
        zerocode_core::WorktreeFacts {
            path: &path,
            branch: worktree.branch.as_deref(),
        },
        zerocode_core::WorktreeOurs {
            worktree_root: &root,
            past_roots: &[],
            branch_prefix: orchestrator.branch_prefix(),
        },
    )
}

/// Validate the target before an automatic cleanup can call `remove`.
///
/// The second list inside [`Orchestrator::remove`] closes the lock race. This
/// first list is still necessary: it supplies the ownership fact and keeps a
/// reported worker path from becoming authority to remove an unrelated
/// checkout.
pub(super) fn automatic_cleanup_allowed(
    orchestrator: &Orchestrator,
    path: &Path,
) -> Result<(), String> {
    let known = orchestrator
        .list()
        .map_err(|error| format!("could not inspect automatic cleanup target: {error}"))?
        .into_iter()
        .find(|candidate| same_worktree_path(&candidate.path, path))
        .ok_or_else(|| format!("{} is no longer a listed worktree", path.display()))?;
    if known.locked {
        return Err(format!(
            "automatic cleanup skipped for {}: git reports that the worktree is locked",
            known.path.display()
        ));
    }
    let ownership = worktree_ownership(orchestrator, &known);
    if ownership != zerocode_core::Ownership::ZerocodeManaged {
        return Err(format!(
            "automatic cleanup skipped for {}: ownership is `{}`",
            known.path.display(),
            ownership.slug()
        ));
    }
    Ok(())
}

/// Remove only a clean checkout that this window can prove it owns, and only
/// under the claim that keeps every other road out of it while git takes it
/// apart ([`CheckoutHeld`]). The path is the claim's own, so a removal can
/// take no directory but the one its caller holds.
pub(super) fn remove_automatic_worktree(
    orchestrator: &Orchestrator,
    held: &CheckoutHeld,
) -> Result<(), String> {
    let path = held.path();
    automatic_cleanup_allowed(orchestrator, path)?;
    orchestrator
        .remove(path, Removal::ConfirmedIfClean)
        .map_err(|error| error.to_string())
}

/// The same gate for a checkout a worker cut beside its own (t-45336): clean,
/// owned, unlocked and held — and a detached `HEAD` only while `holder`, the
/// branch that holds the head the worker handed in, holds its commit too
/// ([`Orchestrator::remove_held_by`]). Never a forced removal.
pub(super) fn remove_automatic_held_by(
    orchestrator: &Orchestrator,
    held: &CheckoutHeld,
    holder: &str,
) -> Result<(), String> {
    let path = held.path();
    automatic_cleanup_allowed(orchestrator, path)?;
    orchestrator
        .remove_held_by(path, holder)
        .map_err(|error| error.to_string())
}

/// One line in the window log for one checkout this window took away, naming
/// the road that took it.
///
/// Every removal already writes down its REFUSALS. Not one of the five wrote
/// down a success except the reclaim sweep, and that asymmetry is why a day
/// spent asking what deleted two working checkouts ended without an answer:
/// silence meant "the hand road", "the completed-worker road", "an outside
/// `git worktree remove`" and "the log write failed" all at once, and nothing
/// in the file could tell them apart.
///
/// `source` is the argument rather than a sentence baked into a shared helper
/// on purpose. Folding the five roads into one wording would answer "a
/// worktree went" and leave the only question worth asking — WHICH door —
/// exactly as unanswered as the silence did.
///
/// What goes in: the road, the path, and the short reason it was allowed.
/// What does not: the environment, the command, the branch's contents. An
/// audit line that carries a secret is a worse bug than the one it explains.
pub(super) fn note_worktree_removal(data_root: &Path, source: &str, path: &Path, because: &str) {
    note_window_event(
        data_root,
        &format!("worktree removed [{source}] {} — {because}", path.display()),
    );
}

/// Record one failed worker launch and remove only the clean checkout it made.
///
/// Shared by preflight, spawn and post-spawn readiness: those stages happen
/// on opposite sides of the team-table fence, but cleanup is one policy. A
/// dirty tree survives and is named in the window log rather than discarded.
pub(super) fn cleanup_failed_worker_checkout(
    local_data_root: &Path,
    isolated: Option<&IsolatedWorkerCheckout>,
    reason: &str,
) {
    note_window_event(local_data_root, reason);
    let Some(isolated) = isolated else {
        return;
    };
    let Some(held) = CheckoutHeld::take(&isolated.path) else {
        note_window_event(
            local_data_root,
            &format!(
                "a worker checkout survived its failed launch at {}: another road is \
                 judging or removing it right now",
                isolated.path.display()
            ),
        );
        return;
    };
    match remove_automatic_worktree(&isolated.orchestrator, &held) {
        Ok(()) => note_worktree_removal(
            local_data_root,
            "failed-worker-launch",
            &isolated.path,
            "the launch that cut it never started",
        ),
        Err(refusal) => note_window_event(
            local_data_root,
            &format!(
                "a worker checkout survived its failed launch at {}: {refusal}",
                isolated.path.display()
            ),
        ),
    }
}

pub(super) fn carry_worker_start_refusal(token: &str, worker_surface: bool, reason: &str) {
    // Placed for every surface, not only a ledger worker's: the split walk
    // takes it back on the refusal road and puts the sentence into the shim's
    // stderr, so a teammate pane's parent reads why. A worker surface reads
    // the same slot through its own ask (`take_worker_host_failure`).
    let _ = worker_surface;
    agent_teams::place_worker_host_failure(token, agent_teams::HostStartFailure::new(reason, None));
}

pub(super) fn schedule_completed_worker_cleanup(
    app: &AppHandle,
    term: TermId,
    cleanup: CompletedWorkerCleanup,
) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let was_present = state.terminals().contains_key(&term);
        let retired = retire_terminal(&state, term).unwrap_or(false);
        if retired {
            announce_retired_terminal(&app, term);
        }
        if was_present && !retired {
            // The close could not prove exit. Its checkout may still have a
            // writer, so completion does not authorize reclaiming it.
            return;
        }
        let Some(isolated) = cleanup.isolated else {
            return;
        };
        let Some(checkout) = cleanup.checkout else {
            note_window_event(
                state.local_data_root(),
                &format!(
                    "worker {} completed in an isolated checkout whose path was never reported",
                    cleanup.worker
                ),
            );
            return;
        };
        if !same_worktree_path(&checkout, &isolated.path) {
            note_window_event(
                state.local_data_root(),
                &format!(
                    "worker {} automatic cleanup skipped: reported checkout {} is not the \
                     checkout created at {}",
                    cleanup.worker,
                    checkout.display(),
                    isolated.path.display()
                ),
            );
            return;
        }
        // The same question every other removal door asks, asked here too.
        // This road retires its OWN terminal a few lines up, so the usual
        // answer is zero — but a checkout can hold more than one pane, and a
        // teammate the reporting worker opened is somebody still working.
        let held = checkout_occupancy(&state, &isolated.path);
        if held > 0 {
            note_window_event(
                state.local_data_root(),
                &format!(
                    "worker {} checkout retained at {}: this window is still \
                     running {held} terminal(s) in it",
                    cleanup.worker,
                    checkout.display()
                ),
            );
            return;
        }
        // The rest is the reclaimer's: the judgment the beat gives every other
        // finished worker's checkout, under the same claim (t-12773). This
        // road used to remove on git's word alone, and git's "clean" counts
        // neither an ignored path nor a branch nothing has merged — on
        // 2026-09-28 a worker reported ok with commits its base had not taken,
        // its screenshots under `output/` and a warmed `target/` its
        // coordinator had moved in, and all of it was gone eighteen seconds
        // later.
        worktree_reclaim::judge_reported(
            &app,
            &cleanup.worker,
            &isolated.orchestrator,
            &isolated.path,
            now_epoch_ms(),
        );
    });
}

/// Where a leader is working, read out of the leader's own environment.
///
/// The team table is held for the whole of [`agent_teams::run`] and a host that
/// reached back into it would lock a `Mutex` its caller already holds (the
/// trait's own preamble). So every fact about a leader travels in the
/// arguments — and the leader's environment is one of those arguments, with the
/// tree it was started in already inside it (`hooks::pty_env` writes
/// `WORKTREE_ID`). Last one wins, the way the environment itself is stacked.
///
/// A tree that has since been removed answers `None` rather than sending a
/// spawn at a directory that is not there: the window's active workspace is a
/// worse answer than the leader's, but it is a real one.
pub(super) fn leader_worktree(env: &[(String, String)]) -> Option<PathBuf> {
    pane_worktree(env).filter(|path| path.is_dir())
}

/// The same launch base for planning a worker and for spawning one.
fn split_checkout(state: &AppState, leader_env: &[(String, String)]) -> PathBuf {
    leader_worktree(leader_env).unwrap_or_else(|| state.active_root())
}

/// The checkout a pane was launched into, whether or not it still stands.
///
/// The same read as [`leader_worktree`] without the `is_dir` filter, because
/// the two callers want opposite things from a directory that is gone. A
/// spawn wants a place that exists. The occupancy question below wants the
/// path the pane BELIEVES it is in — which is the whole point when something
/// has already deleted it out from under the agent.
pub(super) fn pane_worktree(env: &[(String, String)]) -> Option<PathBuf> {
    env.iter()
        .rev()
        .find(|(name, _)| name == zerocode_hookd::env_var::WORKTREE_ID)
        .map(|(_, value)| PathBuf::from(value))
}

/// The checkout a pane works in, as this process knows it: the tree its
/// launch environment names while that tree still stands, else the worktree
/// the ledger seated its news under. `None` for a pane that said neither — a
/// shell this window did not launch and nothing ever reported from.
pub(super) fn pane_checkout(state: &AppState, term: TermId) -> Option<PathBuf> {
    let env = state.team_envs().get(&term).cloned();
    env.as_deref()
        .and_then(leader_worktree)
        .or_else(|| seated_worktree(state, term).map(PathBuf::from))
}

/// The stall probe and the retirement fence use the same PTY quiet rule.
pub(crate) fn quiet_since_output(
    last_output_ms: Option<i64>,
    worker_started_ms: i64,
    now_ms: i64,
) -> Option<i64> {
    // The start of a silence is the wall-clock moment the child last wrote,
    // read as the PTY recorded it — never `now − elapsed`, which this once
    // was: two clocks read a beat apart drift, and the ledger keys a silence
    // by this exact number (measured 2026-09-21: eight beats read eight
    // starts spread over 21 ms, and the stall seat's reading of one silence
    // reached the coordinator eight times in eight seconds).
    match last_output_ms {
        Some(at) => (now_ms.saturating_sub(at) >= zerocode_core::orchestration::QUIET_GRACE_MS)
            .then_some(at),
        None => (now_ms.saturating_sub(worker_started_ms)
            >= zerocode_core::orchestration::QUIET_GRACE_MS)
            .then_some(worker_started_ms),
    }
}

/// Whether a shell pane's own shell is back in front — the agent a person
/// started in it has quit (`agent_teams::Host::shell_in_front`). One kernel
/// question for both of its askers: the ledger's pointer, and the resume
/// judge that lets a quit conversation be reopened (`conversation_wake`).
pub(super) fn shell_in_front_of(state: &AppState, term: TermId) -> bool {
    // Asked only where the pty's child is the shell itself; the set's
    // guard is gone before the terminal's lock is taken.
    let shell_pane = { state.shell_panes().contains(&term) };
    if !shell_pane {
        return false;
    }
    let Some(held) = state.terminals().handle(term) else {
        return false;
    };
    let front = lock_pty(&held).foreground_is_child();
    front == Some(true)
}

/// Whether `term`'s own agent, `agent`, holds its terminal now (t-76489):
/// the terminal stands, and on a shell pane the program in front of the
/// shell is that agent ([`front_is_agent`]). An agent quit back to its shell
/// keeps the window's record of its conversation
/// (`pane_runtime::clear_departed_agent`) — the 이어서 menu reopens it from
/// there — yet holds nothing, and another pane may have reopened the same
/// conversation since. `shell_pane` is whether the pty's child is the shell
/// itself; `patience` bounds the wait for the pane's lock — `None` waits as
/// [`shell_in_front_of`] does.
///
/// `None` is "cannot tell" (t-76489 r5): a pane busy past the patience, a
/// terminal that will not say, or a group not read whole. Not knowing is
/// not knowing it holds nothing — the exit keeps such a pane standing with
/// what it ran, and no conversation is taken off a record on its word.
pub(crate) fn agent_in_front_within(
    terminals: &TerminalRegistry,
    shell_pane: bool,
    term: TermId,
    agent: &str,
    patience: Option<Duration>,
) -> Option<bool> {
    let Some(held) = terminals.handle(term) else {
        return Some(false);
    };
    if !shell_pane {
        return Some(true);
    }
    let ask = |pty: &zerocode_lane::PtyHandle| {
        front_is_agent(
            pty.foreground_is_child(),
            || pty.foreground_programs_read(),
            || pty.foreground_group_programs(),
            agent,
        )
    };
    match patience {
        Some(patience) => {
            terminal_registry::lock_pty_within(&held, patience).and_then(|pty| ask(&pty))
        }
        None => ask(&lock_pty(&held)),
    }
}

/// Whether the program in front of a shell pane is `agent` (t-76489 r3):
/// `child_in_front` is the kernel's word that the shell itself is, and
/// `programs` the names of what holds the terminal otherwise, read only
/// then — the sweep's own road (`pane_runtime::sweep_arrived_agents`). A
/// shell in front holds nothing; neither does an ordinary command run in
/// it after its agent quit — a `vim`, a build — which leads its own group
/// just as an agent does, so the group alone cannot tell them apart.
///
/// A leader whose names are no agent's may be a launcher: a script that
/// runs `claude` without `exec` and waits for its status leads the group
/// as `sh` while the agent runs below it (t-76489 r4). So `members`, the
/// names of the group's other processes, are read then, and the pane is
/// standing with `agent` when one of them is it. A leader that names
/// another agent holds the terminal for that one.
///
/// `None` is "cannot tell" (t-76489 r5): a terminal that will not say, or
/// names nothing it can read, and a group whose members were not all read
/// — listed in part or not at all, a member that would not say who it is,
/// one past the bound — when none of those read is `agent`. The one not
/// read may be it, so no agent among the rest is no answer. So too a line
/// of holders not read whole (r6, `programs`' second half): a ConPTY's
/// `cmd` named while the Claude below it would not say, a `node` whose
/// script would not be read. An agent a road did name still answers.
pub(crate) fn front_is_agent(
    child_in_front: Option<bool>,
    programs: impl FnOnce() -> (Vec<String>, bool),
    members: impl FnOnce() -> zerocode_pty::GroupPrograms,
    agent: &str,
) -> Option<bool> {
    let named = |names: &[String]| {
        names
            .iter()
            .find_map(|program| zerocode_core::agent::agent_spec_by_process(program))
    };
    match child_in_front {
        Some(true) => Some(false),
        None => None,
        Some(false) => {
            let (programs, read_whole) = programs();
            if let Some(spec) = named(&programs) {
                return Some(spec.id == agent);
            }
            let members = members();
            if members
                .named()
                .iter()
                .any(|names| named(names).is_some_and(|spec| spec.id == agent))
            {
                return Some(true);
            }
            match members {
                zerocode_pty::GroupPrograms::Whole(_) if read_whole => Some(false),
                _ => None,
            }
        }
    }
}

/// Whether `term`'s last turn ended at rest with its agent in front, as the
/// mail pointer reads it ([`crate::orchestration::turn_rests`]), and no
/// person's words wait on its line — the two halves of "between turns" that
/// the hook card's `done` does not say (t-46106).
fn turn_rests_on_an_empty_line(host: &dyn agent_teams::Host, term: TermId) -> bool {
    crate::orchestration::turn_rests(host, term) && !crate::human_input::line_of(term).0
}

/// Whether `term`'s output has stood still for the pointer's own rest settle
/// ([`crate::orchestration::PROMPT_REST_SETTLE_MS`]) — a composer that just
/// took typed words redraws, and a turn's last lines are still being drawn
/// right after its end (t-46106). A pane that never wrote is still; a pane
/// that is gone is no pane to move.
fn output_settled(state: &AppState, term: TermId) -> bool {
    let Some(held) = state.terminals().handle(term) else {
        return false;
    };
    let last = lock_pty(&held).last_output_epoch_ms();
    last.is_none_or(|at| {
        now_epoch_ms().saturating_sub(at) >= crate::orchestration::PROMPT_REST_SETTLE_MS
    })
}

impl TeamWindow {
    /// Hand `observe` a quiet worker pane's screen, read under the activity
    /// locks that can invalidate it — the fence a handover's stop is judged
    /// in. The actor holds the team incarnation before asking; the pane's
    /// hook state and what the pump reads and types there stay unchanged
    /// until `observe` returns (and, inside it, whatever it commits answers).
    /// That is the pane's own hold, taken under those locks: they are let go
    /// before `observe`, whose ledger write the pump's round for every other
    /// pane must not wait on (t-75383). A pane that is working, or that
    /// printed since the worker started, is observed as nothing — unless
    /// `hook_outlived_ms` says how long a silent pty outlives the hook's
    /// `working` ([`agent_teams::Host::decline_quiet_since`]).
    fn with_quiet_screen(
        &self,
        term: TermId,
        worker_started_ms: i64,
        hook_outlived_ms: Option<i64>,
        observe: &mut dyn FnMut(&str, i64),
    ) {
        let state = self.app.state::<AppState>();
        let Some(held) = state.terminals().handle(term) else {
            return;
        };
        let (screen, since_ms, hold) = {
            let states = state.pane_states();
            let working = states
                .get(&term)
                .is_some_and(|pane| pane.state == zerocode_core::hook::HookState::Working);
            if working && hook_outlived_ms.is_none() {
                return;
            }
            let pty = lock_pty(&held);
            let now_ms = now_epoch_ms();
            let Some(since_ms) =
                quiet_since_output(pty.last_output_epoch_ms(), worker_started_ms, now_ms)
            else {
                return;
            };
            if working
                && hook_outlived_ms.is_some_and(|term| now_ms.saturating_sub(since_ms) < term)
            {
                return;
            }
            (
                pty.terminal().grid().visible_text(),
                since_ms,
                state.shell_runtime().pane_holds.hold(term),
            )
        };
        observe(&screen, since_ms);
        drop(hold);
        // What the pump left for the hold, read now rather than at its next nap's end.
        state.cadence().wake();
    }

    /// Paste prose at a pane on the ledger's behalf and wait for the
    /// delivery's answer — `None` when it could not be asked, or never
    /// answered. A dispatch preamble is typed at a pane the run summoned, and
    /// a pane a person has reached is not the run's to type into: the
    /// draft-preserving readiness yields to their hand, a parked question
    /// and a relaunch, at the write.
    fn pasted(&self, term: TermId, text: &str) -> Option<DeliveryOutcome> {
        self.pasted_at(
            term,
            text,
            crate::cmd::terminal::PromptReadiness::RestingBesideADraft,
        )
    }

    /// [`Self::pasted`] at the readiness the pane's program calls for: a
    /// restored worker's continuation is typed at a program the window
    /// started moments ago, and waits behind the door its row names for that
    /// (t-18353), where its row says it has a hand-over. The Enter pressed
    /// again for those words waits for rest alone, some ten seconds after
    /// they were placed.
    fn pasted_at(
        &self,
        term: TermId,
        text: &str,
        readiness: crate::cmd::terminal::PromptReadiness,
    ) -> Option<DeliveryOutcome> {
        let state = self.app.state::<AppState>();
        let agent = state.agent_terms().get(&term).copied();
        let waiting = crate::cmd::terminal::type_prompt_at_term(
            &state,
            term,
            text.to_string(),
            true,
            agent,
            readiness,
        )
        .ok()?;
        // Its wait covers the delivery's own — the door's, which is longer
        // by the settle where the row has one — and its wait for the pane's
        // receipt (t-14037). Words entered twice at a pane that never
        // answered are on its line, told to the person, and not the run's to
        // type again.
        waiting
            .recv_timeout(readiness.door_deadline(agent) + RECEIPT_WAIT)
            .ok()
    }
}

/// The agent a split's command starts, read the way `TeamWindow::split`
/// reads it — the program a shell line leaves running, else the line's own
/// program — so its Codex launch lease can be taken before the team table
/// (t-51380). A command the split resolves otherwise (an empty one runs the
/// settings' terminal) costs that launch its prepared lease, never a wait.
fn split_launch_agent(command: &str) -> Option<&'static str> {
    let words = split_command(command);
    let spoken = if command_is_shell(&words) {
        shell_spoken_program(&words)
    } else {
        words.first().cloned()
    };
    spoken.as_deref().and_then(agent_for_program)
}

impl TeamWindow {
    /// Confirm an entered briefing after its submission wait succeeded.
    /// A provider receipt proves it was taken without reading a screen that
    /// a TUI redraw may already have cleared (t-75907). Otherwise the watch
    /// accepts a turn start, the briefing's head or tail, or a folded paste.
    /// Only agents with a measured composer glyph need the screen fallback.
    /// A retype still waits for its own delivery outcome before its echoed
    /// words can count (t-74919).
    fn confirm_briefing(&self, term: TermId, pending: &PendingWorkerReadiness) -> Option<String> {
        use zerocode_pty::briefing::{BRIEFING_WINDOW, Unheard, Verdict, confirm};
        let glyph = pending.composer?;
        if pending.briefing.trim().is_empty() {
            return None;
        }
        let state = self.app.state::<AppState>();
        let agent = state.agent_terms().get(&term).copied();
        let deadline = ready_timeout_for(agent);
        let mut pane = LaunchPane {
            state: &state,
            term,
            briefing: &pending.briefing,
            glyph: Some(glyph),
            agent,
            deadline,
            submitted: pending.submitted.is_some(),
            at_deadline: false,
        };
        let why = match confirm(
            &mut pane,
            &pending.briefing,
            BRIEFING_WINDOW,
            deadline + RECEIPT_WAIT,
        ) {
            Verdict::Taken => return None,
            Verdict::Gone => {
                return Some("the worker exited before its briefing was seen on its screen".into());
            }
            Verdict::Undelivered(Unheard::NeverShown) => {
                "typed twice, and the worker's screen never showed it".to_string()
            }
            Verdict::Undelivered(Unheard::RetypeEnded(outcome)) => {
                format!("typed again, and that delivery ended {outcome:?}, not submitted")
            }
            Verdict::Undelivered(Unheard::RetypeUnanswered) => {
                "typed again, and that delivery never answered".to_string()
            }
        };
        note_window_event(
            state.local_data_root(),
            &format!("term {term} briefing not delivered: {why}"),
        );
        Some(format!("briefing not delivered (브리핑 미전달): {why}"))
    }

    /// Whether a fresh launch whose submission receipt the deadline did not
    /// bring was taken all the same (t-78356): the receipt heard since, a
    /// turn the pane's hooks reported, or the briefing in the provider's own
    /// transcript ([`zerocode_pty::briefing::taken_without_receipt`]). The
    /// screen is not asked — a briefing standing unsent in its composer shows
    /// there like one that was taken (w-78343).
    fn taken_without_receipt(&self, term: TermId, pending: &PendingWorkerReadiness) -> bool {
        let state = self.app.state::<AppState>();
        let agent = state.agent_terms().get(&term).copied();
        let heard_since = pending
            .submitted
            .as_ref()
            .is_some_and(|receipt| receipt.try_recv().is_ok());
        let mut pane = LaunchPane {
            state: &state,
            term,
            briefing: &pending.briefing,
            glyph: pending.composer,
            agent,
            deadline: ready_timeout_for(agent),
            submitted: heard_since,
            at_deadline: true,
        };
        let Some(witness) = zerocode_pty::briefing::taken_without_receipt(&mut pane) else {
            return false;
        };
        // Which word seated it is kept, so the lost receipts can be counted
        // by what still told the window.
        let said = match witness {
            zerocode_pty::briefing::Witness::LateReceipt => "its receipt heard after the deadline",
            zerocode_pty::briefing::Witness::ReportedTurn => "a turn its hooks reported",
            zerocode_pty::briefing::Witness::Transcript => "its transcript holding the briefing",
        };
        note_window_event(
            state.local_data_root(),
            &format!("term {term} seated without its submission receipt: {said}"),
        );
        true
    }
}

/// A worker's pane as the briefing watch reads and types at it (t-74381,
/// t-74919).
struct LaunchPane<'a> {
    state: &'a AppState,
    term: TermId,
    briefing: &'a str,
    /// The composer glyph the retype waits for; a launch asked only what its
    /// provider said ([`TeamWindow::taken_without_receipt`]) types nothing.
    glyph: Option<char>,
    agent: Option<&'static str>,
    /// The agent's own readiness deadline, which the retype pays.
    deadline: Duration,
    /// This launch's receipt was heard — by `await_prompt_submission`, or
    /// after its deadline ([`TeamWindow::taken_without_receipt`]).
    submitted: bool,
    /// Asked once at the receipt's deadline rather than watched
    /// ([`TeamWindow::taken_without_receipt`]): a rest its hooks reported
    /// counts only when it ended a turn they saw run
    /// ([`briefing_turn_reported`]).
    at_deadline: bool,
}

/// SessionStart also initializes the turn clock, so that clock alone proves
/// no input was taken. A real finish can arrive before the watch starts;
/// unlike a session boundary it does prove that the agent ran a turn.
fn briefing_work_reported(state: zerocode_core::hook::HookState, session_boundary: bool) -> bool {
    use zerocode_core::hook::HookState;
    match state {
        HookState::Working | HookState::NeedsAttention => true,
        HookState::Done => !session_boundary,
        HookState::Idle => false,
    }
}

/// Whether the hooks of a pane whose receipt never came reported a turn it
/// ran (t-78356), from its row: the state, whether a rest is a session
/// boundary, when the turn began and when the state was entered.
///
/// Stricter than [`briefing_work_reported`] on a rest: a `Notification`
/// whose words say the agent parked at its prompt ("waiting for your
/// input") reads as `Done`, and a pane that never took its briefing parks
/// there too. A rest counts only when it ended a turn the hooks saw begin
/// before it — after a rest the next report starts the turn's clock, so a
/// rest reported straight after another rest began its turn as it began
/// itself.
fn briefing_turn_reported(
    state: zerocode_core::hook::HookState,
    session_boundary: bool,
    turn_started_at: Option<i64>,
    state_started_at: i64,
) -> bool {
    match state {
        zerocode_core::hook::HookState::Done => {
            !session_boundary && turn_started_at.is_some_and(|started| started < state_started_at)
        }
        _ => briefing_work_reported(state, session_boundary),
    }
}

/// Whether the provider's own transcript at `transcript` took `briefing` as
/// the prompt that opened its turn (t-78356): the record a CLI writes for a
/// prompt it took, read whether or not its submit hook ever reached the
/// window. Its newest naming prompt is asked whole, past the frames around a
/// paste, and must hold all of the briefing's words: another launch's
/// briefing shares this one's preamble and parts only at its task.
fn briefing_recorded(transcript: &std::path::Path, briefing: &str) -> bool {
    zerocode_core::transcript::last_naming_prompt_words(transcript)
        .is_some_and(|prompt| zerocode_pty::briefing::prompt_is_briefing(&prompt, briefing))
}

impl zerocode_pty::briefing::BriefingPane for LaunchPane<'_> {
    fn submitted(&mut self) -> bool {
        self.submitted || crate::human_input::taken(self.term) > 0
    }

    fn working(&mut self) -> bool {
        self.state
            .pane_states()
            .get(&self.term)
            .is_some_and(|pane| {
                if self.at_deadline {
                    briefing_turn_reported(
                        pane.state,
                        pane.session_boundary,
                        pane.turn_started_at,
                        pane.state_started_at,
                    )
                } else {
                    briefing_work_reported(pane.state, pane.session_boundary)
                }
            })
    }

    fn recorded(&mut self) -> bool {
        let transcript = self
            .state
            .pane_sessions()
            .get(&self.term)
            .and_then(|session| session.transcript_path.clone());
        transcript.is_some_and(|path| briefing_recorded(std::path::Path::new(&path), self.briefing))
    }

    fn screen(&mut self) -> Option<String> {
        let held = self.state.terminals().handle(self.term)?;
        let pty = lock_pty(&held);
        let grid = pty.terminal().grid();
        let mut text = String::new();
        for index in 0..grid.scrollback_len() {
            text.push_str(&grid.scrollback_line(index));
            text.push('\n');
        }
        text.push_str(&grid.visible_text());
        Some(text)
    }

    /// The briefing typed once more, to the composer that stands by now:
    /// any sign of rest says go, on the agent's own quiet window and
    /// deadline.
    fn retype(&mut self) -> std::sync::mpsc::Receiver<DeliveryOutcome> {
        let (notify, waiting) = std::sync::mpsc::sync_channel(1);
        self.state.delivery_waiters().insert(self.term, notify);
        self.state.deliveries().insert(
            self.term,
            PromptDelivery::with_deadlines(
                self.briefing.to_string(),
                true,
                zerocode_pty::ReadySignal::Rest(self.glyph),
                Instant::now(),
                ready_quiet_for(self.agent),
                self.deadline,
            )
            .clearing(false)
            .guarded(zerocode_pty::ready::Guard::for_its_own_line(
                crate::cmd::terminal::launch_of(self.state, self.term),
            ))
            .words(composer_words_for(self.agent)),
        );
        waiting
    }

    fn withdraw(&mut self) {
        self.state.deliveries().remove(&self.term);
        self.state.delivery_waiters().remove(&self.term);
    }
}

impl agent_teams::Host for TeamWindow {
    /// The kill guard's own reading of the window's panes (t-80602), asked for
    /// `process-sweep` (t-78914).
    fn kill_roots(&self, caller: Option<u32>) -> Option<zerocode_hookd::KillRoots> {
        use zerocode_hookd::KillWitness as _;
        let pane_key = caller
            .map(|term| format!("term-{term}"))
            .unwrap_or_default();
        Some(crate::kill_witness::PaneProcesses.roots(&pane_key))
    }

    /// The Codex lease a split of `command` will need, taken now — before its
    /// caller takes the team table (t-51380).
    fn prepare_launch(&self, command: &str) -> Option<hooks::PreparedLaunch> {
        let agent = split_launch_agent(command)?;
        let state = self.app.state::<AppState>();
        Some(hooks::prepare_launch(
            state.config_root(),
            state.local_data_root(),
            agent,
        ))
    }

    /// Who the agent in this terminal is, asked by the ledger road under its
    /// own guard. See [`receipt_actor_of`] for why the answer is a digest of
    /// the agent's session and why `None` is a real answer.
    fn actor_for(&self, term: TermId) -> Option<String> {
        receipt_actor_of(&self.app.state::<AppState>(), term)
    }

    /// A run's empty chair was just sat from `leader_term` (t-21908): its
    /// sleepers are asked for their seats by the pass a restored coordinator
    /// tab runs at mount, off the beat.
    fn coordinator_sat(&self, leader_term: TermId) {
        schedule_orchestration_restore(&self.app, leader_term);
    }

    /// The surface's own word (`note_term_detached`, t-57705): the person
    /// closed this pane and its agent kept running. A window whose surface
    /// never said so answers `false`, as it always did.
    fn pane_detached(&self, term: TermId) -> bool {
        orchestration::term_detached(term)
    }

    /// The wake's own table, which its receipt watch walks: a row stands
    /// until the pane's `working` hook or the watch's give-up removes it.
    fn wake_words_pending(&self, term: TermId) -> bool {
        self.app.state::<AppState>().pending_nudges().holds(term)
    }

    /// The panes the pump is typing at, the panes with prompts queued behind
    /// that, and a fresh zo worker whose briefing waits for its channel
    /// (t-52566) — each table asked under its own lock and let go.
    fn prompts_on_their_way(&self) -> std::collections::HashSet<TermId> {
        let state = self.app.state::<AppState>();
        let mut terms: std::collections::HashSet<TermId> =
            state.deliveries().keys().copied().collect();
        terms.extend(
            state
                .prompt_queue()
                .iter()
                .filter(|(_, queued)| !queued.is_empty())
                .map(|(term, _)| *term),
        );
        terms.extend(state.zo_worker_deliveries().keys().copied());
        terms
    }

    /// The launch this terminal is holding, straight from the window's own
    /// record. See [`agent_teams::Host::launch_token_of`] for why the pointer
    /// road is the one that has to ask.
    fn launch_token_of(&self, term: TermId) -> Option<String> {
        self.app
            .state::<AppState>()
            .launch_tokens()
            .get(&term)
            .cloned()
    }

    /// Which agent this window launched into the terminal, as the catalog
    /// spells it — the launch record, not a title sniff. The mail pointer's
    /// cursor exception reads this.
    fn agent_of(&self, term: TermId) -> Option<String> {
        let state = self.app.state::<AppState>();
        let held = { state.agent_terms().get(&term).copied() };
        held.map(str::to_string)
    }

    /// Which managed login this pane was launched as — the record every
    /// Claude launch road writes when its pane is held (t-7538).
    fn pane_login(&self, term: TermId) -> Option<agent_teams::PaneLogin> {
        self.app
            .state::<AppState>()
            .pane_accounts()
            .get(&term)
            .cloned()
    }

    /// Every Claude pane's recorded login (t-46106): the login records, read
    /// once, kept for the panes whose launch record names `claude`.
    fn claude_pane_logins(&self) -> Vec<(TermId, agent_teams::PaneLogin)> {
        let state = self.app.state::<AppState>();
        let logins: Vec<(TermId, agent_teams::PaneLogin)> = state
            .pane_accounts()
            .iter()
            .map(|(term, login)| (*term, login.clone()))
            .collect();
        let agents = state.agent_terms();
        logins
            .into_iter()
            .filter(|(term, _)| {
                agents.get(term).copied() == Some(zerocode_core::AgentKind::Claude.slug())
            })
            .collect()
    }

    fn between_turns(&self, term: TermId) -> bool {
        let state = self.app.state::<AppState>();
        let done = state
            .pane_states()
            .get(&term)
            .is_some_and(|pane| pane.state == zerocode_core::hook::HookState::Done);
        done && turn_rests_on_an_empty_line(self, term) && output_settled(&state, term)
    }

    /// The typing door's own record (`type_prompt_at_term`): a delivery the
    /// pump is carrying for this pane, or one queued behind it. Each map is
    /// asked under its own lock and let go before the next (t-46106).
    fn typing_in_flight(&self, term: TermId) -> bool {
        let state = self.app.state::<AppState>();
        let delivering = state.deliveries().contains_key(&term);
        delivering
            || state
                .prompt_queue()
                .get(&term)
                .is_some_and(|queued| !queued.is_empty())
    }

    /// Hold this pane's prompts in its queue from the empty observation
    /// through commit, under the registration door's own lock, so a pointer
    /// either registers first and defers the move or queues behind it. The
    /// ledger's write runs with that lock let go (t-74974): the pump turns
    /// every pane under it, and one move must not stop the others' output.
    /// The hook's word is held still while it is read and while `commit`
    /// runs (t-46106): a report that the pane took a tool waits on the pane's
    /// own hold, not on the map's lock, which the pump reads (t-75383).
    fn with_between_turns_observation(&self, term: TermId, commit: &mut dyn FnMut()) {
        let state = self.app.state::<AppState>();
        let runtime = state.shell_runtime();
        let lines = crate::prompt_transaction::PromptLines {
            deliveries: &runtime.deliveries,
            waiters: &runtime.delivery_waiters,
            queue: &runtime.prompt_queue,
            moving: &runtime.moving_terms,
        };
        crate::prompt_transaction::with_no_prompt_in_flight(&lines, term, &mut || {
            crate::prompt_transaction::observed_then_committed(
                &runtime.pane_states,
                &runtime.pane_holds,
                term,
                &|states| {
                    states
                        .get(&term)
                        .is_some_and(|pane| pane.state == zerocode_core::hook::HookState::Done)
                        && turn_rests_on_an_empty_line(self, term)
                        && output_settled(&state, term)
                },
                commit,
            );
        });
        // A prompt the move held, and the bytes the pump left for the hold.
        state.cadence().wake();
    }

    fn follow_account_switch(&self, now_ms: i64) {
        let state = self.app.state::<AppState>();
        crate::account_switch::follow_with(
            self,
            &crate::account_switch::WindowDoors { state: &state },
            now_ms,
        );
    }

    /// The line the board draws: `zo`'s home's (t-131644).
    fn build_line(&self) -> Option<zerocode_core::line::Line> {
        zerocode_core::line::zo_home().map(|home| zerocode_core::line::Line::at(&home))
    }

    /// The checkout this window put the pane in, read off the same two
    /// records `answer_team_command` already resolves a caller's tree from:
    /// the pane's launch environment first, its reported seat second.
    fn worktree_of(&self, term: TermId) -> Option<PathBuf> {
        let state = self.app.state::<AppState>();
        let env = { state.team_envs().get(&term).cloned() };
        env.as_deref()
            .and_then(pane_worktree)
            .or_else(|| seated_worktree(&state, term).map(PathBuf::from))
    }

    fn worker_destination(&self, leader: TermId) -> Option<PathBuf> {
        let state = self.app.state::<AppState>();
        let env = state.team_envs().get(&leader).cloned()?;
        Some(split_checkout(&state, &env))
    }

    fn agent_pane_terms(&self) -> Vec<u32> {
        self.app
            .state::<AppState>()
            .agent_terms()
            .keys()
            .copied()
            .collect()
    }

    fn agent_cwd(&self, term: TermId) -> Option<PathBuf> {
        self.app
            .state::<AppState>()
            .pane_cwds()
            .get(&term)
            .map(PathBuf::from)
    }

    fn shell_in_front(&self, term: TermId) -> bool {
        shell_in_front_of(&self.app.state::<AppState>(), term)
    }

    /// The pane's own terminal on whether its provider is at rest
    /// (t-21565): the pty's silence, and whether the catalog row's ready
    /// mark is the composer on screen. The screen is copied only for a row
    /// whose mark is a glyph, and only for a pane whose hook facts still say
    /// mid-turn — the one caller asks for no other.
    fn provider_rest(&self, term: TermId) -> agent_teams::ProviderRest {
        let state = self.app.state::<AppState>();
        let Some(held) = state.terminals().handle(term) else {
            return agent_teams::ProviderRest::default();
        };
        let mark = { state.agent_terms().get(&term).copied() }
            .and_then(zerocode_core::agent_capabilities)
            .map(|caps| caps.startup.mark);
        let pty = lock_pty(&held);
        let silent_ms = pty
            .last_output_epoch_ms()
            .map(|at| crate::now_epoch_ms().saturating_sub(at));
        let grid = pty.terminal().grid();
        let prompt_shown = mark.is_some_and(|mark| {
            crate::orchestration::ready_prompt_shown(
                mark,
                &grid.visible_text(),
                grid.cursor_visible(),
            )
        });
        agent_teams::ProviderRest {
            silent_ms,
            prompt_shown,
        }
    }

    fn split(
        &self,
        team: &str,
        leader: TermId,
        from_term: TermId,
        pane: &str,
        direction: zerocode_core::agent_teams::Direction,
        command: &str,
        token: &str,
    ) -> Option<TermId> {
        let state = self.app.state::<AppState>();
        // Which helper this pane is, when the split said (zo's
        // `-e ZO_AGENT_ID`): taken first, so a refusal below leaves nothing
        // for the caller's guard to sweep, and said on `term:split`.
        let helper = agent_teams::take_split_helper(token);
        let worker_host = agent_teams::take_worker_host_ask(token);
        let worker_surface = worker_host.is_some();
        // Every road that opens a team writes its leader's record — a launch,
        // or the grant to an agent typed into a shell. A leader without one is
        // refused with the reason, which the shim prints.
        let Some(leader_env) = state.team_envs().get(&leader).cloned() else {
            let reason = format!(
                "the leader pane (term {leader}) has no launch record to seat a worker beside"
            );
            note_window_event(state.local_data_root(), &reason);
            carry_worker_start_refusal(token, worker_surface, &reason);
            return None;
        };
        // The teammate works where the leader works. Asked of the leader's own
        // launch rather than of the window's active workspace: by the time a
        // teammate is asked for, the person may be looking at another checkout
        // entirely, and an agent started in the wrong tree is worse than one
        // that never started.
        //
        // That is what this line has always said and, until now, not done — it
        // read the window's active workspace, which is the very answer the
        // paragraph above rules out. The leader's own environment carries the
        // tree it was started in, so the honest answer was already in hand.
        let seated = || {
            worker_host
                .as_ref()
                .and_then(|ask| ask.leader_checkout.clone())
                .unwrap_or_else(|| split_checkout(&state, &leader_env))
        };
        /* A `--worktree` worker gets a fresh checkout of the leader's own
         * repository, cut by the same machinery as the automations' per-run
         * checkouts — the person's workspace-creation preferences included —
         * and refused the same way: a creation git turns down ends the split
         * rather than quietly seating the worker in the shared tree — silent
         * sharing is the exact hazard the flag exists to name. Git's own
         * words go to the window log, because "could not open a pane" cannot
         * distinguish a leader outside any repository from a spawn that
         * failed. The pair travels to the failure path below so a spawn that
         * never happened does not leave an empty checkout behind. */
        let seat_words = worker_host.as_ref().and_then(|ask| ask.seat.clone());
        let restored = worker_host.as_ref().and_then(|ask| ask.resumed);
        let placement = worker_host
            .as_ref()
            .map(|ask| ask.placement.clone())
            .unwrap_or(agent_teams::WorkerHostPlacement::Inherited);
        // Kept for the trust flag below: the match takes the placement.
        let placed = placement.clone();
        let recorded_own = worker_host.as_ref().is_some_and(|ask| ask.in_worktree);
        let (isolated, root) = match placement {
            agent_teams::WorkerHostPlacement::Inherited => (None, seated()),
            agent_teams::WorkerHostPlacement::New(name) => {
                let prefs = load_settings_for_boot(state.settings())
                    .document
                    .workspace_creation_prefs;
                match worker_worktree(&seated(), &name, &prefs) {
                    Ok((orchestrator, path)) => {
                        let isolated = IsolatedWorkerCheckout { orchestrator, path };
                        let root = isolated.path.clone();
                        (Some(isolated), root)
                    }
                    Err(refusal) => {
                        let reason =
                            format!("the --worktree checkout for {name} was refused: {refusal}");
                        note_window_event(state.local_data_root(), &reason);
                        carry_worker_start_refusal(token, worker_surface, &reason);
                        return None;
                    }
                }
            }
            agent_teams::WorkerHostPlacement::Existing(path) => {
                let root = PathBuf::from(&path);
                if !root.is_dir() {
                    let reason = format!("the worker's existing checkout is gone ({path})");
                    note_window_event(state.local_data_root(), &reason);
                    if worker_surface {
                        agent_teams::place_worker_host_failure(
                            token,
                            agent_teams::HostStartFailure::permanent(&reason),
                        );
                    }
                    return None;
                }
                (None, root)
            }
        };
        let worker_isolated = worker_surface && isolated.is_some();
        let term = state.take_term_id();
        // The capability arrives with the request now — the journaled split
        // lane digests it into the operation it records before this host
        // runs, so a token minted here would name a different child than the
        // record does. Registration and its rollback stay this function's.
        let mut env = agent_teams::teammate_env(team, pane, token, &leader_env);
        // An empty command is tmux's own default — a shell. A teammate is
        // normally handed `claude …`, and the shell case is what keeps a
        // leader that opened a scratch pane from failing. Resolved BEFORE the
        // environment is finished, because which agent this is decides part of
        // that environment.
        let words = split_command(command);
        // A summons that is a LINE OF SHELL is run by one, the way tmux runs
        // every split command. Split into argv it began with the program
        // `cd`, and the pane died at birth while its agent lived on
        // in-process, invisible. The argv road stays for everything else:
        // the splitter, not a shell, is the security argument for
        // settings-fed commands, and a shell line arrives only from an
        // agent speaking tmux at this window.
        let shell_line = command_is_shell(&words);
        let (program, mut args) = if shell_line {
            shell_spawn(command)
        } else {
            match words.split_first() {
                Some((program, args)) => (program.clone(), args.to_vec()),
                None => (
                    split_command(
                        &load_settings_for_boot(state.settings())
                            .document
                            .terminal_command,
                    )
                    .first()?
                    .clone(),
                    Vec::new(),
                ),
            }
        };
        // The program the pane MEANS — the judge for agent, account and
        // dialect. For a shell line that is the program the line leaves
        // running, never the shell that carries it: `sh` is nobody's agent.
        let spoken = if shell_line {
            shell_spoken_program(&words)
        } else {
            Some(program.clone())
        };
        // Claude's native install answers to a bare version number
        // (`…/versions/2.1.241`), a name no detect table can know. The
        // summons still says which world sent it: only Agent Teams writes
        // `CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS=1` into its own line, and
        // Agent Teams summons claude.
        let team_summons = shell_line
            && words
                .iter()
                .any(|word| word == "CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS=1");
        // Which agent it is, and therefore where its own home is. A teammate
        // is an agent launch like any other: Codex on the mirror lane reads
        // its hook out of a home this window makes, and a launch that skipped
        // this would be an agent whose hook is written where nothing looks.
        let named = spoken
            .as_deref()
            .and_then(agent_for_program)
            .or_else(|| team_summons.then_some("claude"));
        // And what that agent can do, off its row: the trust menu, the
        // pointer route and the acknowledgement transport below are each the
        // table's answer, not a name this door knows.
        let caps = named.and_then(zerocode_core::agent_capabilities);
        let launches = &crate::conversation_wake::PANE_LAUNCHES;
        let opening = if worker_host.as_ref().is_some_and(|ask| ask.check_checkout) {
            // The window can open a teamless terminal alongside this split.
            // Check and register the new launch under the same lock it uses.
            match launches.opening_checked(term, named, &root, |current| {
                crate::orchestration::peer_room::checkout_beside_during_spawn(
                    self, &root, from_term, current,
                )
                .and_then(|checkout| checkout.refusal(None, ""))
            }) {
                Ok(opening) => Some(opening),
                Err(reason) => {
                    carry_worker_start_refusal(token, worker_surface, &reason);
                    return None;
                }
            }
        } else {
            named.map(|agent| launches.opening(term, Some(agent), &root))
        };
        // A Codex teammate may share the mirror with workers from another
        // blocking team task, or with a worker from a previous window during
        // restart. Keep its inter-process launch lease alive through the PTY
        // spawn; syncing and then dropping the lease before spawn leaves the
        // exact refresh-token window this gate is meant to close.
        let mut _auth_launch_lock = None;
        if let Some(agent) = named {
            // A worker launch consumes both halves of the saved launch plan.
            // `Catalog` already put the argument half on the command line; the
            // host owns the environment half because it is the process-spawn
            // boundary. Dropping it here made Settings show an environment
            // that every coordinator-summoned worker silently ignored.
            let launch_override = match stored_launch_override(state.settings(), agent) {
                Ok(held) => held,
                Err(error) => {
                    let reason = format!(
                        "a worker launch could not read the {agent} launch settings: {error}"
                    );
                    cleanup_failed_worker_checkout(
                        state.local_data_root(),
                        isolated.as_ref(),
                        &reason,
                    );
                    carry_worker_start_refusal(token, worker_surface, &reason);
                    return None;
                }
            };
            env.extend(zerocode_core::launch_plan(agent, launch_override.as_ref()).env);
            // A teammate is a named launch like any other, so it goes through
            // the one account door (`account_env_for`) that resume, launch and
            // automation go through. Without it the whole of a teammate's
            // account came from `teammate_env`, which copies the LEADER's
            // environment — so a claude summoning a codex handed that codex
            // claude's account variables and none of its own. That is the
            // exact case the person asked for by name: codex calling cc, cc
            // calling codex.
            //
            // After the team's environment and before the agent's own home,
            // which is the launch road's order: the account is the more
            // specific answer than the team's, and the home is more specific
            // still.
            let account_env = match account_env_for(state.config_root(), agent) {
                Ok(env) => env,
                Err(error) => {
                    let reason =
                        format!("a worker launch could not prepare the {agent} account: {error}");
                    cleanup_failed_worker_checkout(
                        state.local_data_root(),
                        isolated.as_ref(),
                        &reason,
                    );
                    carry_worker_start_refusal(token, worker_surface, &reason);
                    return None;
                }
            };
            env.extend(account_env);
            // Authenticate with the program the catalogue actually found.  A
            // provider-native team may be carried by a shell line, so the
            // shell binary itself is not an authentication oracle; `spoken`
            // is the foreground agent and the catalogue remains the common
            // source for aliases and native-version installs.
            let auth_program = agent_program(agent)
                .or_else(|| spoken.clone())
                .unwrap_or_else(|| program.clone());
            // The readiness snapshot at LAUNCH freshness (t-3996), read
            // before the door so a refusal can say what the witnesses saw
            // and how old that word is. The door still decides: an
            // override in a launch environment is a login no file witness
            // can see, and the door's own CLI oracle is the one that may
            // accuse. A snapshot the door repaired or proved wrong is
            // forgotten, so the next look re-observes.
            let readiness = readiness_runtime::ensure(agent, Purpose::Launch);
            if let Err(error) =
                accounts::require_unattended_login(state.config_root(), &auth_program, agent, &env)
            {
                let reason = readiness_runtime::refusal_with_evidence(
                    &format!("an unattended worker cannot start: {error}"),
                    &readiness,
                );
                cleanup_failed_worker_checkout(state.local_data_root(), isolated.as_ref(), &reason);
                carry_worker_start_refusal(token, worker_surface, &reason);
                return None;
            }
            if readiness.auth == AuthState::Unauthorized {
                readiness_runtime::invalidate(agent);
            }
            let (agent_env, launch_lock) = hooks::agent_launch_env_with_lock(
                state.config_root(),
                state.local_data_root(),
                agent,
            );
            env.extend(agent_env);
            _auth_launch_lock = launch_lock;
        }
        // Its own hook coordinates, so the board sees a teammate as an agent
        // rather than as an unexplained shell — and the launch token so a
        // straggler from whatever was in this pane before cannot repaint it.
        let launch_token = new_launch_token(term);
        env.extend(hooks::pty_env(
            &hooks::pane_key_of(term),
            Some(&launch_token),
            &root,
            pty_path_in(&env),
        ));
        if let Some(ask) = worker_host.as_ref() {
            env.extend(agent_teams::worker_identity_env(&ask.run, &ask.worker));
            hooks::mark_selection_seeded(&mut env, &ask.prompt);
        }
        // And its own team shims back on the FRONT of that — last, because
        // `pty_env` decides a `PATH` of its own and the later pair wins at
        // spawn time.
        //
        // Without this line a summoned worker had no `zerocode-orc` at all: its
        // environment began as a copy of the leader's `<shims>:<real>` and
        // ended as `pty_env`'s `<mirror-shims>:<hydrated>`. So the one command
        // every worker's briefing tells it to run — `zerocode-orc send --type
        // worker_done` — was not on its PATH, and no dispatch this window
        // summoned could ever be closed by the worker doing it.
        //
        // Built from the PATH THIS environment ended with, never from the
        // process's: the mirror shims are in that value, and rebuilding from
        // `std::env` would drop them and take the nested-run page with them.
        let dialect = if team_summons {
            // A pane summoned in tmux dialect keeps tmux's furniture — a
            // real tmux never strips `TMUX` from a pane it opened.
            zerocode_core::agent_teams::Dialect::Tmux
        } else {
            match spoken.as_deref() {
                Some(program) => zerocode_core::agent_teams::Dialect::of(program),
                None => zerocode_core::agent_teams::Dialect::Ledger,
            }
        };
        let base = env
            .iter()
            .rev()
            .find(|(name, _)| name == "PATH")
            .map(|(_, value)| value.as_str())
            .unwrap_or_default();
        if let Some(path) = agent_teams::teammate_path(
            state.local_data_root(),
            dialect,
            base,
            hooks::worker_open_shim_dir().as_deref(),
        ) {
            env.push(("PATH".into(), path));
        }
        // A worker that does not speak tmux is not told it is inside one. The
        // three variables come from the LEADER by inheritance (`teammate_env`
        // copies its environment), so a claude leader summoning a codex worker
        // hands it a multiplexer that is not on its PATH and never was — the
        // exact state `team_launch_env` refuses to create for a leader, arrived
        // at from the other side.
        if dialect != zerocode_core::agent_teams::Dialect::Tmux {
            env.retain(|(name, _)| {
                name != "TMUX"
                    && name != "TMUX_PANE"
                    && name != "CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS"
            });
        }
        // The same pre-mark the launch and resume roads make (P0-8). It matters
        // more here than on either of them: a teammate stopped on a trust menu
        // is waiting for a keystroke from a person who is looking at the
        // leader's screen, and an orchestration that has to be typed at is the
        // opposite of the one that was asked for. Written after the
        // environment is complete because the mark reads the config homes
        // (`CODEX_HOME`, `CLAUDE_CONFIG_DIR`) the lines above may just have
        // handed out.
        if let Some(preset) = caps.and_then(|caps| caps.trust_menu())
            && let Err(error) = agent_trust_presets::mark_workspace_trusted(preset, &root, &env)
        {
            let agent = named.unwrap_or_default();
            let reason = format!("the {agent} trust preset was not written: {error}");
            cleanup_failed_worker_checkout(state.local_data_root(), isolated.as_ref(), &reason);
            carry_worker_start_refusal(token, worker_surface, &reason);
            return None;
        }
        // A CLI whose trust menu is answered by a one-launch flag rather than
        // an artifact (devin, t-124593) is told that flag here, and only for
        // a checkout the ledger cut for this worker — the one this split just
        // cut (`--worktree`, `--bare` too), or one the ledger records as the
        // worker's own (an inherited attempt's, a handover's, a reseat's, a
        // restored pane's): never a person's pane, the leader's checkout or a
        // folder the ledger did not cut (t-124593 D1).
        args.extend(trust_flag_words(
            caps,
            cut_by_the_ledger(&placed, isolated.is_some(), recorded_own),
        ));
        // Codex workers get an optional, per-process app server only after the
        // final environment, account, worktree and trust decisions exist. A
        // capability or sidecar refusal leaves argv untouched and the proven
        // PTY pointer path remains available.
        let (codex_route, codex_route_error) = if worker_surface
            && caps.is_some_and(|caps| caps.pointer_route == Some(PointerRoute::CodexAppServer))
        {
            match codex_queue::prepare(Path::new(&program), &mut args, &root, &env) {
                Ok(route) => (Some(route), None),
                Err(error) => {
                    note_window_event(
                        state.local_data_root(),
                        &format!("Codex native pointer route unavailable; using PTY: {error}"),
                    );
                    (None, error.degrades().then_some(error))
                }
            }
        } else {
            (None, None)
        };
        let previous_pane_token = agent_teams::remember_pane_token(team, pane, token.to_string());
        if let Some(session) = worker_host.as_ref().and_then(|ask| ask.session.clone()) {
            state.pane_sessions().insert(term, session);
        }
        let pty = match PtyLane::spawn(
            &program,
            &args,
            Some(&root),
            &env,
            PTY_BIRTH_ROWS,
            PTY_BIRTH_COLS,
        ) {
            Ok(pty) => pty,
            Err(error) => {
                state.pane_sessions().remove(&term);
                hooks::forget_spawned_worktree(term);
                let reason = format!("a worker process failed to spawn {program}: {error}");
                agent_teams::restore_pane_token(team, pane, previous_pane_token);
                cleanup_failed_worker_checkout(state.local_data_root(), isolated.as_ref(), &reason);
                carry_worker_start_refusal(token, worker_surface, &reason);
                return None;
            }
        };
        if let Some(opening) = opening {
            opening.opened();
        }
        note_window_event(
            state.local_data_root(),
            &format!("term {term} spawned {program}"),
        );
        // The one process of this pane a way out may end (t-76504).
        if let Some(agent) = named {
            crate::pane_leftovers::launched(term, pty.pid(), agent);
        }
        state.hold_terminal(term, pty);
        if worker_isolated && let Some(checkout) = isolated.as_ref() {
            state.isolated_worker_terms().insert(term, checkout.clone());
        }
        let launch = crate::cmd::terminal::launch_fingerprint(&launch_token);
        state.launch_tokens().insert(term, launch_token);
        if let Some(agent) = named {
            state.agent_terms().insert(term, agent);
        }
        note_pane_account(&state, term, &env);
        if let Some(error) = codex_route_error {
            let _ = self.app.emit(
                "codex-route:degraded",
                CodexRouteDegraded {
                    term,
                    reason: error.to_string(),
                },
            );
        }
        if let Some(route) = codex_route {
            route.commit(term);
        }
        let readiness = worker_host
            .filter(|ask| ask.resumed.is_some() || !ask.prompt.trim().is_empty())
            .map(|prompt| {
                /* A restored process proves its composer is ready without
                 * receiving the task yet. The shell delivers that prose only
                 * after `worker_reseated` is durable; otherwise a fast agent
                 * can report completion while its row is still Sleeping. */
                let restoring = prompt.resumed.is_some();
                let submitted_prompt = (!restoring).then(|| prompt.prompt.clone());
                let briefing = submitted_prompt.clone().unwrap_or_default();
                let composer = match ready_signal_for(named) {
                    zerocode_pty::ReadySignal::Prompt(glyph)
                    | zerocode_pty::ReadySignal::AltScreenPrompt(glyph) => Some(glyph),
                    _ => None,
                };
                let timeout = Duration::from_millis(u64::from(prompt.timeout_ms));
                let started = Instant::now();
                let (notify, waiting) = std::sync::mpsc::sync_channel(1);
                state.delivery_waiters().insert(term, notify);
                let submitted = submitted_prompt.as_ref().and_then(|_| {
                    named
                        .and_then(AgentKind::from_slug)
                        .filter(|agent| agent.reports_prompt_submit())
                        .map(|_| {
                            let (notify, waiting) = std::sync::mpsc::sync_channel(1);
                            state.worker_prompt_submits().insert(term, notify);
                            waiting
                        })
                });
                let delivery = PromptDelivery::with_deadlines(
                    submitted_prompt.unwrap_or_default(),
                    !restoring,
                    ready_signal_for(named),
                    started,
                    ready_quiet_for(named),
                    timeout,
                )
                .clearing(false)
                // The briefing owns its composer — new, empty, the window's
                // own — and yields only to the pane being relaunched under
                // it, which would make these words the last occupant's.
                .guarded(zerocode_pty::ready::Guard::for_its_own_line(Some(launch)))
                // Pasted or typed as the row says (t-17274); a restored
                // process's wait carries no words and so writes none.
                .words(composer_words_for(named));
                if !restoring && caps.is_some_and(|caps| caps.submit_ack == SubmitAck::Channel) {
                    // A channel-acknowledged agent's submission receipt is the
                    // channel's turn/start frame. Park the composer delivery
                    // until the subscriber has joined, or a fast turn can
                    // start and end before anything is listening. No clear
                    // keys are sent: the launch composer is empty and Zo
                    // treats C0 as text.
                    state.zo_worker_deliveries().insert(term, delivery);
                } else {
                    state.deliveries().insert(term, delivery);
                }
                (
                    waiting,
                    submitted,
                    started + timeout + RECEIPT_WAIT,
                    restoring,
                    briefing,
                    composer,
                )
            });
        // Who started it — the same edge the board's subagent tree is drawn
        // from, written at the one moment it is a fact. A teammate IS a
        // subagent, and this is the road that says so.
        state.pane_parents().insert(term, from_term);
        // And which helper the pane IS, when the split said (zo's pane lane,
        // t-3024): the pane ending is that helper finishing, and the forget
        // door retires it in the parent's roster by this id (t-3098).
        if let Some(helper) = helper.as_deref() {
            state.pane_helpers().insert(term, helper.to_string());
        }
        state.team_envs().insert(term, env);
        // Where the pane was seated, in the diagnostic log beside its spawn
        // line: the tab the sidebar reads (`term:worker` → the worktree card
        // whose path this names) or a split inside its parent. A worker that
        // never showed on a card left no way to tell which of the two it was
        // handed, or under which path (2026-09-20, w-5447).
        note_window_event(
            state.local_data_root(),
            &format!(
                "term {term} seated as worker of term {from_term} in {} ({})",
                root.display(),
                if worker_surface { "own tab" } else { "split" }
            ),
        );
        // A protocol worker owns its own tab even when this process restores
        // an existing conversation. Announcing a restore as a split first
        // briefly seats it inside the coordinator's tab.
        if worker_surface {
            let _ = self.app.emit(
                "term:worker",
                TermWorker {
                    parent: from_term,
                    term,
                    worktree: root.to_string_lossy().into_owned(),
                    agent: named.map(String::from),
                    resumed: restored.map(|one| one.as_str()),
                    helper,
                    seat: seat_words,
                    model: None,
                },
            );
        } else {
            let _ = self.app.emit(
                "term:split",
                TermSplit {
                    parent: from_term,
                    term,
                    direction: direction.as_str(),
                    agent: named.map(String::from),
                    helper,
                },
            );
        }
        state.cadence().wake();
        if let Some((waiting, submitted, deadline, restoring, briefing, composer)) = readiness {
            state.worker_readiness().insert(
                term,
                WorkerReadinessSlot {
                    pending: Some(PendingWorkerReadiness {
                        waiting,
                        submitted,
                        deadline,
                        team: team.to_string(),
                        pane: pane.to_string(),
                        previous_pane_token,
                        isolated,
                        restoring,
                        briefing,
                        composer,
                    }),
                    exited_screen: None,
                },
            );
        }
        // The seat answer, placed on the capability the ask rode in on: the
        // checkout that actually ended up under this pane — the leader's own
        // tree, or the fresh cut `isolated` holds. The split walk takes it
        // back on every road out and lands it on the worker row
        // (`worker_seated`), which is the only road the ledger has to this
        // fact: WHERE a pane opens is the window's placement decision, made
        // through the person's own workspace-creation preferences.
        agent_teams::place_seat_checkout(token, root.to_string_lossy().into_owned());
        Some(term)
    }

    fn provider_session(&self, term: TermId) -> Option<zerocode_core::ProviderSession> {
        self.app
            .state::<AppState>()
            .pane_sessions()
            .get(&term)
            .cloned()
    }

    fn permission_mode(&self, term: TermId) -> Option<String> {
        self.app
            .state::<AppState>()
            .pane_states()
            .get(&term)
            .and_then(|pane| pane.permission_mode.clone())
    }

    fn conversation_standing(
        &self,
        agent: &str,
        session: &zerocode_core::ProviderSession,
    ) -> Option<TermId> {
        let wanted = zerocode_core::conversation_key(agent, session)?;
        crate::conversation_wake::holding_pane(&self.app.state::<AppState>(), &wanted)
    }

    fn carry_session(&self, term: TermId, session: &zerocode_core::ProviderSession) {
        self.app
            .state::<AppState>()
            .pane_sessions()
            .entry(term)
            .or_insert_with(|| session.clone());
    }

    fn announce_reseated_worker(
        &self,
        term: TermId,
        worktree: &str,
        agent: &str,
        resumed: zerocode_core::orchestration::WorkerResume,
        model: Option<&str>,
    ) {
        let state = self.app.state::<AppState>();
        let Some(parent) = state.pane_parents().get(&term).copied() else {
            return;
        };
        // The helper this pane was cut as, if the split said — kept in the
        // same table the split wrote, so a reseat folds the same row.
        let helper = state.pane_helpers().get(&term).cloned();
        let _ = self.app.emit(
            "term:worker",
            TermWorker {
                parent,
                term,
                worktree: worktree.to_string(),
                agent: Some(agent.to_string()),
                resumed: Some(resumed.as_str()),
                helper,
                seat: None,
                model: model.map(str::to_string),
            },
        );
    }

    fn await_worker_ready(&self, term: TermId) -> Result<(), agent_teams::HostStartFailure> {
        let state = self.app.state::<AppState>();
        let pending = {
            let mut readiness = state.worker_readiness();
            let Some(slot) = readiness.get_mut(&term) else {
                return Ok(());
            };
            let Some(pending) = slot.pending.take() else {
                return Err(agent_teams::HostStartFailure::new(
                    "the worker readiness verdict is already being collected",
                    slot.exited_screen.clone(),
                ));
            };
            pending
        };
        let delivered = pending
            .waiting
            .recv_timeout(pending.deadline.saturating_duration_since(Instant::now()));
        let terminal_is_live = state.terminals().contains_key(&term);
        // The delivery pressed its Enter again itself when the report was
        // late (t-14037); a briefing it entered twice unanswered may still
        // be heard by the deadline.
        let entered = delivered.is_ok_and(DeliveryOutcome::entered);
        let accepted = entered
            && terminal_is_live
            && await_prompt_submission(pending.submitted.as_ref(), pending.deadline);
        // A terminal write can be lost during boot (t-74381), but the
        // provider's own receipt proves it was taken. The watch uses that
        // first and only falls back to a screen when it has no receipt:
        // a working TUI may have redrawn the briefing away (t-75907).
        let undelivered = if accepted && !pending.restoring {
            self.confirm_briefing(term, &pending)
        } else {
            None
        };
        if accepted && undelivered.is_none() && state.terminals().contains_key(&term) {
            state.worker_readiness().remove(&term);
            return Ok(());
        }
        // A fresh worker whose receipt the deadline did not bring may be at
        // work all the same (t-78356): the receipt rides one hook post, and
        // w-78348's never reached the window while it read files for 58 s
        // after taking its briefing — this road then killed it. What its
        // provider said of itself is asked first; a briefing nothing took
        // (w-78343, unsent in its composer) still fails below.
        if entered
            && terminal_is_live
            && !accepted
            && !pending.restoring
            && self.taken_without_receipt(term, &pending)
            && state.terminals().contains_key(&term)
        {
            state.worker_prompt_submits().remove(&term);
            state.deliveries().remove(&term);
            state.delivery_waiters().remove(&term);
            state.worker_readiness().remove(&term);
            return Ok(());
        }
        // A restored worker that is alive and at work is seated, briefing or
        // no briefing. The restore's wait carries no words — it only asks
        // the resumed TUI to show it is ready — and a signal is a thing a
        // busy program need not give (claude's was then a moment's silence,
        // which a worker that picked its task straight back up never gives:
        // it resumed, read its transcript, and went on typing; its composer
        // glyph since t-4530 is drawn once, and a wait can still miss it).
        // The failure road below then tore the pane down and killed
        // the process — a worker mid-task, gone for having been busy (live
        // report 2026-08-30: term 3 spawned 19:08:37, edited a file 19:09:07,
        // "did not accept its briefing: TimedOut" 19:09:37; the ledger left
        // sleeping). At work is the handshake on, or a write within the
        // launch patience; a resumed shell silent that long with no TUI
        // behind it is the case the road below is for.
        if pending.restoring && terminal_is_live {
            let at_work = state.terminals().handle(term).is_some_and(|held| {
                let pty = lock_pty(&held);
                pty.terminal().grid().bracketed_paste()
                    || pty
                        .last_output_at()
                        .is_some_and(|at| at.elapsed() < zerocode_pty::ready::PATIENCE)
            });
            if at_work {
                state.deliveries().remove(&term);
                state.delivery_waiters().remove(&term);
                state.worker_readiness().remove(&term);
                return Ok(());
            }
        }

        let reason = if let Some(why) = undelivered {
            why
        } else if entered && terminal_is_live {
            "the worker TUI never acknowledged the submitted briefing".to_string()
        } else if entered {
            "the worker exited while accepting its briefing".to_string()
        } else {
            // Asked while the delivery still waits, before the teardown below
            // takes it: the wait knows which door stayed shut.
            let unmet = state
                .deliveries()
                .get(&term)
                .and_then(|delivery| delivery.unmet(Instant::now()));
            briefing_refusal(&delivered, unmet)
        };
        let removed = state.terminals().remove(&term);
        let announce_exit = removed.is_some();
        let screen = removed
            .map(|pty| lock_pty(&pty).terminal().grid().visible_text())
            .or_else(|| {
                state
                    .worker_readiness()
                    .get(&term)
                    .and_then(|slot| slot.exited_screen.clone())
            });
        state.deliveries().remove(&term);
        state.zo_worker_deliveries().remove(&term);
        state.worker_prompt_submits().remove(&term);
        state.prompt_queue().remove(&term);
        agent_teams::restore_pane_token(&pending.team, &pending.pane, pending.previous_pane_token);
        // This re-enters the team table, which is why the whole method is an
        // explicit post-fence host phase rather than part of `split`.
        forget_term_state(&state, term, TermLedgerSettlement::Unrecorded);
        cleanup_failed_worker_checkout(state.local_data_root(), pending.isolated.as_ref(), &reason);
        state.worker_readiness().remove(&term);
        if announce_exit {
            let _ = self.app.emit("term:exited", TermGone { term });
        }
        Err(agent_teams::HostStartFailure::new(reason, screen))
    }

    fn send(&self, term: TermId, text: &str) -> bool {
        let state = self.app.state::<AppState>();
        state.cadence().wake();
        let Some(held) = state.terminals().handle(term) else {
            return false;
        };
        let mut pty = lock_pty(&held);
        pty.terminal_mut().grid_mut().view_to_bottom();
        pty.write_input(text.as_bytes()).is_ok()
    }

    fn paste(&self, term: TermId, text: &str) -> bool {
        self.pasted(term, text)
            .is_some_and(DeliveryOutcome::entered)
    }

    fn paste_continuation(
        &self,
        term: TermId,
        text: &str,
        worker: &str,
    ) -> Option<DeliveryOutcome> {
        let state = self.app.state::<AppState>();
        // Read before the words go: the Enter pressed again is for this
        // launch, on a line no hand has reached since (t-17037).
        let launch = crate::cmd::terminal::launch_of(&state, term);
        let hand = crate::human_input::line_of(term).1;
        let agent = state.agent_terms().get(&term).copied();
        // A restored worker's pane was started a moment ago: its
        // continuation waits for the program's start-up to hand over
        // (t-18353), where its row says it has one.
        let placed = Instant::now();
        let outcome = self.pasted_at(
            term,
            text,
            crate::cmd::terminal::PromptReadiness::MountingBesideADraft,
        )?;
        if let Some(agent) = agent {
            let session = self.provider_session(term).map(|held| held.id);
            // A continuation the pane reported taking is its own receipt:
            // the wake's line, so a restart leaves one per restored pane.
            if matches!(outcome, DeliveryOutcome::Delivered) {
                crate::restart_nudge_runtime::note_continuation_taken(
                    &state,
                    term,
                    agent,
                    session.as_deref().unwrap_or_default(),
                    placed.elapsed(),
                    worker,
                );
            }
            crate::restart_nudge_runtime::arm_left_unsent(
                &self.app,
                term,
                crate::restart_nudge_runtime::LeftUnsent {
                    agent,
                    session_id: session.as_deref().unwrap_or_default(),
                    text,
                    launch,
                    hand,
                },
                outcome,
                Some(crate::restart_nudge_runtime::Owed {
                    root: state.local_data_root().to_path_buf(),
                    worker: worker.to_string(),
                }),
            );
        }
        Some(outcome)
    }

    /// The integration record's verdict on this pane's zo, as the one sentence
    /// a ledger road reads before pasting a briefing at it.
    fn delivery_refusal(&self, term: TermId) -> Option<String> {
        zo_integration_runtime::delivery_refusal(&self.app, term)
    }

    fn mail_waiting_not_typed(&self, term: TermId, why: &str) {
        let _ = self.app.emit(
            crate::orchestration::MAIL_WAITING_NOT_TYPED_EVENT,
            serde_json::json!({ "term": term, "why": why }),
        );
    }

    fn mail_waiting_cleared(&self, term: TermId) {
        let _ = self.app.emit(
            crate::orchestration::MAIL_WAITING_CLEARED_EVENT,
            serde_json::json!({ "term": term }),
        );
    }

    fn line_holds_a_draft(&self, term: TermId) -> bool {
        self.reread_line(term);
        crate::human_input::line_of(term).0
    }

    fn reread_line(&self, term: TermId) {
        let state = self.app.state::<AppState>();
        let agent = state.agent_terms().get(&term).copied();
        if let (Some(agent), Some(held)) = (agent, state.terminals().handle(term)) {
            let pty = lock_pty(&held);
            crate::human_input::recheck_pty(term, agent, &pty);
        }
    }

    fn point(
        &self,
        term: TermId,
        line: &str,
        submit: bool,
    ) -> Option<std::sync::mpsc::Receiver<DeliveryOutcome>> {
        let state = self.app.state::<AppState>();
        let agent = state.agent_terms().get(&term).copied();
        // The beat never blocks: the delivery is registered with the pump
        // and the receipt goes back to the pointer pass, which reads it on a
        // later beat. The words are advice typed into a composer a person
        // may be using, so the draft-preserving readiness is the only one
        // this road ever takes.
        crate::cmd::terminal::type_prompt_at_term(
            &state,
            term,
            line.to_string(),
            submit,
            agent,
            crate::cmd::terminal::PromptReadiness::RestingBesideADraft,
        )
        .ok()
    }

    fn pane_exists(&self, term: TermId) -> bool {
        self.app.state::<AppState>().terminals().contains_key(&term)
    }

    fn jev_wire(&self) -> Option<crate::systemone::Wire> {
        Some(crate::systemone::Wire::of_this_machine())
    }

    fn off_the_beat(&self, job: Box<dyn FnOnce() + Send>) {
        // A thread that cannot be had asks nothing: running the job here
        // would hold the beat for as long as its socket waits.
        if let Err(why) = std::thread::Builder::new()
            .name("jev-off-the-beat".to_string())
            .spawn(job)
        {
            eprintln!("orchestration: a Jev question was not asked, no thread for it: {why}");
        }
    }

    fn quiet_since(&self, term: TermId, worker_started_ms: i64, now_ms: i64) -> Option<i64> {
        let state = self.app.state::<AppState>();
        let held = state.terminals().handle(term)?;
        // A hook that still says `working` outranks screen quiet, as long as
        // that hook is not stale (matching `pane_turn_is_alive`): if a Stop
        // hook was missed, silence still surfaces after STALE_AFTER_MS rather
        // than suppressing stall detection forever.
        if state.pane_states().get(&term).is_some_and(|pane| {
            pane.state == zerocode_core::hook::HookState::Working
                && pane.at > 0
                && now_ms.saturating_sub(pane.at) <= zerocode_core::interrupt::STALE_AFTER_MS
        }) {
            return None;
        }
        let last_output = lock_pty(&held).last_output_epoch_ms();
        quiet_since_output(last_output, worker_started_ms, now_ms)
    }

    fn background_running(&self, term: TermId) -> bool {
        crate::hooks::other_background_work(term)
            || self
                .app
                .state::<AppState>()
                .subagents()
                .get(&term)
                .is_some_and(|rows| crate::hooks::any_helper_running(rows))
    }

    fn decline_quiet_since(
        &self,
        term: TermId,
        worker_started_ms: i64,
        now_ms: i64,
        hook_outlived_ms: i64,
    ) -> Option<i64> {
        if let Some(since) = self.quiet_since(term, worker_started_ms, now_ms) {
            return Some(since);
        }
        // The hook says `working`: only a pty silent past its term outranks
        // it — a turn that is really working redraws its spinner
        // (`orchestration::note_paused_declines` has the numbers).
        let state = self.app.state::<AppState>();
        let held = state.terminals().handle(term)?;
        let last_output = lock_pty(&held).last_output_epoch_ms();
        quiet_since_output(last_output, worker_started_ms, now_ms)
            .filter(|since| now_ms.saturating_sub(*since) >= hook_outlived_ms)
    }

    fn capture(&self, term: TermId) -> Option<String> {
        let state = self.app.state::<AppState>();
        let held = state.terminals().handle(term)?;
        let text = lock_pty(&held).terminal().grid().visible_text();
        Some(text)
    }

    fn ask_usage(&self, gauge: &str) {
        crate::cmd::usage::ask_usage(&self.app, gauge);
    }

    fn quota_wall_marker(
        &self,
        term: TermId,
        agent: &str,
    ) -> Option<zerocode_core::orchestration::QuotaWallMarker> {
        // The table is asked before the grid is copied: an agent nobody
        // measured costs nothing per beat.
        if !crate::quota_wall::has_rule(agent, crate::quota_wall::StallCause::QuotaWall) {
            return None;
        }
        let transcript = self
            .provider_session(term)
            .and_then(|session| session.transcript_path)
            .map(std::path::PathBuf::from);
        let screen = self.capture(term);
        crate::quota_wall::marker_for(agent, screen.as_deref(), transcript.as_deref())
    }

    fn pane_wall(&self, term: TermId, agent: &str) -> Option<crate::quota_wall::PaneWall> {
        // The table is asked inside, before the file is opened: an agent
        // whose walls are screen words only, or that nobody measured, costs
        // a map lookup and no read.
        let transcript = self.provider_session(term)?.transcript_path?;
        crate::quota_wall::pane_wall_for(agent, std::path::Path::new(&transcript))
    }

    fn with_quota_wall_observation(
        &self,
        term: TermId,
        worker_started_ms: i64,
        agent: &str,
        commit: &mut dyn FnMut(zerocode_core::orchestration::QuotaWallMarker),
    ) {
        if !crate::quota_wall::has_rule(agent, crate::quota_wall::StallCause::QuotaWall) {
            return;
        }
        let transcript = self
            .provider_session(term)
            .and_then(|session| session.transcript_path)
            .map(std::path::PathBuf::from);
        self.with_quiet_screen(term, worker_started_ms, None, &mut |screen, _| {
            if let Some(marker) =
                crate::quota_wall::marker_for(agent, Some(screen), transcript.as_deref())
            {
                commit(marker);
            }
        });
    }

    fn classifier_decline_reading(
        &self,
        term: TermId,
        agent: &str,
    ) -> Option<crate::quota_wall::DeclineReading> {
        // The table is asked before the grid is copied: an agent nobody
        // measured costs nothing per beat.
        if !crate::quota_wall::witnesses_declines(agent) {
            return None;
        }
        let transcript = self
            .provider_session(term)
            .and_then(|session| session.transcript_path)
            .map(std::path::PathBuf::from);
        let screen = self.capture(term);
        crate::quota_wall::decline_reading_for(agent, screen.as_deref(), transcript.as_deref())
    }

    fn with_classifier_decline_observation(
        &self,
        term: TermId,
        worker_started_ms: i64,
        agent: &str,
        commit: &mut dyn FnMut(crate::quota_wall::DeclineReading, i64),
    ) {
        if !crate::quota_wall::witnesses_declines(agent) {
            return;
        }
        let transcript = self
            .provider_session(term)
            .and_then(|session| session.transcript_path)
            .map(std::path::PathBuf::from);
        let hook_outlived = Some(zerocode_core::orchestration::DECLINE_DIALOG_UNANSWERED_MS);
        self.with_quiet_screen(
            term,
            worker_started_ms,
            hook_outlived,
            &mut |screen, since_ms| {
                if let Some(reading) = crate::quota_wall::decline_reading_for(
                    agent,
                    Some(screen),
                    transcript.as_deref(),
                ) {
                    commit(reading, since_ms);
                }
            },
        );
    }

    fn focus(&self, term: TermId) -> bool {
        self.app.emit("term:focus-pane", term).is_ok()
    }

    /// The pane's process group and its leader's start identity, read while
    /// the leader still stands, so a later look at a group that outlived a
    /// close can tell it from a program that took its pid afterwards.
    fn exit_witness(&self, term: TermId) -> Option<agent_teams::ExitWitness> {
        let root = self
            .app
            .state::<AppState>()
            .terminals()
            .handle(term)
            .and_then(|held| lock_pty(&held).pid())?;
        Some(agent_teams::ExitWitness {
            group: root,
            started: crate::resource_usage::process_start_identity(root).ok(),
        })
    }

    /// The pane's program read before the close ([`Self::exit_witness`]) and
    /// watched after it, on the clock the hand-over already keeps for a
    /// pane's CLI leaving (`HAND_OVER_EXIT_WAIT`, polled every
    /// `HAND_OVER_EXIT_POLL`).
    fn close_gone(&self, term: TermId) -> agent_teams::PaneExit {
        let witness = self.exit_witness(term);
        self.close(term);
        match witness {
            Some(witness)
                if !crate::cmd::wait_process_group_gone(
                    witness.group,
                    crate::cmd::HAND_OVER_EXIT_WAIT,
                    crate::cmd::HAND_OVER_EXIT_POLL,
                ) =>
            {
                agent_teams::PaneExit::Lingering(witness)
            }
            _ => agent_teams::PaneExit::Gone,
        }
    }

    fn exit_seen(&self, witness: &agent_teams::ExitWitness) -> bool {
        crate::cmd::program_left(witness)
    }

    fn prepare_close(&self, term: TermId) -> bool {
        let state = self.app.state::<AppState>();
        let Some(held) = state.terminals().handle(term) else {
            return true;
        };
        match (
            orchestration::terminal_exit_journal(),
            orchestration::host_epoch(),
        ) {
            (Some(journal), Some(epoch)) => {
                match crate::durable_lifecycle::terminal::prepare(journal, epoch, term, &held) {
                    Ok(_) => true,
                    Err(why) => {
                        note_window_event(
                            state.local_data_root(),
                            &format!("term {term} exit intent: {why}"),
                        );
                        false
                    }
                }
            }
            _ => false,
        }
    }

    fn close_confirmed(&self, term: TermId) -> bool {
        let state = self.app.state::<AppState>();
        let already_absent = !state.terminals().contains_key(&term);
        // Through the same door the tab close uses, whole: the process is
        // stopped, every map that names the shell forgets it, and the window
        // is TOLD. This road used to name four maps by hand and so kept the
        // session, the last reported state, the lineage and the helpers of
        // every teammate a leader ever retired — and it never told
        // `agent_teams`, so the pane stayed in the team's own table and the
        // leader's `list-panes` went on naming a window that had been shut.
        //
        // The telling cannot be left to the pump. The pump announces a shell
        // that ended INSIDE the map — its `gone` is read off the entries it
        // walks — and this shell is taken out of the map by the retirement,
        // so it is never walked again. A close that only forgot left the
        // window holding a `worker-release`d worker's tab on its last frame
        // and its row in the sidebar, with no process behind either
        // (reported 2026-08-30: "이건 계속 멈춰있어"). Announced only when a
        // shell was actually here: a term the reaper already announced is not
        // told twice.
        //
        // And a shell the reaper took is GONE, not unconfirmed — whether it
        // was gone before this close began or went while this close waited
        // on it. The kill below is what ends it, and the pump reaps a shell
        // that ended inside the map on its own clock, so it routinely takes
        // the entry between the kill and the retirement's own removal; the
        // retirement then answers `Ok(false)` after it had watched the exit
        // itself. Presence read BEFORE the retirement called that
        // unconfirmed, and so refused every `respawn-pane` with its
        // replacement already running — Claude Code's teammates split `cat`
        // and respawn it, so not one of them could open (2026-11-09, terms
        // 15→16, 17→18 and 22→23: "판을 가르다 오류남"). Only the ANSWER moves:
        // a shell the pump took mid-close is forgotten and announced by the
        // pump's own round, with its last screen, so this door forgets only
        // what was gone before it began, as it always has. A refusal is still
        // a refusal: the handle stays and no exit is claimed.
        match retire_terminal(&state, term) {
            Ok(true) => {
                state.cadence().wake();
                announce_retired_terminal(&self.app, term);
                true
            }
            Ok(false) => {
                if already_absent {
                    forget_term_state(&state, term, TermLedgerSettlement::Recorded(None));
                }
                state.cadence().wake();
                true
            }
            Err(_) => false,
        }
    }

    fn close(&self, term: TermId) {
        self.close_confirmed(term);
    }
}

/// Give every standing order a beat, off the render path.
///
/// The pump owns the clock and nothing else here: a beat may cut a pane, which
/// forks and execs, and doing that on the thread that turns terminal frames
/// would stall every pane in the window to start one. So the pump only decides
/// WHEN, and the beat itself goes to a blocking thread — the same place a team
/// verb goes, because it IS a team verb.
///
/// The launch terms are read fresh at each beat for the reason `teams_loop`
/// reads them fresh at each verb: a permission answered a minute ago has to
/// reach the next worker summoned, and this one is summoned by a clock rather
/// than by somebody who could be asked to restart.
/// Who a pane is, for the purposes of a receipt.
///
/// A receipt has to survive a window restart — that is the case it exists for —
/// and the pane's own address does not: `open_team` mints a fresh random team
/// id on every launch, so a resumed coordinator used to arrive as a stranger to
/// its own receipts and re-run what it had already done.
///
/// The agent's own session is what survives. A conversation resumed reports the
/// same `(key, id)` (`resume_session` puts it back into `pane_sessions`), and a
/// respawn that starts a NEW conversation reports a different one — which is
/// right: a new conversation has not made those requests and must not inherit
/// their answers.
///
/// An agent with no resumable session falls back to the launch this window gave
/// it. That does not cross a restart, and nothing about such an agent does.
/// `None` means the agent has started but has not reported yet, and the ledger
/// road refuses mutations under it rather than filing them under "somebody".
///
/// The raw session id never leaves this function: only a digest reaches the
/// ledger.
pub(super) fn receipt_actor_of(state: &AppState, term: TermId) -> Option<String> {
    let agent = { state.agent_terms().get(&term).copied()? };
    let session = { state.pane_sessions().get(&term).cloned() };
    if let Some(session) = session {
        return Some(zerocode_core::orchestration::receipt_actor(
            agent,
            session.key,
            &session.id,
        ));
    }
    /* An agent that WILL report a session has no identity until it does.
     *
     * The fallback below is for everyone whose launch is all there is: the
     * five hook vendors that never put a resumable id in their events, and
     * every catalog vendor OUTSIDE the hook enum, from which no session is
     * ever coming at all. Giving a stand-in to a claude or codex that simply
     * has not reached its first `SessionStart` would be worse than giving it
     * nothing — the actor would change the moment the real session arrived,
     * and everything filed under the stand-in would be stranded. But asking
     * the enum and treating its ABSENCE as "wait" was the opposite mistake:
     * two dozen summonable vendors were seated, briefed, and then refused
     * the very `worker_done` their briefing told them to run — forever,
     * under a sentence that promised "yet". `session_will_come` draws the
     * line where the truth is.
     */
    if zerocode_core::session_will_come(agent) {
        return None;
    }
    let token = { state.launch_tokens().get(&term).cloned() };
    token.map(|token| zerocode_core::orchestration::incarnation_actor(agent, &token))
}

/// Queue the restart-restoration pass off the renderer and bridge paths.
/// Multiple triggers are harmless: the native pass serializes them and reads
/// Sleeping rows fresh before each walk.
pub(super) fn schedule_orchestration_restore(app: &AppHandle, leader: TermId) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let actor = receipt_actor_of(&state, leader);
        let overrides = stored_launch_overrides(state.settings())
            .unwrap_or_default()
            .into_iter()
            .collect();
        let window = TeamWindow { app: app.clone() };
        orchestration::reseat_sleeping(&window, overrides, leader, actor.as_deref());
    });
}

/// A restored coordinator tab has mounted. The renderer supplies only the
/// terminal it just opened; native state proves whether it is a current team
/// leader and which durable run its provider conversation is bound to.
#[tauri::command]
pub(super) fn restore_orchestration_workers(app: AppHandle, leader: TermId) -> bool {
    let _crumb = crate::crumbs::Command::enter("restore_orchestration_workers");
    schedule_orchestration_restore(&app, leader);
    true
}

/// One standing-order job may be queued or running. The permit is acquired
/// before submitting to the existing blocking lane, and released on unwind too.
pub(super) struct StandingBeat;
static STANDING_BEAT_BUSY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
impl StandingBeat {
    pub(super) fn enter() -> Option<Self> {
        STANDING_BEAT_BUSY
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .ok()
            .map(|_| Self)
    }
}
impl Drop for StandingBeat {
    fn drop(&mut self) {
        STANDING_BEAT_BUSY.store(false, std::sync::atomic::Ordering::Release);
    }
}

pub(super) fn beat_standing_orders(app: &AppHandle) {
    let Some(permit) = StandingBeat::enter() else {
        return;
    };
    let beating = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        let overrides: Vec<_> = {
            let state = beating.state::<AppState>();
            stored_launch_overrides(state.settings())
                .unwrap_or_default()
                .into_iter()
                .collect()
        };
        let window = TeamWindow {
            app: beating.clone(),
        };
        // The beat goes down the same road a typed verb does, and that road
        // asks this window who is in the seat — under its own guard, where the
        // answer cannot go stale between the asking and the acting.
        let now_ms = now_epoch_ms();
        if let Some(journal) = orchestration::terminal_exit_journal()
            && let Err(why) = crate::durable_lifecycle::terminal::recheck(journal, now_ms)
        {
            note_window_event(
                beating.state::<AppState>().local_data_root(),
                &format!("terminal exit recheck: {why}"),
            );
        }
        orchestration::tick(&window, &overrides, now_ms);
        // A worker's question its coordinator holds: filed, answered into
        // the pane, refused as passed, or given to the person (t-82296).
        crate::worker_question::sweep(&beating, &window, now_ms);
        // The way out, on the same beat (t-6428): a 「끝나면」 armed goes at
        // the first gap the census finds, and a question nobody answers
        // goes when its time is up.
        crate::cmd::appearance::beat_leaving(&beating);
        // The crash that becomes a task (t-3014 §2.4), on this same beat and
        // through the same road: it presents a seated leader's capability
        // the way the beat above presents one for `worker-start`.
        crash_triage::sweep(&beating, &window, &overrides, now_ms);
        // A QA scenario's failing verdict becomes a task the same way (§4).
        crate::qa_triage::sweep(&beating, &window, &overrides, now_ms);
        // The scoreboard beat's deferred findings become tasks the same way
        // (docs/design/scoreboard-beat-20260911.md): the launchd clock has no
        // pane identity, so the window files what it left.
        crate::scoreboard_inbox::sweep(&beating, &window, &overrides, now_ms);
        crate::scm_observer::sweep(&beating, now_ms);
        // Publish both board readings before emitting the change. This lane
        // owns authority waits; the main thread only clones the completed view.
        orchestration::refresh_board_ledger();
        // The ledger moved since the last beat: tell the window ONCE, so the
        // surfaces that read ledger facts — the navigator's task titles and
        // its verified/merged words — follow the ledger instead of a snapshot
        // taken at boot. The webview coalesces the repaint; this beat only
        // says that there is something to read, never what.
        if let Some(revision) = orchestration::ledger_revision() {
            static LAST_TOLD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            if LAST_TOLD.swap(revision, std::sync::atomic::Ordering::SeqCst) != revision {
                let _ = beating.emit("ledger:changed", revision);
            }
        }
        // And the checkouts finished workers left behind, on the same beat and
        // AFTER it: `tick` is what settles a seat whose terminal has just
        // gone, so a sweep placed ahead of it would judge the world one
        // second stale for no reason. Here rather than inside `tick` because
        // the questions it asks are the window's — where the file surfaces
        // are standing, which repository owns a path, what git says about a
        // directory — and `tick` is handed a `Host`, not this window's state.
        // See [`worktree_reclaim`] for what the pass costs when it finds
        // nothing, which is the reason it can ride a one-second beat at all.
        worktree_reclaim::sweep(&beating, now_ms);
        // And the checkouts a worker cut beside its own for a task it has handed
        // in (t-45336) — a red, a verify, an evidence checkout the ledger never
        // named — judged against the head it handed in. Its own pace: one hand-in
        // a pass, each looked at once until something it kept is due again.
        worktree_reclaim::sweep_handed_in(&beating, now_ms);
        // And the ledger's record held against git's, once a minute, from the landing cache the
        // sidebar already keeps (t-34501): what is late is told, nothing is merged or deleted.
        crate::landing_watch_sweep::sweep(&beating, now_ms);
        // And whether each landed task's commit is on the remote (t-73910 W4-2),
        // once a minute: the reclaimer's git question, put to the remote's
        // default branch; the desk is dressed from the answers on the next beat.
        crate::remote_landing::sweep(&beating, now_ms);
    });
}

/// Fixed credits for the bridge's blocking team work.
///
/// The total bounds process-spawning/fsync work submitted to Tokio's blocking
/// pool. Long-poll checks take a second credit as well, so they can occupy at
/// most half the total and the `send` or control request that wakes them keeps
/// a reserved road forward.
#[derive(Clone)]
pub(super) struct TeamWorkBudget {
    pub(super) active: zerocode_hookd::busy::Seats,
    pub(super) waiting: zerocode_hookd::busy::Seats,
}

impl TeamWorkBudget {
    pub(super) fn new() -> Self {
        Self {
            active: zerocode_hookd::busy::Seats::new(
                zerocode_hookd::busy::BusyEntry::WindowCredit,
                zerocode_hookd::TEAM_ACTIVE_LIMIT,
            ),
            waiting: zerocode_hookd::busy::Seats::new(
                zerocode_hookd::busy::BusyEntry::WindowWaitCredit,
                zerocode_hookd::TEAM_WAIT_LIMIT,
            ),
        }
    }

    pub(super) fn try_admit(
        &self,
        request: &zerocode_hookd::TeamRequest,
    ) -> Result<TeamWorkPermit, zerocode_hookd::busy::Busy> {
        // The narrower credit first. If the total is then full, returning drops
        // this one immediately; a rejected wait never withholds a future wait
        // seat while occupying no active seat. The refusal names the credit
        // that was full, so a "busy" that stands for hours says which one
        // (t-47458).
        let waiting = if request.reserves_wait_slot() {
            Some(self.waiting.try_acquire()?)
        } else {
            None
        };
        let active = self.active.try_acquire()?;
        Ok(TeamWorkPermit {
            _active: active,
            _waiting: waiting,
        })
    }
}

/// Credits travel into the blocking closure and are returned by `Drop`,
/// including unwinding and every early-return/refusal path.
pub(super) struct TeamWorkPermit {
    pub(super) _active: zerocode_hookd::busy::Seat,
    pub(super) _waiting: Option<zerocode_hookd::busy::Seat>,
}

/// Admit or refuse one dequeued request without parking another task behind a
/// semaphore. A refused request is never handed to `spawn`, which is the
/// structural guarantee that it cannot run late as a surprise effect.
pub(super) fn schedule_team_request(
    budget: &TeamWorkBudget,
    request: zerocode_hookd::TeamRequest,
    spawn: impl FnOnce(TeamWorkPermit, zerocode_hookd::TeamRequest),
) {
    if request.answer.is_closed() {
        return;
    }
    match budget.try_admit(&request) {
        Ok(permit) => spawn(permit, request),
        Err(busy) => {
            let _ = request.answer.send(zerocode_hookd::TeamAnswer::busy(&busy));
        }
    }
}

/// Answer a team's requests, forever — in either of the two dialects that reach
/// the same panes.
///
/// One road, because both are the same animal: a blocked CLI waiting on the
/// window, an argv in, a stdout/stderr/exit out. Which dialect owns a verb is
/// settled against the table `help` prints, so a verb cannot be advertised by
/// one and refused by the other.
///
/// Each admitted verb is its own blocking task, but admission is fixed: at most
/// [`zerocode_hookd::TEAM_ACTIVE_LIMIT`] effects exist, and at most
/// [`zerocode_hookd::TEAM_WAIT_LIMIT`] of them are `check --wait`. A wait held
/// inline would still put the `send` that ends it behind itself; an unbounded
/// task per request put the whole Tokio blocking pool behind it instead.
///
/// A caller that hung up before execution is not carried out. Once an effect
/// has begun, that claim stops: the bridge timeout does not cancel blocking
/// work, and this layer reports no terminal outcome for it.
///
/// Ordering is not lost by this. A shim blocks its own shell until the answer
/// comes back, so a single pane never has two verbs in flight; between panes
/// there was never an order to keep, and the tables both dialects write are
/// behind their own locks either way.
/// The federation road's pump: one call at a time, each on the blocking
/// pool — an attach cuts a pane and may wait a minute on readiness, and the
/// wire's caller is already holding its own deadline.
pub(super) async fn federation_loop(
    app: AppHandle,
    mut calls: tokio::sync::mpsc::UnboundedReceiver<zerocode_hookd::FederationRequest>,
) {
    orchestration::ledger_opens().await;
    while let Some(call) = calls.recv().await {
        let window = TeamWindow { app: app.clone() };
        let answered = tauri::async_runtime::spawn_blocking(move || {
            orchestration::federation_serve(&window, &call.home, &call.body)
        })
        .await
        .unwrap_or_else(|_| {
            serde_json::json!({ "refused": "the window's blocking half died" }).to_string()
        });
        let _ = call.answer.send(answered);
    }
}

pub(super) async fn teams_loop(
    app: AppHandle,
    mut requests: tokio::sync::mpsc::Receiver<zerocode_hookd::TeamRequest>,
) {
    // A verb takes the team table before it asks the ledger, so it is not
    // taken up until the ledger can answer.
    orchestration::ledger_opens().await;
    let budget = TeamWorkBudget::new();
    while let Some(request) = requests.recv().await {
        let app = app.clone();
        schedule_team_request(&budget, request, move |permit, request| {
            tauri::async_runtime::spawn_blocking(move || {
                let _permit = permit;
                if request.answer.is_closed() {
                    return;
                }
                let answered = answer_team_command(&app, &request);
                // A leader that stopped waiting is not an error. This send may
                // fail after an admitted effect completed; the dropped receiver
                // is not evidence that the effect failed.
                let _ = request.answer.send(answered.answer);
                // Only after the answer has left this blocking road. The
                // worker's final Done hook is the later acknowledgement that
                // the reporting command actually returned to its TUI.
                if let Some((term, cleanup)) = answered.cleanup {
                    app.state::<AppState>()
                        .completed_worker_cleanups()
                        .insert(term, cleanup);
                }
            });
        });
    }
}

pub(super) struct TeamCommandResult {
    pub(super) answer: zerocode_hookd::TeamAnswer,
    pub(super) cleanup: Option<(TermId, CompletedWorkerCleanup)>,
}

/// Carry out one team verb in whichever dialect owns it.
///
/// Split out of [`teams_loop`] so the answering is one thing and the deciding
/// where to answer it is another — and so the blocking task that carries it
/// has a name to appear under.
pub(super) fn answer_team_command(
    app: &AppHandle,
    request: &zerocode_hookd::TeamRequest,
) -> TeamCommandResult {
    if let Some(body) = request.gate_open() {
        let window = TeamWindow { app: app.clone() };
        return TeamCommandResult {
            answer: orchestration::open_gate_session(
                &window,
                &request.team_id,
                &request.pane,
                &request.pane_token,
                body,
            ),
            cleanup: None,
        };
    }
    let speaks_orchestration = orchestration::speaks_here(&request.argv);
    // Neither runner is authorized HERE any more. Both take the capability the
    // request presented and prove it under the same team-table guard that
    // plans and carries out the effect — a check here would let go of that
    // table before either of them takes it, and a pane respawned in that gap
    // would receive an effect authorized against the incarnation it replaced.
    let window = TeamWindow { app: app.clone() };
    if speaks_orchestration {
        // A text that came as a file is read once, here, so the readers below that look at the
        // verb's own words (a worker's `--body` verdict) read what the verb read (t-80615).
        let argv = match orchestration::with_text_files(&request.argv) {
            Ok(expanded) => expanded,
            Err(answer) => {
                return TeamCommandResult {
                    answer,
                    cleanup: None,
                };
            }
        };
        let argv: &[String] = &argv;
        let verb = argv.first().map(String::as_str);
        let term = {
            let teams = agent_teams::teams();
            teams
                .get(&request.team_id)
                .and_then(|team| team.term_of(&request.pane))
        };
        let state = app.state::<AppState>();
        let actor = term.and_then(|term| receipt_actor_of(&state, term));
        let caller_worktree = term.and_then(|term| pane_checkout(&state, term));
        let caller_identity = caller_worktree
            .as_deref()
            .and_then(zerocode_core::git_dir::identity);
        let bound_run = matches!(verb, Some("worker-start" | "delegate" | "dispatch"))
            .then(|| orchestration::bound_run(&request.team_id, &request.pane, actor.as_deref()))
            .flatten();
        let completed = is_worker_done(argv)
            .then(|| orchestration::seat_assignment(&request.team_id, &request.pane))
            .flatten();
        let isolated = term.and_then(|term| state.isolated_worker_terms().get(&term).cloned());
        // The person's own launch terms, read fresh at each verb rather
        // than held from boot: a permission answer changed a minute ago has
        // to reach the next worker summoned, and a worker is summoned by a
        // process, not by somebody who could be asked to restart.
        let overrides = {
            let state = app.state::<AppState>();
            stored_launch_overrides(state.settings())
                .unwrap_or_default()
                .into_iter()
                .collect()
        };
        let answer = orchestration::run(
            &window,
            overrides,
            &request.team_id,
            &request.pane,
            &request.pane_token,
            argv,
            now_epoch_ms(),
        );
        // A worker that reported done has no more use for what it borrowed
        // (t-6336): the devices the emulator door booted for its pane go
        // down now, not when somebody notices the memory they hold.
        if answer.exit_code == 0
            && is_worker_done(argv)
            && let Some(term) = term
        {
            crate::emulator::borrower_gone(term, crate::emulator::LoanEnd::WorkerDone);
        }
        if answer.exit_code == 0
            && verb == Some("run-use")
            && let Some(term) = term
        {
            // A coordinator whose provider conversation could not be resumed
            // has no durable actor binding until it explicitly chooses the run.
            // That successful choice is the same native restoration trigger as
            // a mounted resumed tab.
            schedule_orchestration_restore(app, term);
        }
        if answer.exit_code == 0 {
            observe_linked_orchestration(
                app,
                verb,
                argv,
                &answer,
                caller_identity.as_ref(),
                bound_run.as_deref(),
                completed.as_ref(),
            );
        }
        let cleanup = if answer.exit_code == 0
            && completed.as_ref().is_some_and(|seat| seat.auto_release)
            && orchestration_arg(argv, "--body")
                .and_then(|body| zerocode_core::orchestration::worker_done_succeeded(body).ok())
                == Some(true)
        {
            term.zip(completed.as_ref()).map(|(term, seat)| {
                (
                    term,
                    CompletedWorkerCleanup {
                        worker: seat.worker_id.clone(),
                        checkout: seat.checkout.as_deref().map(PathBuf::from),
                        isolated,
                    },
                )
            })
        } else {
            None
        };
        TeamCommandResult { answer, cleanup }
    } else {
        TeamCommandResult {
            answer: agent_teams::run(
                &window,
                &request.team_id,
                &request.pane,
                &request.pane_token,
                &request.argv,
            ),
            cleanup: None,
        }
    }
}

pub(super) fn orchestration_arg<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    argv.windows(2)
        .rev()
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

pub(super) fn is_worker_done(argv: &[String]) -> bool {
    argv.first().is_some_and(|verb| verb == "send")
        && orchestration_arg(argv, "--type") == Some("worker_done")
}

pub(super) fn observe_linked_orchestration(
    app: &AppHandle,
    verb: Option<&str>,
    argv: &[String],
    answer: &zerocode_hookd::TeamAnswer,
    caller_identity: Option<&zerocode_core::git_dir::Identity>,
    bound_run: Option<&str>,
    completed: Option<&orchestration::SeatAssignment>,
) {
    let state = app.state::<AppState>();
    let now = now_epoch_ms();
    let parsed: serde_json::Value = serde_json::from_str(answer.stdout.trim()).unwrap_or_default();

    if matches!(verb, Some("worker-start" | "delegate" | "dispatch"))
        && let (Some(identity), Some(run)) = (caller_identity, bound_run)
    {
        let task = parsed.get("taskId").and_then(serde_json::Value::as_str);
        let dispatch = parsed.get("dispatchId").and_then(serde_json::Value::as_str);
        if task.is_some() || dispatch.is_some() {
            match work_item_store::observe_orchestration(
                state.settings(),
                &identity.worktree_id,
                run,
                task,
                dispatch,
                now,
            ) {
                Ok(_) => {}
                Err(error) => note_window_event(
                    state.local_data_root(),
                    &format!("linked orchestration observation was not saved: {error}"),
                ),
            }
        }
    }

    let Some(completed) = completed else { return };
    // A completion must carry a message id, but the Jira issue owns one
    // lifecycle: the outbox keys the event on the run, not the message, so a
    // run's many workers settle the issue once (see `enqueue_worker_done`).
    if parsed
        .get("messageId")
        .and_then(serde_json::Value::as_str)
        .is_none()
    {
        return;
    }
    let verdict: serde_json::Value = orchestration_arg(argv, "--body")
        .and_then(|body| serde_json::from_str(body).ok())
        .unwrap_or_default();
    let Some(succeeded) = verdict.get("ok").and_then(serde_json::Value::as_bool) else {
        return;
    };
    let summary = verdict
        .get("summary")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let direct_identity = completed
        .checkout
        .as_deref()
        .and_then(|path| zerocode_core::git_dir::identity(Path::new(path)));
    if let Some(identity) = direct_identity.as_ref() {
        let _ = work_item_store::observe_orchestration(
            state.settings(),
            &identity.worktree_id,
            &completed.run_id,
            Some(&completed.task_id),
            Some(&completed.dispatch_id),
            now,
        );
    }
    let worktree_id = direct_identity
        .as_ref()
        .map(|identity| identity.worktree_id.as_str())
        .or_else(|| caller_identity.map(|identity| identity.worktree_id.as_str()));
    match work_item_store::enqueue_worker_done(
        state.settings(),
        worktree_id,
        Some(&completed.dispatch_id),
        &completed.run_id,
        succeeded,
        summary,
        now,
    ) {
        Ok(Some(event_id)) => schedule_jira_sync(app, event_id),
        Ok(None) => {}
        Err(error) => note_window_event(
            state.local_data_root(),
            &format!("Jira worker completion sync was not queued: {error}"),
        ),
    }
}

/// Answer an agent's `zerocode-browser …`, forever (1-g4).
///
/// The agents' half of the browser feature: Orca's CLI drives its embedded
/// browser over a local RPC (`BROWSER_CORE_METHODS`), and this loop is that
/// dispatcher on our chassis — same loopback bridge as the hooks and teams,
/// same token, and the same server-side distrust as the window's own IPC:
/// the verbs walk the SAME `browsable`/`browser_pane_of` guards, because a
/// shim on loopback is exactly as unvouched-for as a webview.
pub(super) async fn browser_loop(
    app: AppHandle,
    mut requests: tokio::sync::mpsc::UnboundedReceiver<zerocode_hookd::BrowserRequest>,
) {
    while let Some(request) = requests.recv().await {
        // Each request is its own task: a `read` waiting five seconds on a
        // slow page must not queue every `goto` behind it, and a caller
        // whose bridge deadline already passed must not have its command
        // run late as a surprise side effect — `is_closed` is that caller
        // hanging up (1-g4 리뷰 발견 3).
        let steering = app.clone();
        tauri::async_runtime::spawn(async move {
            if request.answer.is_closed() {
                return;
            }
            // A pane with no fenced run leaves its browser steps where its
            // computer steps already go — the window's session folder — so
            // `recipe-save` keeps them and `evidence` shows the
            // `--value-stdin` line without its value (t-4228).
            let evidence = run_evidence::fenced_dir(
                steering.state::<AppState>().local_data_root(),
                request.evidence.as_deref(),
            )
            .or_else(|| computer_use::evidence::session_dir(now_epoch_ms()));
            let mut reply = request.answer;
            let asked = reply.person_asked();
            tokio::select! {
                (answer, surface) = browser_step_at(&steering, request.pane.as_deref(), evidence.as_deref(), &request.argv, &request.argv, request.workspace_revision, Some(&asked)) => { let _ = reply.send_with_surface(answer, surface); }
                _ = reply.closed() => {}
            }
        });
    }
}

/// Milliseconds left on `deadline_ms` since the request arrived at `received_at`,
/// or the full `deadline_ms` when the caller has no bridge arrival clock.
fn remaining_deadline_ms(deadline_ms: u64, received_at: Option<std::time::Instant>) -> u64 {
    let Some(at) = received_at else {
        return deadline_ms;
    };
    let elapsed_ms = u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX);
    deadline_ms.saturating_sub(elapsed_ms)
}

/// Whether a bridge arrival deadline has already elapsed. Local callers with
/// `received_at == None` start their verb budget when execution begins.
fn computer_request_expired(deadline_ms: u64, received_at: Option<std::time::Instant>) -> bool {
    received_at.is_some_and(|at| at.elapsed() >= std::time::Duration::from_millis(deadline_ms))
}

/// Structured timeout refusal emitted when a request's arrival deadline elapsed
/// before execution began while its caller is still waiting for a reply.
fn expired_computer_answer(json: bool, deadline_ms: u64) -> zerocode_hookd::TeamAnswer {
    use zerocode_core::computer_use::refusal_next;
    use zerocode_core::computer_use_protocol::{NOT_DELIVERED, error_code::ACTION_TIMEOUT};

    let message = format!(
        "request deadline ({deadline_ms} ms) elapsed before execution began; nothing was sent"
    );
    if json {
        let answer = serde_json::json!({
            "ok": false,
            "error": {
                "code": ACTION_TIMEOUT,
                "message": message,
                "delivery": NOT_DELIVERED,
                "retry": "safe",
                "next": refusal_next(NOT_DELIVERED).0,
            }
        });
        computer_refused(answer.to_string())
    } else {
        computer_refused(format!(
            "{}: {message}",
            zerocode_core::computer_use::COMPUTER_CLI
        ))
    }
}

/// Run one single-command step on the blocking pool once its turn arrives:
/// silently abort if the caller closed `reply`, send a structured timeout
/// refusal (and record evidence via `on_expired`) if the arrival deadline
/// elapsed while the caller is still waiting, and answer with `computer_refused`
/// if the blocking task fails to join.
#[allow(clippy::too_many_arguments)]
async fn run_guarded_single_step(
    sequence: Option<computer_use::sequence::SequenceLease>,
    reply: tokio::sync::oneshot::Sender<zerocode_hookd::TeamAnswer>,
    json: bool,
    deadline_ms: u64,
    received_at: Option<std::time::Instant>,
    delay: computer_use::sequence::Delay,
    on_expired: impl FnOnce(&zerocode_hookd::TeamAnswer) + Send + 'static,
    step: impl FnOnce() -> zerocode_hookd::TeamAnswer + Send + 'static,
) {
    if reply.is_closed() {
        return;
    }
    if computer_request_expired(deadline_ms, received_at) {
        let answer = expired_computer_answer(json, deadline_ms);
        on_expired(&answer);
        let _ = reply.send(answer);
        return;
    }
    let reply_slot = std::sync::Arc::new(std::sync::Mutex::new(Some(reply)));
    let worker_reply = std::sync::Arc::clone(&reply_slot);
    let joined = tauri::async_runtime::spawn_blocking(move || {
        let _sequence = sequence;
        let is_closed = |slot: &std::sync::Mutex<
            Option<tokio::sync::oneshot::Sender<zerocode_hookd::TeamAnswer>>,
        >| {
            slot.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .is_none_or(tokio::sync::oneshot::Sender::is_closed)
        };
        if is_closed(&worker_reply) {
            return;
        }
        if computer_request_expired(deadline_ms, received_at) {
            let answer = expired_computer_answer(json, deadline_ms);
            on_expired(&answer);
            if let Some(tx) = worker_reply
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                let _ = tx.send(answer);
            }
            return;
        }
        let started_at = received_at.unwrap_or_else(std::time::Instant::now);
        let scope_reply = std::sync::Arc::clone(&worker_reply);
        let _scope = computer_use::enter_request_scope(started_at, deadline_ms, move || {
            scope_reply
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .is_some_and(|tx| !tx.is_closed())
        });
        let answer = step();
        let answer = delay.note(answer);
        if let Some(tx) = worker_reply
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = tx.send(answer);
        }
    })
    .await;
    if let Err(join) = joined
        && let Some(tx) = reply_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        && !tx.is_closed()
    {
        let _ = tx.send(computer_refused(format!("computer task failed: {join}")));
    }
}

/// Dispatch launched-agent Computer Use requests while keeping the native
/// provider and its element-index cache in this window process.
pub(super) async fn computer_loop(
    app: AppHandle,
    mut requests: tokio::sync::mpsc::UnboundedReceiver<zerocode_hookd::ComputerRequest>,
) {
    install_confirm_asker(app.clone());
    install_self_surface(app.clone());
    install_share(app.clone());
    install_frame_notice(app.clone());
    install_band_notice(app.clone());
    install_watch_notice(app.clone());
    let sequences = computer_use::sequence::SequenceGate::default();
    while let Some(request) = requests.recv().await {
        let (generation, stopped_on_arrival) = computer_use::guard::arrival();
        let steering = app.clone();
        let sequences = sequences.clone();
        tauri::async_runtime::spawn(async move {
            let received_at = request.received_at;
            if request.answer.is_closed() {
                return;
            }
            // `<verb> --help` is answered here, before any parse: the verb's
            // own lines of the manual. It reads nothing, acts on nothing and
            // waits for nobody's turn, so it is no step and leaves no line.
            if let Some(help) = zerocode_core::computer_use::help_asked(&request.argv) {
                let _ = request.answer.send(computer_said(help));
                return;
            }
            // One spelling of the agent's words from here on (t-66753 C2):
            // every check, log and saved step below reads `--name value`,
            // whichever the agent wrote; words that cannot be read so are
            // left for the parse to refuse.
            let argv =
                zerocode_core::computer_use::flags_apart(&request.argv).unwrap_or(request.argv);
            let parsed = zerocode_core::computer_use::parse_command(&argv).ok();
            let deadline_ms = zerocode_core::computer_use::parsed_deadline_ms(parsed.as_ref());
            let local_data_root = steering.state::<AppState>().local_data_root().to_path_buf();
            computer_use::evidence::set_root(&local_data_root);
            // A verb that reads or writes the step log waits for the steps
            // already answered to be written: the writer is behind the
            // answers by a settle and a frame.
            let json = parsed.as_ref().map_or_else(
                || argv.iter().any(|arg| arg == "--json"),
                |command| command.json,
            );
            let mut reply = request.answer;
            let evidence = request.evidence;
            // This guard outlives spawn_blocking and every walked step. The
            // provider mutex alone covered only one step of a batch.
            // A batch's apps are let go one by one as it is done with each (B4):
            // the step after which it never acts in them again, asked with the names.
            let mut last_steps = std::collections::HashMap::new();
            let mut groups = Vec::new();
            let mut owners = computer_use::sequence::Owners::default();
            let mut delay = computer_use::sequence::Delay::default();
            let policy = parsed
                .as_ref()
                .filter(|command| computer_use::sequence::can_change(command))
                .map(|_| {
                    computer_use::input_policy::RequestPolicy::action(
                        crate::settings_runtime::computer_input_policy(
                            steering.state::<AppState>().settings(),
                        ),
                        generation,
                    )
                });
            let _sequence = if let Some(command) = parsed.as_ref() {
                if reply.is_closed() {
                    return;
                }
                if let Some(policy) = policy
                    && (stopped_on_arrival.is_some() || policy.revoked())
                {
                    let error = stopped_on_arrival.as_deref().map_or_else(
                        computer_use::input_policy::revoked,
                        computer_use::guard::refusal,
                    );
                    let answer = computer_cli_error(json, &error.code, &error.message);
                    leave_step(
                        &steering,
                        &local_data_root,
                        evidence.as_deref(),
                        &argv,
                        &argv,
                        &answer,
                        None,
                    );
                    let _ = reply.send(answer);
                    return;
                }
                if computer_request_expired(deadline_ms, received_at) {
                    let answer = refused_at_the_door(command)
                        .unwrap_or_else(|| expired_computer_answer(json, deadline_ms));
                    leave_step(
                        &steering,
                        &local_data_root,
                        evidence.as_deref(),
                        &argv,
                        &argv,
                        &answer,
                        None,
                    );
                    let _ = reply.send(answer);
                    return;
                }
                let names = if computer_use::sequence::takes_a_turn(command) {
                    let resolving = std::time::Instant::now();
                    let (asked, root) = (command.clone(), local_data_root.clone());
                    let places_budget = std::time::Duration::from_millis(remaining_deadline_ms(
                        deadline_ms,
                        received_at,
                    ));
                    let places = tokio::select! {
                        biased;
                        () = reply.closed() => return,
                        () = computer_use::guard::stopped_after(generation), if policy.is_some() => None,
                        resolved = tauri::async_runtime::spawn_blocking(move || {
                            let _policy = policy.map(computer_use::input_policy::enter_captured);
                            computer_use::sequence::places_of(&asked, &root)
                        }) => resolved.ok().flatten(),
                        () = tokio::time::sleep(places_budget), if received_at.is_some() => None,
                    };
                    delay.resolving = resolving.elapsed();
                    let Some(places) = places else {
                        let answer = refused_at_the_door(command).unwrap_or_else(|| {
                            if policy.is_some_and(computer_use::input_policy::RequestPolicy::revoked) {
                                let error = computer_use::input_policy::revoked();
                                computer_cli_error(json, &error.code, &error.message)
                            } else if computer_request_expired(deadline_ms, received_at) {
                                expired_computer_answer(json, deadline_ms)
                            } else {
                                computer_cli_error(
                                    json, zerocode_core::computer_use_protocol::error_code::APP_NOT_FOUND,
                                    "could not verify the app or window owner. Look again before acting. Nothing was sent",
                                )
                            }
                        });
                        let answer = delay.note(answer);
                        leave_step(
                            &steering,
                            &local_data_root,
                            evidence.as_deref(),
                            &argv,
                            &argv,
                            &answer,
                            None,
                        );
                        let _ = reply.send(answer);
                        return;
                    };
                    last_steps = places.last_steps;
                    groups = places.groups;
                    owners = places.owners;
                    places.names
                } else {
                    std::collections::BTreeSet::new()
                };
                if reply.is_closed() {
                    return;
                }
                if computer_request_expired(deadline_ms, received_at) {
                    let answer = refused_at_the_door(command)
                        .unwrap_or_else(|| expired_computer_answer(json, deadline_ms));
                    leave_step(
                        &steering,
                        &local_data_root,
                        evidence.as_deref(),
                        &argv,
                        &argv,
                        &answer,
                        None,
                    );
                    let _ = reply.send(answer);
                    return;
                }
                let wait_budget = received_at.map_or(computer_use::sequence::TURN_WAIT, |at| {
                    std::time::Duration::from_millis(remaining_deadline_ms(deadline_ms, Some(at)))
                        .min(computer_use::sequence::TURN_WAIT)
                });
                let waiting = std::time::Instant::now();
                let entered = tokio::select! {
                    biased;
                    () = reply.closed() => return,
                    res = sequences.enter_request(command, &names, wait_budget, policy.map(|_| generation)) => res,
                };
                match entered {
                    Ok(owner) => {
                        if let Some(lease) = &owner {
                            delay.waited = lease.waited;
                            delay.behind.clone_from(&lease.waited_for);
                        }
                        owner
                    }
                    Err(error) => {
                        // Preserve a person's stop/confirmation over contention,
                        // and preserve the same evidence road as other refusals.
                        let answer = refused_at_the_door(command).unwrap_or_else(|| {
                            if computer_request_expired(deadline_ms, received_at) {
                                expired_computer_answer(command.json, deadline_ms)
                            } else {
                                computer_cli_error(command.json, &error.code, &error.message)
                            }
                        });
                        delay.waited = waiting.elapsed();
                        let answer = delay.note(answer);
                        leave_step(
                            &steering,
                            &local_data_root,
                            evidence.as_deref(),
                            &argv,
                            &argv,
                            &answer,
                            None,
                        );
                        let _ = reply.send(answer);
                        return;
                    }
                }
            } else {
                None
            };
            if reply.is_closed() {
                return;
            }
            if computer_request_expired(deadline_ms, received_at) {
                let answer = expired_computer_answer(json, deadline_ms);
                leave_step(
                    &steering,
                    &local_data_root,
                    evidence.as_deref(),
                    &argv,
                    &argv,
                    &answer,
                    None,
                );
                let _ = reply.send(answer);
                return;
            }
            if parsed
                .as_ref()
                .is_some_and(|command| evidence_runtime::reads_the_log(command.method))
            {
                let log_ready = if received_at.is_some() {
                    let wait_left = std::time::Duration::from_millis(remaining_deadline_ms(
                        deadline_ms,
                        received_at,
                    ));
                    tokio::select! {
                        biased;
                        () = reply.closed() => return,
                        () = evidence_runtime::written() => true,
                        () = tokio::time::sleep(wait_left) => false,
                    }
                } else {
                    tokio::select! {
                        biased;
                        () = reply.closed() => return,
                        () = evidence_runtime::written() => true,
                    }
                };
                if reply.is_closed() {
                    return;
                }
                if !log_ready || computer_request_expired(deadline_ms, received_at) {
                    let answer = expired_computer_answer(json, deadline_ms);
                    leave_step(
                        &steering,
                        &local_data_root,
                        evidence.as_deref(),
                        &argv,
                        &argv,
                        &answer,
                        None,
                    );
                    let _ = reply.send(answer);
                    return;
                }
            }
            let cwd = request.cwd;
            let pane = request.pane;
            // Who this request's steps are taken for (t-36910): asked once,
            // here, where the pane is known; every step the request walks —
            // down whichever road — is recorded under it.
            let actor = step_actor(&steering, pane.as_deref());
            // A walk — a batch, a recipe — is the loop's to run: each step
            // goes down the lone command's road, and the loop knows when its
            // caller has gone.
            if let Some(mut command) = parsed
                .as_ref()
                .filter(|command| {
                    use zerocode_core::computer_use::ComputerMethod;
                    matches!(
                        command.method,
                        ComputerMethod::Batch
                            | ComputerMethod::Parallel
                            | ComputerMethod::RecipeRun
                            | ComputerMethod::Walk
                    )
                })
                .cloned()
            {
                use computer_use::confirm::Asking;
                let (app, root) = (steering.clone(), local_data_root.clone());
                let reply_slot = std::sync::Arc::new(std::sync::Mutex::new(Some(reply)));
                let worker_reply = std::sync::Arc::clone(&reply_slot);
                let joined = tauri::async_runtime::spawn_blocking(move || {
                    let mut sequence = _sequence;
                    let _queued = policy.map(computer_use::input_policy::enter_captured);
                    let reply_closed = || {
                        worker_reply
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .as_ref()
                            .is_none_or(tokio::sync::oneshot::Sender::is_closed)
                    };
                    let send_reply = |answer: zerocode_hookd::TeamAnswer| {
                        if let Some(tx) = worker_reply
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .take()
                        {
                            let _ = tx.send(delay.note(answer));
                        }
                    };
                    if reply_closed() {
                        return;
                    }
                    if computer_request_expired(deadline_ms, received_at) {
                        let answer = expired_computer_answer(command.json, deadline_ms);
                        leave_step(
                            &app,
                            &root,
                            evidence.as_deref(),
                            &argv,
                            &argv,
                            &answer,
                            None,
                        );
                        send_reply(answer);
                        return;
                    }
                    let full_deadline_ms = deadline_ms;
                    let deadline_ms = remaining_deadline_ms(full_deadline_ms, received_at);
                    let started_at = received_at.unwrap_or_else(std::time::Instant::now);
                    let scope_reply = std::sync::Arc::clone(&worker_reply);
                    let _scope = computer_use::enter_request_scope(
                        started_at,
                        full_deadline_ms,
                        move || {
                            scope_reply
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .as_ref()
                                .is_some_and(|tx| !tx.is_closed())
                        },
                    );
                    let _acting = run_evidence::acting_for(actor);
                    computer_use::bind_request_owners(owners);
                    let _input_policy = computer_use::input_policy::enter_with(|| {
                        crate::settings_runtime::computer_input_policy(
                            app.state::<AppState>().settings(),
                        )
                    });
                    // An explicit scope only narrows the captured permission. Its
                    // generation still travels to every worker for revocation.
                    let _background = (command.params["background"] == true).then(|| {
                        computer_use::input_policy::enter_with(|| {
                            computer_use::input_policy::InputPolicy::Background
                        })
                    });
                    if let Err(error) = computer_use::browser_route::command(&command) {
                        let answer = computer_cli_error(command.json, &error.code, &error.message);
                        leave_step(
                            &app,
                            &root,
                            evidence.as_deref(),
                            &argv,
                            &argv,
                            &answer,
                            None,
                        );
                        send_reply(answer);
                        return;
                    }
                    if let Err(error) = computer_use::input_policy::ensure_current()
                        .and_then(|()| computer_use::input_policy::current().prepare(&mut command))
                    {
                        let answer = computer_cli_error(command.json, &error.code, &error.message);
                        leave_step(
                            &app,
                            &root,
                            evidence.as_deref(),
                            &argv,
                            &argv,
                            &answer,
                            None,
                        );
                        send_reply(answer);
                        return;
                    }
                    let answer = if command.method
                        == zerocode_core::computer_use::ComputerMethod::Parallel
                    {
                        run_parallel(
                            &app,
                            &root,
                            evidence.as_deref(),
                            cwd.as_deref(),
                            computer_use::sequence::Parallel {
                                groups,
                                lease: std::sync::Mutex::new(sequence.take()),
                            },
                            deadline_ms,
                            &|| !reply_closed(),
                        )
                    } else if command.method == zerocode_core::computer_use::ComputerMethod::Batch {
                        run_batch(
                            &command,
                            deadline_ms,
                            |step| {
                                desktop_step(
                                    &app,
                                    &root,
                                    evidence.as_deref(),
                                    step,
                                    step,
                                    Asking::Person,
                                    cwd.as_deref().map(Path::new),
                                )
                            },
                            |step, refusal| {
                                leave_step(
                                    &app,
                                    &root,
                                    evidence.as_deref(),
                                    step,
                                    step,
                                    refusal,
                                    None,
                                )
                            },
                            || !reply_closed(),
                            |n| {
                                // Done with these apps: another agent's turn there now.
                                if let Some(lease) = sequence.as_mut() {
                                    for app in last_steps.get(&n).into_iter().flatten() {
                                        lease.release(app);
                                    }
                                }
                            },
                        )
                    } else {
                        // The walk's folder, known before its first step: the
                        // run's, else the session's (born and catalogued the
                        // way a lone command's first step would).
                        let dir = arena_folder_adopted(&command).or_else(|| {
                            run_evidence::fenced_dir(&root, evidence.as_deref())
                                .or_else(session_folder_adopted)
                        });
                        // A walk the window started for a job says nobody is
                        // watching it (`WALK_UNWATCHED_FLAG`): its guarded
                        // presses are handed back whatever the settings ask.
                        let unwatched = command
                            .params
                            .get(zerocode_core::computer_use::WALK_UNWATCHED_PARAM)
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(false);
                        let asking = if unwatched {
                            Asking::Unwatched
                        } else {
                            Asking::HandBack
                        };
                        // A goal walk chooses its own presses: its page's are
                        // guarded as its desktop's are, and so are a job's. A
                        // recipe's were written down: its page leaves to the
                        // person what it would ask about for an agent's own.
                        let guards_pages = unwatched
                            || command.method == zerocode_core::computer_use::ComputerMethod::Walk;
                        // One set of roads for both walks: a recipe's steps
                        // and a goal walk's presses reach a screen the same
                        // way, so neither can acquire a road of its own.
                        let roads = RecipeRoads::new(
                            |tool, step, logged| match tool {
                                zerocode_core::computer_recipe::RecipeTool::Computer => {
                                    desktop_step(
                                        &app,
                                        &root,
                                        evidence.as_deref(),
                                        step,
                                        logged,
                                        asking,
                                        cwd.as_deref().map(Path::new),
                                    )
                                }
                                zerocode_core::computer_recipe::RecipeTool::Browser => {
                                    let stepping = computer_use::confirm::recorded(
                                        command.method
                                            != zerocode_core::computer_use::ComputerMethod::Walk,
                                        browser_step(
                                            &app,
                                            pane.as_deref(),
                                            dir.as_deref(),
                                            step,
                                            logged,
                                        ),
                                    );
                                    // The browser's presses have no helper
                                    // to hand one back: the page reads the
                                    // control before it presses
                                    // (`confirm::holding`).
                                    if guards_pages {
                                        tauri::async_runtime::block_on(
                                            computer_use::confirm::holding(
                                                asking.guards(computer_use::confirm::policy()),
                                                stepping,
                                            ),
                                        )
                                    } else {
                                        tauri::async_runtime::block_on(
                                            computer_use::confirm::may_ask(None, stepping),
                                        )
                                        .0
                                    }
                                }
                                zerocode_core::computer_recipe::RecipeTool::Emulator => {
                                    tauri::async_runtime::block_on(emulator_step(
                                        &app,
                                        None,
                                        dir.as_deref(),
                                        cwd.as_deref().map(Path::new),
                                        step,
                                        logged,
                                    ))
                                }
                            },
                            |step, logged, refusal| {
                                leave_step(
                                    &app,
                                    &root,
                                    evidence.as_deref(),
                                    step,
                                    logged,
                                    refusal,
                                    None,
                                )
                            },
                            |level| {
                                if let Some(dir) = dir.as_deref() {
                                    evidence_runtime::leave_walk_begin(
                                        dir,
                                        level,
                                        serde_json::json!({
                                            "dir": dir, "name": command.params.get("name"),
                                            "kind": command.method.verb_name(),
                                            "cwd": cwd,
                                        }),
                                    );
                                }
                            },
                            |mut report| {
                                if let Some(dir) = dir.as_deref() {
                                    report["cwd"] = serde_json::json!(cwd);
                                    evidence_runtime::leave_walk_report(dir, report);
                                }
                            },
                        );
                        let desk =
                            || computer_use::recipe_run::LiveDesk::new().in_window(app.clone());
                        // The second reader (`--rescue`, t-6132 S3): the
                        // frontier, headless, under the window's own login —
                        // built here because only this loop holds the state
                        // the launch environment is read from.
                        let rescue = zerocode_core::computer_use::walk_rescues(&command.params)
                            .then(|| {
                                computer_use::errand::team::TeamJudge::new(
                                    app.state::<AppState>().config_root(),
                                    cwd.as_deref().map(Path::new),
                                )
                            })
                            .flatten();
                        if command.method == zerocode_core::computer_use::ComputerMethod::Walk {
                            // The value seat's writer (t-6720): the road the person chose
                            // (t-10372) — a login the window's panes run with, or a key
                            // they set — asked only when a walk's look has a field to
                            // type into.
                            let writer = computer_use::errand::value::LiveWriter::window(
                                generator_setup(Some(&app)),
                            );
                            run_goal(
                                &command,
                                deadline_ms,
                                dir.as_deref(),
                                cwd.as_deref().map(Path::new),
                                roads,
                                desk,
                                rescue,
                                writer,
                                // The window's own judge, built by the walk.
                                None,
                            )
                        } else {
                            run_recipe(
                                &command,
                                deadline_ms,
                                dir.as_deref(),
                                cwd.as_deref().map(Path::new),
                                roads,
                                desk,
                                || !reply_closed(),
                                rescue,
                            )
                        }
                    };
                    send_reply(answer);
                })
                .await;
                if let Err(join) = joined
                    && let Some(tx) = reply_slot
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take()
                    && !tx.is_closed()
                {
                    let _ = tx.send(computer_refused(format!("computer task failed: {join}")));
                }
                return;
            }
            // A verdict — and `evidence`, which reads and verifies the same
            // folder — is the loop's to answer: only here is the run's
            // folder known (§4). Rendering the report is file work, off
            // the loop's thread.
            let folder_verb = parsed.filter(|command| {
                use zerocode_core::computer_use::ComputerMethod;
                matches!(
                    command.method,
                    ComputerMethod::Verdict | ComputerMethod::Evidence
                )
            });
            let answer = if let Some(command) = folder_verb {
                let (app, root, line) = (steering.clone(), local_data_root.clone(), argv.clone());
                tauri::async_runtime::spawn_blocking(move || {
                    let run_dir = run_evidence::fenced_dir(&root, evidence.as_deref());
                    let dir =
                        run_dir.or_else(|| computer_use::evidence::session_dir(now_epoch_ms()));
                    let answer =
                        if command.method == zerocode_core::computer_use::ComputerMethod::Verdict {
                            answer_verdict(&command, &line, dir.as_deref())
                        } else {
                            said_envelope(&command, evidence_report(&command, dir.as_deref()))
                        };
                    leave_step(
                        &app,
                        &root,
                        evidence.as_deref(),
                        &line,
                        &line,
                        &answer,
                        None,
                    );
                    answer
                })
                .await
                .unwrap_or_else(|join| computer_refused(format!("computer task failed: {join}")))
            } else if argv.first().is_some_and(|word| word == "emulator") {
                // The lone emulator command and a walk's emulator steps take
                // one road: the door, then the device's frame in the run's
                // folder when the shell presented one.
                let dir = run_evidence::fenced_dir(&local_data_root, evidence.as_deref());
                emulator_step(
                    &steering,
                    pane.as_deref(),
                    dir.as_deref(),
                    cwd.as_deref().map(Path::new),
                    &argv[1..],
                    &argv[1..],
                )
                .await
            } else if argv.first().is_some_and(|word| word == "ssh") {
                // The pane its door named, as for the emulator's: an `open`
                // is seated in that pane's project (t-66346).
                let answer = answer_ssh_command(&steering, pane.as_deref(), &argv[1..]).await;
                leave_step(
                    &steering,
                    &local_data_root,
                    evidence.as_deref(),
                    &argv,
                    &argv,
                    &answer,
                    None,
                );
                answer
            } else {
                let (app, root, desktop) =
                    (steering.clone(), local_data_root.clone(), argv.clone());
                let (exp_app, exp_root, exp_argv, exp_evidence) = (
                    steering.clone(),
                    local_data_root.clone(),
                    argv.clone(),
                    evidence.clone(),
                );
                run_guarded_single_step(
                    _sequence,
                    reply,
                    json,
                    deadline_ms,
                    received_at,
                    delay,
                    move |answer| {
                        leave_step(
                            &exp_app,
                            &exp_root,
                            exp_evidence.as_deref(),
                            &exp_argv,
                            &exp_argv,
                            answer,
                            None,
                        );
                    },
                    move || {
                        let _queued = policy.map(computer_use::input_policy::enter_captured);
                        computer_use::bind_request_owners(owners);
                        let _acting = run_evidence::acting_for(actor);
                        desktop_step(
                            &app,
                            &root,
                            evidence.as_deref(),
                            &desktop,
                            &desktop,
                            computer_use::confirm::Asking::Person,
                            cwd.as_deref().map(Path::new),
                        )
                    },
                )
                .await;
                return;
            };
            let answer = delay.note(answer);
            let _ = reply.send(answer);
        });
    }
}

/// One command line answered down the desktop road, and everything that
/// follows an answer: the one function a lone command and every step of a
/// walk take, so each is stopped, counted, confirmed and logged the same way.
/// `logged` is the line the log keeps — the command itself, or a recipe's
/// own words, so a value the walk was given never reaches the log.
/// `workspace` is the folder the command was asked from: the Jev door
/// consents by folder, and a covered press asks the cover seat for it.
pub(super) fn desktop_step(
    app: &AppHandle,
    local_data_root: &Path,
    presented_evidence: Option<&str>,
    argv: &[String],
    logged: &[String],
    asking: computer_use::confirm::Asking,
    workspace: Option<&Path>,
) -> zerocode_hookd::TeamAnswer {
    let began = std::time::Instant::now();
    // A command that panicked is answered and left like any refusal: its
    // line, the operator's memory and the band still hear of it. What its
    // act did is heard as the helper answers it: its evidence is framed by
    // that, not by its words (I-t123731-rc1).
    let (answer, acted) = computer_use::acted::during(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            answer_computer_command(argv, Some(app), asking, workspace)
        }))
        .unwrap_or_else(|panic| {
            computer_refused(format!(
                "computer task failed: {}",
                crate::system_runtime::panic_payload(panic.as_ref())
            ))
        })
    });
    run_evidence::observing(
        run_evidence::measured(
            run_evidence::observation(),
            "computer",
            argv,
            began.elapsed(),
        )
        .unwrap_or_default(),
        || {
            leave_step(
                app,
                local_data_root,
                presented_evidence,
                argv,
                logged,
                &answer,
                acted,
            )
        },
    );
    answer
}

/// What follows every answered command line (§1.4): its evidence — in the
/// run's folder when the shell presented one, else the session's — and, for
/// a desktop action, the band's count, the operator's memory of its hands,
/// and the activity event. `argv` is what ran; `logged` what the log and the
/// operator's memory keep of it; `acted` what its act did, as the helper
/// answered it, which its evidence is framed by — `None` for a line no act
/// of which was heard: a refusal at the door, a walk's refused step, a line
/// of the window's own (I-t123731-rc1).
pub(super) fn leave_step(
    app: &AppHandle,
    local_data_root: &Path,
    presented_evidence: Option<&str>,
    argv: &[String],
    logged: &[String],
    answer: &zerocode_hookd::TeamAnswer,
    acted: Option<zerocode_core::computer_use_protocol::execution::Acted>,
) {
    let run_dir = run_evidence::fenced_dir(local_data_root, presented_evidence);
    let is_desktop = !argv
        .first()
        .is_some_and(|word| word == "emulator" || word == "ssh");
    let session_dir = (run_dir.is_none() && is_desktop)
        .then(session_folder_adopted)
        .flatten();
    let capped = run_dir.is_none();
    if let Some(dir) = run_dir.or(session_dir) {
        evidence_runtime::leave_computer_evidence(
            &dir,
            argv,
            logged,
            answer,
            acted,
            capped,
            run_evidence::observation(),
        );
    }
    // The band: an action just happened (or was refused), here is where
    // the operator stands.
    if is_desktop
        && let Ok(command) = zerocode_core::computer_use::parse_command(argv)
        && command.method.acts()
    {
        let verb = command.method.verb_name();
        if answer.exit_code == 0 {
            computer_use::guard::note_action(verb, now_epoch_ms());
        }
        // The operator's memory of its hands (§7.2): what it did, whether
        // it worked — beside the evidence, for status.
        let refused = (answer.exit_code != 0).then(|| answer.stderr.trim().to_string());
        computer_use::state::note_action(
            verb,
            logged,
            answer.exit_code == 0,
            refused.as_deref(),
            now_epoch_ms(),
            computer_use::evidence::session_dir(now_epoch_ms()).as_deref(),
        );
        let _ = app.emit(
            "computer:activity",
            computer_use::guard::activity_report(Some(verb)),
        );
    }
}

/// The session's evidence folder — born now if none stands, and a new one
/// joins the artifacts catalogue as evidence, the way a run's does.
fn session_folder_adopted() -> Option<PathBuf> {
    computer_use::evidence::session_dir_born(now_epoch_ms()).map(|(dir, born)| {
        if born {
            crate::artifact_runtime::adopt_evidence(
                &dir.to_string_lossy(),
                EVIDENCE_AUTOMATION_ID,
                None,
            );
        }
        dir
    })
}

/// Who a step asked from `pane` is taken for (t-36910): that pane, and the
/// task of the worker the ledger seats in it — what the artifact catalog's
/// own door says of the pane ([`crate::artifact_runtime::held_pane`]), so a
/// step, a published page and a transcript's page name the same task — and the
/// assignment its looks belong to ([`computer_frame_scope`]). A door that
/// names no pane, or a pane this window does not hold, is nobody: the step
/// then carries what the thread's own actor says, or nothing.
fn step_actor(app: &AppHandle, pane: Option<&str>) -> run_evidence::Actor {
    pane.and_then(|key| crate::artifact_runtime::held_pane(app, key))
        .map(|held| run_evidence::Actor {
            scope: computer_frame_scope(app, &held),
            pane: Some(held.key),
            task: held.facts.task,
        })
        .unwrap_or_default()
}

/// The assignment a pane's Computer Use looks belong to (t-59372): the pane,
/// the seat the ledger gives it — agent, run, worker, task and dispatch — and
/// the provider conversation it holds, hashed whole. A new dispatch or a new
/// conversation in the same pane is another assignment, so the work screen
/// panel never shows a pane's earlier work as its current. `None` while the
/// window knows neither the dispatch nor the conversation: it then cannot
/// tell one assignment in the pane from the next, and shows none.
pub(crate) fn computer_frame_scope(
    app: &AppHandle,
    held: &crate::artifact_runtime::HeldPane,
) -> Option<String> {
    let term = crate::hooks::term_of_pane_key(&held.key)?;
    let facts = &held.facts;
    let ledger = crate::orchestration::board_ledger_snapshot();
    let dispatch = ledger
        .agents
        .iter()
        .find(|row| row.term == Some(term))
        .filter(|row| facts.agent.as_deref() == Some(row.agent.as_str()))
        .map(|row| row.dispatch_id.clone());
    let session = app
        .state::<AppState>()
        .pane_sessions()
        .get(&term)
        .map(|session| session.id.clone());
    frame_scope_of(
        [
            Some(held.key.as_str()),
            facts.agent.as_deref(),
            facts.run.as_deref(),
            facts.worker.as_deref(),
            facts.task.as_deref(),
        ],
        dispatch.as_deref(),
        session.as_deref(),
    )
}

/// [`computer_frame_scope`]'s hash: every value with its length before it, so
/// no two different seats write the same bytes, and the whole SHA-256 in
/// lowercase hex.
pub(crate) fn frame_scope_of(
    seat: [Option<&str>; 5],
    dispatch: Option<&str>,
    session: Option<&str>,
) -> Option<String> {
    use sha2::{Digest as _, Sha256};
    let dispatch = dispatch.filter(|id| !id.is_empty());
    let session = session.filter(|id| !id.is_empty());
    if dispatch.is_none() && session.is_none() {
        return None;
    }
    let mut hasher = Sha256::new();
    for value in seat.into_iter().chain([dispatch, session]) {
        let bytes = value.unwrap_or_default().as_bytes();
        hasher.update((bytes.len() as u64).to_be_bytes());
        hasher.update(bytes);
    }
    Some(format!("{:x}", hasher.finalize()))
}

/// The automation the operator's own evidence folders are catalogued under.
pub(crate) const EVIDENCE_AUTOMATION_ID: &str = "computer-use";

/// An arena walk's folder (`recipe-run --arena`): born beside the session
/// folders for this walk, and catalogued as evidence the way a session's is
/// — so a rehearsal's report is an artifact and its lines are nobody's
/// desk's. None when the command asks for no arena.
fn arena_folder_adopted(command: &zerocode_core::computer_use::ComputerCommand) -> Option<PathBuf> {
    command.params.get("arena")?;
    let dir = computer_use::evidence::arena_dir(now_epoch_ms())?;
    crate::artifact_runtime::adopt_evidence(&dir.to_string_lossy(), EVIDENCE_AUTOMATION_ID, None);
    Some(dir)
}

/// One command line answered down the browser road, and its evidence after
/// the answer (§1.4): the one function the shim's request and every browser
/// step of a walk take, so each is dispatched and logged the same way.
/// `logged` is the line the log keeps — the command itself, or a recipe's
/// own words, so a value the walk was given never reaches the log.
pub(super) async fn browser_step(
    app: &AppHandle,
    pane: Option<&str>,
    dir: Option<&Path>,
    argv: &[String],
    logged: &[String],
) -> zerocode_hookd::TeamAnswer {
    // Nested callers carry the selected observation in the same common
    // option as the CLI. Missing input stays missing until admission.
    browser_step_at(app, pane, dir, argv, logged, None, None)
        .await
        .0
}

/// `asked` is the bridge of an agent's own command, which waits while the
/// person is asked about its press; a walk's step has none, and nobody is.
async fn browser_step_at(
    app: &AppHandle,
    pane: Option<&str>,
    dir: Option<&Path>,
    argv: &[String],
    logged: &[String],
    expected_revision: Option<u64>,
    asked: Option<&zerocode_hookd::PersonAsked>,
) -> (
    zerocode_hookd::TeamAnswer,
    Option<zerocode_core::surface_execution::SurfaceExecution>,
) {
    let actor = step_actor(app, pane);
    let observation = actor.on(run_evidence::observation());
    let surface_context =
        zerocode_core::agent_browser::parse_workspace_command(argv, expected_revision)
            .ok()
            .and_then(|command| {
                let label = command.argv.get(1)?;
                let state = app.state::<AppState>();
                let workspaces = &state.shell_runtime().browser_workspaces;
                let check = workspaces
                    .navigation_check(label, actor.pane.as_deref())
                    .ok()?;
                let snapshot = workspaces.snapshot(label).ok()??;
                if !check.holds() {
                    return None;
                }
                let context = computer_use::surface_execution::BrowserContext::new(
                    actor.clone(),
                    label,
                    snapshot.revision,
                )?;
                Some((context, check))
            });
    let began = std::time::Instant::now();
    let mut control = None;
    let (answer, browser_observation) = computer_use::surface_execution::observing_browser(async {
        match asked {
            Some(asked) => {
                answer_asking_first(app, argv, pane, expected_revision, &mut control, asked).await
            }
            None => answer_browser_command(app, argv, pane, expected_revision, &mut control).await,
        }
    })
    .await;
    let surface = surface_context.and_then(|(context, check)| {
        if !check.holds() || step_actor(app, pane) != actor {
            return None;
        }
        context.finish(argv, &answer, browser_observation.as_ref())
    });
    // A press only read for the person's card is no step: it comes again.
    if let Some(dir) = dir.filter(|_| !computer_use::confirm::only_read()) {
        evidence_runtime::leave_browser_evidence(
            app,
            dir,
            logged,
            &answer,
            run_evidence::measured(observation, "browser", argv, began.elapsed()),
            control,
        );
    }
    (answer, surface)
}

/// One command line answered down the emulator road, and its evidence after
/// the answer (§1.4): the one function the lone `zerocode-emulator` command
/// and every emulator step of a walk take, so each is dispatched and logged
/// the same way (the browser door's twin). `argv`/`logged` are the words after
/// the door (no `emulator`); `logged` is what the log keeps — a recipe's own
/// words, so a value the walk was given never reaches the log. `cwd` is where
/// the shell that asked stands, when its door said so: a relative `--out`
/// is taken from there. `pane` is the pane key that door named, as on
/// [`browser_step`]: an `open` is seated in that pane's checkout.
pub(super) async fn emulator_step(
    app: &AppHandle,
    pane: Option<&str>,
    dir: Option<&Path>,
    cwd: Option<&Path>,
    argv: &[String],
    logged: &[String],
) -> zerocode_hookd::TeamAnswer {
    let observation = step_actor(app, pane).on(run_evidence::observation());
    let began = std::time::Instant::now();
    let answer = answer_emulator_command(app, argv, cwd, pane).await;
    if let Some(dir) = dir {
        evidence_runtime::leave_emulator_evidence(
            dir,
            logged,
            &answer,
            run_evidence::measured(observation, "emulator", argv, began.elapsed()),
        );
    }
    answer
}

/// One look of a `parallel`, answered in a batch's shape so every group of the
/// answer reads alike. A look is no act: it takes no turn, and a stopped
/// operator still answers it. With `left_ms` of the request's time left, a
/// look that could not end inside it is not begun: its group is late, as a
/// batch that could start no step is.
pub(super) fn look_group(
    look: &[String],
    left_ms: u64,
    mut step: impl FnMut(&[String]) -> zerocode_hookd::TeamAnswer,
) -> zerocode_hookd::TeamAnswer {
    use zerocode_core::computer_use::{
        batch_answer, walk_budget_ms, walk_step_holds_ms, walk_step_report,
    };
    let budget = walk_budget_ms(left_ms);
    if budget == 0 || walk_step_holds_ms(look, false) > budget {
        return computer_refused(batch_answer(Vec::new(), 1, 0, true).to_string());
    }
    let started = std::time::Instant::now();
    let answer = step(look);
    let report = walk_step_report(
        1,
        look,
        answer.exit_code == 0,
        evidence_runtime::envelope(&answer).as_ref(),
        &answer.stderr,
    );
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let said = batch_answer(vec![report], 1, elapsed_ms, false);
    if said["ok"] == serde_json::Value::Bool(true) {
        computer_said(format!("{said}\n"))
    } else {
        computer_refused(said.to_string())
    }
}

pub(crate) use zerocode_core::computer_use::PARALLEL_AT_ONCE;
// Every group at work may be a marked look whose numbers a later request
// presses by, and the looks of every agent and pane are kept in one table:
// it holds four such turns, so no look is pushed out by its own request's.
const _: () = assert!(zerocode_core::computer_use::MARK_LOOKS_KEPT >= 4 * PARALLEL_AT_ONCE);

/// `work` done on every one of `items`, at most `at_once` of them at the same
/// time, their answers in the items' order. Each worker thread begins with
/// `enter`, and what that gives stays for the worker's life. A worker the
/// system would not start leaves its share to the others, and with none
/// started this thread does them all. A panic in `work` is that item's answer
/// alone, through `refused`.
pub(super) fn at_most_at_once<T: Sync, A: Send, G>(
    items: &[T],
    at_once: usize,
    after: impl Fn(&T) -> &[usize],
    enter: impl Fn() -> G + Sync,
    work: impl Fn(&T) -> A + Sync,
    refused: impl Fn(String) -> A + Sync,
) -> Vec<A> {
    use std::collections::VecDeque;
    use std::sync::{Condvar, Mutex, PoisonError};

    // Each edge points from an earlier group to a later one. Only ready
    // groups take worker slots, so a queue of work for one app cannot keep
    // another app waiting behind it.
    struct Queue<A> {
        ready: VecDeque<usize>,
        pending: Vec<usize>,
        active: usize,
        answers: Vec<Option<std::thread::Result<A>>>,
    }
    let mut state = Queue {
        ready: VecDeque::new(),
        pending: Vec::with_capacity(items.len()),
        active: 0,
        answers: (0..items.len()).map(|_| None).collect(),
    };
    let mut followers = vec![Vec::new(); items.len()];
    for (at, item) in items.iter().enumerate() {
        let earlier = after(item);
        if earlier.is_empty() {
            state.ready.push_back(at);
        }
        state.pending.push(earlier.len());
        for &before in earlier {
            followers[before].push(at);
        }
    }
    // A straight chain needs one worker, even for a long request.
    let width = state.ready.len()
        + followers
            .iter()
            .map(|next| next.len().saturating_sub(1))
            .sum::<usize>();
    let workers = items.len().min(width).min(at_once.max(1));
    let queue = Mutex::new(state);
    let changed = Condvar::new();
    let lock = || queue.lock().unwrap_or_else(PoisonError::into_inner);
    let run = || {
        let _held = enter();
        loop {
            let at = {
                let mut state = changed
                    .wait_while(lock(), |state| state.ready.is_empty() && state.active != 0)
                    .unwrap_or_else(PoisonError::into_inner);
                let Some(at) = state.ready.pop_front() else {
                    return;
                };
                state.active += 1;
                at
            };
            let answer =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&items[at])));
            let mut state = lock();
            state.answers[at] = Some(answer);
            state.active -= 1;
            for &next in &followers[at] {
                state.pending[next] -= 1;
                if state.pending[next] == 0 {
                    state.ready.push_back(next);
                }
            }
            if state.active == 0 || !followers[at].is_empty() {
                changed.notify_all();
            }
        }
    };
    if workers == 1 {
        run();
    } else {
        std::thread::scope(|scope| {
            let started: Vec<_> = (0..workers)
                .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, run).ok())
                .collect();
            if started.is_empty() && !items.is_empty() {
                run();
            }
            for worker in started {
                let _ = worker.join();
            }
        });
    }
    queue
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .answers
        .into_iter()
        .map(|answer| match answer {
            Some(Ok(answer)) => answer,
            Some(Err(panic)) => refused(crate::system_runtime::panic_payload(panic.as_ref())),
            None => refused("its worker ended before it".to_string()),
        })
        .collect()
}

/// Several batches at once, each stopped, confirmed and logged step by step as
/// any batch is. Their steps name different apps, so the helper runs them side
/// by side; two that name one app take turns there. A group that is one look
/// reads its app beside the rest. As many groups as the request holds, and
/// [`PARALLEL_AT_ONCE`] of them at work at a time.
fn run_parallel(
    app: &AppHandle,
    root: &Path,
    evidence: Option<&str>,
    cwd: Option<&str>,
    parallel: computer_use::sequence::Parallel,
    deadline_ms: u64,
    caller_waits: &(dyn Fn() -> bool + Sync),
) -> zerocode_hookd::TeamAnswer {
    use computer_use::confirm::Asking;
    use zerocode_core::computer_use::{
        BATCH_COMMANDS_FLAG, ComputerCommand, ComputerMethod, parallel_group_is_a_look,
    };
    if parallel.groups.is_empty() {
        return computer_refused("no parallel groups could be resolved".to_owned());
    }

    let actor = run_evidence::actor();
    let policy = computer_use::input_policy::capture();
    let request_scope = computer_use::capture_request_scope();
    // The bridge waits `deadline_ms` for the whole request, so a group that
    // waited for a place has what is left of that time, not a deadline of its
    // own: counted from its own start it would run past the bridge, and the
    // answer of every group would be lost with it (t-109578).
    let began = std::time::Instant::now();
    let left_ms = || {
        let elapsed = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        let local_left = deadline_ms.saturating_sub(elapsed);
        computer_use::remaining_request_ms()
            .map_or(local_left, |scope_left| local_left.min(scope_left))
    };
    let answers: Vec<zerocode_hookd::TeamAnswer> = at_most_at_once(
        &parallel.groups,
        PARALLEL_AT_ONCE,
        |group| &group.after,
        || {
            (
                actor.clone().map(run_evidence::acting_for),
                computer_use::input_policy::enter_captured(policy),
                request_scope
                    .as_ref()
                    .map(computer_use::enter_captured_request_scope),
            )
        },
        |group| {
            let steps = &group.steps;
            let step = |step: &[String]| {
                desktop_step(
                    app,
                    root,
                    evidence,
                    step,
                    step,
                    Asking::Person,
                    cwd.map(Path::new),
                )
            };
            let answer = if parallel_group_is_a_look(steps) {
                if caller_waits() {
                    look_group(&steps[0], left_ms(), step)
                } else {
                    computer_refused(
                        zerocode_core::computer_use::batch_answer(Vec::new(), 1, 0, true)
                            .to_string(),
                    )
                }
            } else {
                let batch = ComputerCommand {
                    method: ComputerMethod::Batch,
                    params: serde_json::json!({ BATCH_COMMANDS_FLAG: steps }),
                    json: true,
                };
                run_batch(
                    &batch,
                    left_ms(),
                    step,
                    |step, refusal| leave_step(app, root, evidence, step, step, refusal, None),
                    caller_waits,
                    |_| {},
                )
            };
            parallel.finished(group);
            answer
        },
        |why| computer_refused(format!("computer task failed: {why}")),
    );
    let ok = answers.iter().all(|answer| answer.exit_code == 0);
    let groups: Vec<serde_json::Value> = answers
        .iter()
        .map(|answer| {
            evidence_runtime::envelope(answer)
                .unwrap_or_else(|| serde_json::json!({ "ok": false, "message": answer.stderr }))
        })
        .collect();
    let body = serde_json::json!({ "ok": ok, "result": { "groups": groups } }).to_string();
    if ok {
        computer_said(body)
    } else {
        computer_refused(body)
    }
}

/// A batch (§2.5): its steps in order, each down the road a lone command
/// takes (`step`), stopping at the first refusal, at a stop, or before a step
/// that could not finish before the bridge gives up at `deadline_ms` (or once
/// the caller has gone) — and answering every step that ran. A batch the stop
/// refuses whole leaves its first refused action with `refused`, as that
/// action would have left itself alone.
pub(super) fn run_batch(
    command: &zerocode_core::computer_use::ComputerCommand,
    deadline_ms: u64,
    mut step: impl FnMut(&[String]) -> zerocode_hookd::TeamAnswer,
    refused: impl FnOnce(&[String], &zerocode_hookd::TeamAnswer),
    caller_waits: impl Fn() -> bool,
    mut after: impl FnMut(usize),
) -> zerocode_hookd::TeamAnswer {
    use zerocode_core::computer_use::{
        Next, WalkBudget, batch_answer, batch_steps, batch_text, parse_command, walk,
        walk_step_holds_ms, walk_step_report,
    };
    let commands = batch_steps(command);
    if let Some(refusal) = refused_at_the_door(command) {
        if let Some((first, answer)) = commands.iter().find_map(|argv| {
            let at_the_door = refused_at_the_door(&parse_command(argv).ok()?)?;
            Some((argv, at_the_door))
        }) {
            refused(first, &answer);
        }
        return refusal;
    }
    // A stop made during the batch ends it at its next wait, as at its next
    // act (t-66760).
    let _walking = Walking::begin();
    /// Why a batch ended early: its bridge's time, or a step refused.
    #[derive(Clone, PartialEq)]
    enum Halt {
        Late,
        Refused,
    }
    let _guarded_scope = crate::computer_use::guarded_submit::Scope::enter();
    let started = std::time::Instant::now();
    let mut verified_edit: Option<VerifiedFieldEdit> = None;
    let mut blocked_edits: Vec<BlockedFieldEdit> = Vec::new();
    let walked = walk(
        &commands,
        &WalkBudget {
            deadline_ms,
            out_of_time: Halt::Late,
            clips_waits: true,
        },
        |_, argv| walk_step_holds_ms(argv, true),
        |_, argv: &Vec<String>| Next::Run(argv.clone()),
        |n, _, argv| {
            let parsed_cmd = parse_command(argv).ok();
            let mut outbound_guard = None;
            let mut proof_request_guard = None;
            if let Some(cmd) = parsed_cmd
                .as_ref()
                .filter(|cmd| is_return_or_enter_command(cmd))
            {
                if let Some(blocked) = blocked_edits
                    .iter()
                    .find(|edit| is_dependent_return_command(cmd, edit.window_id))
                {
                    return (
                        pre_send_return_refusal_report(n, argv, blocked.code, &blocked.message),
                        Some(Halt::Refused),
                    );
                }
                if let Some(edit) = verified_edit
                    .as_ref()
                    .filter(|edit| is_dependent_return_command(cmd, edit.window_id))
                {
                    if matches!(
                        cmd.method,
                        zerocode_core::computer_use::ComputerMethod::Key
                            | zerocode_core::computer_use::ComputerMethod::HoldKey
                    ) {
                        return (
                            pre_send_return_refusal_report(
                                n,
                                argv,
                                zerocode_core::computer_use_protocol::error_code::UNSUPPORTED_CAPABILITY,
                                "guarded Return requires scoped press-key or hotkey; no key was sent",
                            ),
                            Some(Halt::Refused),
                        );
                    }
                    outbound_guard = Some(crate::computer_use::guarded_submit::with_outbound(
                        &edit.proof,
                    ));
                }
            } else if parsed_cmd
                .as_ref()
                .is_some_and(|cmd| batch_requests_guarded_proof(cmd, &commands[n..]))
            {
                proof_request_guard =
                    Some(crate::computer_use::guarded_submit::with_proof_request());
            }
            let answer = step(argv);
            drop(outbound_guard);
            drop(proof_request_guard);
            let captured_proof = crate::computer_use::guarded_submit::take_captured();
            after(n);
            let mut env = evidence_runtime::envelope(&answer);
            if let Some(result) = env.as_mut().and_then(|v| v.get_mut("result")) {
                let _ = crate::computer_use::guarded_submit::strip_proof(result);
            }
            let report =
                walk_step_report(n, argv, answer.exit_code == 0, env.as_ref(), &answer.stderr);
            let halt = (report["ok"] != serde_json::Value::Bool(true)).then_some(Halt::Refused);
            if halt.is_none() {
                if let Some(next_pending) = parsed_cmd
                    .as_ref()
                    .and_then(|cmd| pending_edit_from_report(cmd, &report, captured_proof))
                {
                    if let Some(prev_verified) = verified_edit.take()
                        && (next_pending.is_blocked()
                            || prev_verified.window_id != next_pending.window_id())
                    {
                        blocked_edits.push(BlockedFieldEdit {
                            window_id: prev_verified.window_id,
                            code: zerocode_core::computer_use_protocol::error_code::UNFINISHED,
                            message: "focus or UI state changed after the verified text edit; Return was not sent without a fresh verified edit".to_string(),
                        });
                    }
                    match next_pending {
                        PendingFieldEdit::Verified(verified) => {
                            if let Some(wid) = verified.window_id {
                                blocked_edits.retain(|blocked| blocked.window_id != Some(wid));
                            }
                            verified_edit = Some(verified);
                        }
                        PendingFieldEdit::Blocked(blocked) => {
                            if let Some(wid) = blocked.window_id {
                                blocked_edits.retain(|existing| existing.window_id != Some(wid));
                            }
                            blocked_edits.push(blocked);
                        }
                    }
                } else if parsed_cmd.as_ref().is_some_and(|cmd| cmd.method.waits()) {
                    // Preserve any pending verified or blocked field edit across inert waits.
                } else if let Some(prev_verified) = verified_edit.take() {
                    blocked_edits.push(BlockedFieldEdit {
                        window_id: prev_verified.window_id,
                        code: zerocode_core::computer_use_protocol::error_code::UNFINISHED,
                        message: "focus or UI state changed after the verified text edit; Return was not sent without a fresh verified edit".to_string(),
                    });
                }
            } else {
                verified_edit = None;
                blocked_edits.clear();
            }
            (report, halt)
        },
        caller_waits,
        || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    );
    let late = matches!(walked.halted, Some((_, Halt::Late)));
    let answer = batch_answer(walked.reports, commands.len(), walked.elapsed_ms, late);
    let text = if command.json {
        answer.to_string()
    } else {
        batch_text(&answer)
    };
    if answer["ok"] == serde_json::Value::Bool(true) {
        computer_said(format!("{text}\n"))
    } else {
        computer_refused(text)
    }
}

pub(crate) struct VerifiedFieldEdit {
    pub(crate) window_id: Option<u64>,
    pub(crate) proof: crate::computer_use::guarded_submit::GuardedKeyProof,
}

pub(crate) struct BlockedFieldEdit {
    window_id: Option<u64>,
    code: &'static str,
    message: String,
}

pub(crate) enum PendingFieldEdit {
    Verified(VerifiedFieldEdit),
    Blocked(BlockedFieldEdit),
}

impl PendingFieldEdit {
    fn is_blocked(&self) -> bool {
        matches!(self, Self::Blocked(_))
    }

    fn window_id(&self) -> Option<u64> {
        match self {
            Self::Verified(v) => v.window_id,
            Self::Blocked(b) => b.window_id,
        }
    }
}

fn pre_send_return_refusal_report(
    n: usize,
    argv: &[String],
    code: &str,
    message: &str,
) -> serde_json::Value {
    use zerocode_core::computer_use::walk_step_report;
    use zerocode_core::computer_use_protocol::NOT_DELIVERED;

    let body = serde_json::json!({
        "ok": false,
        "error": {
            "code": code,
            "message": message,
        },
    });
    let mut report = walk_step_report(n, argv, false, Some(&body), "");
    report["result"] = serde_json::json!({ "action": { "delivery": NOT_DELIVERED } });
    report
}

fn batch_requests_guarded_proof(
    edit_cmd: &zerocode_core::computer_use::ComputerCommand,
    remaining: &[Vec<String>],
) -> bool {
    use zerocode_core::computer_use::{ComputerMethod, parse_command};
    if !matches!(
        edit_cmd.method,
        ComputerMethod::TypeText | ComputerMethod::SetValue | ComputerMethod::PasteText
    ) {
        return false;
    }
    let edit_wid = edit_cmd
        .params
        .get("windowId")
        .and_then(serde_json::Value::as_u64)
        .filter(|id| *id > 0);
    for next_argv in remaining {
        let Ok(next_cmd) = parse_command(next_argv) else {
            return false;
        };
        if next_cmd.method.waits() {
            continue;
        }
        if !is_return_or_enter_command(&next_cmd) {
            return false;
        }
        let next_wid = next_cmd
            .params
            .get("windowId")
            .and_then(serde_json::Value::as_u64)
            .filter(|id| *id > 0);
        return match (next_wid, edit_wid) {
            (Some(next_wid), Some(edit_wid)) => next_wid == edit_wid,
            _ => true,
        };
    }
    false
}

pub(crate) fn pending_edit_from_report(
    cmd: &zerocode_core::computer_use::ComputerCommand,
    report: &serde_json::Value,
    captured_proof: Option<crate::computer_use::guarded_submit::GuardedKeyProof>,
) -> Option<PendingFieldEdit> {
    use zerocode_core::computer_use::ComputerMethod;
    use zerocode_core::computer_use_protocol::{
        DELIVERY_UNCERTAIN, NOT_DELIVERED, error_code, unverified_reason,
    };

    let is_scoped_edit = matches!(
        cmd.method,
        ComputerMethod::TypeText | ComputerMethod::SetValue | ComputerMethod::PasteText
    );
    if !is_scoped_edit && cmd.method != ComputerMethod::Type {
        return None;
    }
    let result = report.get("result");
    let mut edit_wids = Vec::new();
    if let Some(wid) = cmd
        .params
        .get("windowId")
        .and_then(serde_json::Value::as_u64)
        .filter(|id| *id > 0)
    {
        edit_wids.push(wid);
    }
    if let Some(res) = result {
        for ptr in [
            "/action/targetWindowId",
            "/action/actedWindow/id",
            "/snapshot/window/id",
        ] {
            if let Some(wid) = res
                .pointer(ptr)
                .and_then(serde_json::Value::as_u64)
                .filter(|id| *id > 0)
            {
                edit_wids.push(wid);
            }
        }
    }
    let contradictory_window = edit_wids.windows(2).any(|w| w[0] != w[1]);
    let window_id = (!contradictory_window)
        .then(|| edit_wids.first().copied())
        .flatten();

    let blocked = |window_id: Option<u64>, code: &'static str, message: String| {
        Some(PendingFieldEdit::Blocked(BlockedFieldEdit {
            window_id,
            code,
            message,
        }))
    };

    let delivery = result
        .and_then(|res| res.pointer("/action/delivery"))
        .and_then(serde_json::Value::as_str);
    let verification = result.and_then(|res| res.pointer("/action/verification"));
    let state = verification
        .and_then(|ver| ver.get("state"))
        .and_then(serde_json::Value::as_str);
    let reason = verification
        .and_then(|ver| ver.get("reason"))
        .and_then(serde_json::Value::as_str);
    let reason_detail = match reason {
        Some(unverified_reason::VALUE_UNCHANGED) => {
            Some("field value stayed unchanged on readback (value_unchanged)".to_string())
        }
        Some(unverified_reason::VALUE_MISMATCH) => {
            Some("field value remained mismatched on readback (value_mismatch)".to_string())
        }
        Some(unverified_reason::WINDOW_CHANGED) => {
            Some("target window changed during edit (window_changed)".to_string())
        }
        Some(unverified_reason::READBACK_UNSUPPORTED) => {
            Some("field value readback is unsupported (readback_unsupported)".to_string())
        }
        Some(unverified_reason::SYNTHETIC_INPUT) => Some(
            "synthetic input was not verified by native readback (synthetic_input)".to_string(),
        ),
        Some(unverified_reason::SECRET_FIELD) => {
            Some("target field is secret and cannot be verified (secret_field)".to_string())
        }
        Some(unverified_reason::CLIPBOARD_PASTE) => Some(
            "clipboard paste was not verified by native readback (clipboard_paste)".to_string(),
        ),
        Some(unverified_reason::CLIPBOARD_RESTORE_FAILED) => {
            Some("clipboard verification failed (clipboard_restore_failed)".to_string())
        }
        Some(unverified_reason::WRITE_UNCONFIRMED) => {
            Some("field write was unconfirmed (write_unconfirmed)".to_string())
        }
        Some(unverified_reason::PROVIDER_UNAVAILABLE) => Some(
            "accessibility provider was unavailable for verification (provider_unavailable)"
                .to_string(),
        ),
        Some(unverified_reason::PHONE_TEXT_NOT_READ) => {
            Some("mirrored phone text could not be verified (phone_text_not_read)".to_string())
        }
        Some(other)
            if !other.is_empty()
                && other.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') =>
        {
            Some(other.to_string())
        }
        _ => None,
    };

    if matches!(delivery, Some(NOT_DELIVERED | DELIVERY_UNCERTAIN)) {
        let suffix = reason_detail
            .as_deref()
            .map(|detail| format!(" ({detail})"))
            .unwrap_or_default();
        return blocked(
            window_id,
            error_code::UNFINISHED,
            format!(
                "preceding text edit failed or had uncertain delivery{suffix}; Return was not sent and input was not retried"
            ),
        );
    }

    if state != Some("verified") {
        let detail = reason_detail
            .as_deref()
            .unwrap_or("preceding text edit lacked verified proof");
        let lead = if delivery == Some("delivered_unverified") {
            "preceding text edit was delivered but remained unverified"
        } else {
            "preceding text edit remained unverified"
        };
        return blocked(
            window_id,
            error_code::UNFINISHED,
            format!("{lead} ({detail}); Return was not sent and input was not retried"),
        );
    }

    if delivery != Some("delivered_verified") {
        let delivery_state = delivery.unwrap_or("missing");
        let reason_suffix = reason_detail
            .as_deref()
            .map(|detail| format!(", {detail}"))
            .unwrap_or_default();
        return blocked(
            window_id,
            error_code::UNFINISHED,
            format!(
                "preceding text edit lacked verified delivery ({delivery_state}{reason_suffix}); Return was not sent and input was not retried"
            ),
        );
    }

    if !is_scoped_edit {
        return blocked(
            None,
            error_code::UNSUPPORTED_CAPABILITY,
            "preceding unscoped text edit lacked pinned receiver proof; Return was not sent"
                .to_string(),
        );
    }

    if contradictory_window {
        return blocked(
            None,
            error_code::UNFINISHED,
            "preceding text edit had contradictory window evidence; Return was not sent"
                .to_string(),
        );
    }

    match (window_id, captured_proof) {
        (Some(expected), Some(proof)) if proof.window_id() == Some(expected) => {
            let has_element_identity = proof
                .params
                .get("elementIndex")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|idx| idx > 0);
            if !has_element_identity {
                return blocked(
                    Some(expected),
                    error_code::UNSUPPORTED_CAPABILITY,
                    "preceding text edit lacked pinned receiver element identity; Return was not sent"
                        .to_string(),
                );
            }
            Some(PendingFieldEdit::Verified(VerifiedFieldEdit {
                window_id: Some(expected),
                proof,
            }))
        }
        (Some(_), Some(_)) => blocked(
            None,
            error_code::UNFINISHED,
            "preceding text edit window changed before guarded Return; Return was not sent"
                .to_string(),
        ),
        (None, _) => blocked(
            None,
            error_code::UNFINISHED,
            "preceding text edit lacked consistent window evidence; Return was not sent"
                .to_string(),
        ),
        (Some(expected), None) => blocked(
            Some(expected),
            error_code::UNSUPPORTED_CAPABILITY,
            "preceding text edit lacked native guarded receiver proof; Return was not sent"
                .to_string(),
        ),
    }
}

fn is_return_or_enter_command(cmd: &zerocode_core::computer_use::ComputerCommand) -> bool {
    if !matches!(
        cmd.method,
        zerocode_core::computer_use::ComputerMethod::PressKey
            | zerocode_core::computer_use::ComputerMethod::Key
            | zerocode_core::computer_use::ComputerMethod::Hotkey
            | zerocode_core::computer_use::ComputerMethod::HoldKey
    ) {
        return false;
    }
    let Some(key) = cmd.params.get("key").and_then(serde_json::Value::as_str) else {
        return false;
    };
    let normalized = key.split('+').map(str::trim).collect::<Vec<_>>().join("+");
    zerocode_core::computer_use_protocol::keys::parse_key_spec(&normalized)
        .is_ok_and(|chord| matches!(chord.key.as_str(), "return" | "enter"))
}

fn is_dependent_return_command(
    cmd: &zerocode_core::computer_use::ComputerCommand,
    edit_window_id: Option<u64>,
) -> bool {
    let next_wid = cmd
        .params
        .get("windowId")
        .and_then(serde_json::Value::as_u64)
        .filter(|id| *id > 0);
    match (next_wid, edit_window_id) {
        (Some(next_wid), Some(edit_wid)) => next_wid == edit_wid,
        _ => true,
    }
}

/// What a recipe walk is handed from the loop (§1.4): the road each door's
/// step goes down, what a refused first act leaves, and the one evidence
/// writer's two words for a walk — that it begins in its folder at its
/// Flow's evidence level, and its record when it ends. Handed in, never
/// written by the walk itself.
pub(super) struct RecipeRoads<S, L, B, E> {
    step: S,
    refused: L,
    begun: B,
    ended: E,
}

impl<S, L, B, E> RecipeRoads<S, L, B, E>
where
    S: FnMut(
        zerocode_core::computer_recipe::RecipeTool,
        &[String],
        &[String],
    ) -> zerocode_hookd::TeamAnswer,
    L: FnMut(&[String], &[String], &zerocode_hookd::TeamAnswer),
    B: FnMut(zerocode_core::computer_flow::EvidenceLevel),
    E: FnMut(serde_json::Value),
{
    /// The roads, by the bounds a closure is read against.
    pub(super) fn new(step: S, refused: L, begun: B, ended: E) -> Self {
        Self {
            step,
            refused,
            begun,
            ended,
        }
    }
}

/// A recipe (§7.2): its saved steps walked in one call, each down the road a
/// lone command takes (`step`, which hands a guarded press back, given the
/// line to run and the line to log), stopping where the person or a fresh
/// look is needed — and answering the step to run again from. A walk that
/// stopped before its end is refused like a batch that did, its report the
/// payload. A stopped operator's recipe is refused at the door, like any
/// action, and leaves its first step's refusal with `refused`, as that step
/// would have left itself alone; a walk that stops at the person's step
/// leaves that line with it too. A recipe that cannot start moves nothing.
///
/// The walk speaks to the one evidence writer (plan D4·D10): it says when it
/// begins in `dir` at its Flow's evidence level, and hands its record over
/// at the end. A Flow's verdict is written to the folder first (the judge's
/// word, as `verdict` would write it), then the walk's record lands after
/// every line, and only then is the folder's report rendered from its files.
///
/// `--repeat` walks round after round (`computer_use::repeat`): the
/// document's trigger is asked down the same step road between rounds, each
/// round is this same walk with a desk of its own (`desk_of`) and the time
/// the call has left, and the answer counts the rounds. `--arena` walks the
/// same document over a recorded folder (`computer_use::arena`): every step
/// answered as recorded, the desk the arena's, the evidence in the arena's
/// own folder (`dir`, chosen by the loop), the record of kind `arena` — and
/// no door asked, since nothing on a desk moves.
///
/// A walk that stops at a failed step or check may be judged
/// (`computer_use::recover`), and the Jev door judges it for `workspace` —
/// the folder the walk was asked from, as the Computer Use door said it. A
/// walk asked from nowhere known is judged for no workspace, which the door
/// refuses.
#[allow(clippy::too_many_arguments)] // The walk's roads, its desk, its caller and its second reader are each one seam a test replaces on its own.
pub(super) fn run_recipe(
    command: &zerocode_core::computer_use::ComputerCommand,
    deadline_ms: u64,
    dir: Option<&Path>,
    workspace: Option<&Path>,
    roads: RecipeRoads<
        impl FnMut(
            zerocode_core::computer_recipe::RecipeTool,
            &[String],
            &[String],
        ) -> zerocode_hookd::TeamAnswer,
        impl FnMut(&[String], &[String], &zerocode_hookd::TeamAnswer),
        impl FnMut(zerocode_core::computer_flow::EvidenceLevel),
        impl FnMut(serde_json::Value),
    >,
    mut desk_of: impl computer_use::arena::DeskOf,
    caller_waits: impl Fn() -> bool,
    mut rescue: Option<computer_use::errand::team::TeamJudge>,
) -> zerocode_hookd::TeamAnswer {
    use computer_use::arena::{self, Arena, ArenaDesk, Stage};
    use computer_use::recipe_run::{self, Desk as _, Run};
    use zerocode_core::computer_use::RepeatUntil;
    use zerocode_core::computer_use_protocol::error_code;
    let RecipeRoads {
        mut step,
        mut refused,
        mut begun,
        mut ended,
    } = roads;
    let Some(root) = computer_use::evidence::root() else {
        return computer_cli_error(
            command.json,
            error_code::ACCESSIBILITY_ERROR,
            RECIPES_ROOT_UNKNOWN,
        );
    };
    let name = command
        .params
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let (file, text) = match computer_use::recipes::show(&root, name) {
        Ok(shown) => shown,
        Err(error) => {
            return computer_cli_error(command.json, error_code::INVALID_ARGUMENT, &error.message);
        }
    };
    // A walk the window started for a schedule an agent asked for is held to
    // the document the person allowed. `text` is what is walked below, so it
    // is what is judged: a document rewritten after the start's own look —
    // `recipe-save` overwrites one without asking — is not walked once.
    if let Err(error) = computer_use::recipes::schedule::held_to(
        &text,
        command
            .params
            .get(zerocode_core::computer_use::FLOW_SHA256_PARAM)
            .and_then(serde_json::Value::as_str),
    ) {
        return computer_cli_error(command.json, &error.code, &error.message);
    }
    let file = file.display().to_string();
    // The arena: the recorded folder answers every step and stands in for
    // the desk; the road and the desk are its, the folder the loop's.
    let mut arena = match Arena::of(command) {
        Ok(arena) => arena,
        Err(why) => return computer_cli_error(command.json, error_code::INVALID_ARGUMENT, &why),
    };
    let rehearsal = arena.is_some();
    let pages = arena.as_ref().map(Arena::pages);
    let rehearsed = arena
        .as_ref()
        .map(|arena| arena.from().display().to_string());
    let mut arena_road = arena.as_mut().map(|arena| arena.road(dir));
    let mut road = |tool: zerocode_core::computer_recipe::RecipeTool,
                    argv: &[String],
                    logged: &[String]| match arena_road.as_mut() {
        Some(road) => road(tool, argv, logged),
        None => step(tool, argv, logged),
    };
    let mut leave = |argv: &[String], logged: &[String], answer: &zerocode_hookd::TeamAnswer| {
        if rehearsal {
            arena::leave(dir, logged, answer);
        } else {
            refused(argv, logged, answer);
        }
    };
    let mut stage = || match &pages {
        Some(pages) => Stage::Arena(ArenaDesk::new(pages.clone())),
        None => Stage::Live(desk_of.desk()),
    };
    // One round: the door (a stopped operator refuses a walk that acts; an
    // arena acts on nothing), the walk, and the folder's own words after
    // it — the verdict first, the record, the report from the files.
    let mut round = |road: &mut _,
                     desk: Stage<_>,
                     deadline_ms: u64,
                     start: Option<usize>|
     -> Result<serde_json::Value, computer_use::ComputerUseError> {
        if !rehearsal && let Some(door) = door_refusal(command) {
            if let Some((first, logged, at_the_door)) = recipe_run::first_act(command, &text)
                .and_then(|(first, logged)| {
                    let at_the_door = refused_at_the_door(
                        &zerocode_core::computer_use::parse_command(&first).ok()?,
                    )?;
                    Some((first, logged, at_the_door))
                })
            {
                leave(&first, &logged, &at_the_door);
            }
            return Err(door);
        }
        // An internal resume keeps the original request range and its own cursor.
        let mut report = recipe_run::run(
            &Run {
                command,
                resume_from: start,
                file: &file,
                text: &text,
                deadline_ms,
                cwd: workspace,
                evidence_dir: dir,
            },
            &mut *road,
            &mut leave,
            &mut begun,
            desk,
            &caller_waits,
        )
        .map_err(|refused| computer_use::ComputerUseError::new(refused.code, refused.message))?;
        if let Some(from) = &rehearsed {
            report["kind"] = serde_json::json!(arena::WALK_KIND);
            report[arena::WALK_KIND] = serde_json::json!({ "from": from });
        }
        if let Some(dir) = dir {
            let verdict = recipe_run::verdict_of(&report);
            if let Some((pass, reason)) = &verdict
                && let Err(why) = computer_use::evidence::write_verdict(
                    dir,
                    &verdict_words(*pass, reason.as_deref()),
                    *pass,
                    reason.as_deref(),
                    now_epoch_ms(),
                )
            {
                eprintln!("recipe-run: the Flow's verdict was not written: {why}");
            }
            ended(report.clone());
            if verdict.is_some() {
                // The report is rendered from the folder's files once the
                // walk's record is among them (§3.5) — after the writer,
                // never before.
                tauri::async_runtime::block_on(evidence_runtime::written());
                match computer_use::report::write(dir) {
                    Ok(Some(file)) => {
                        report["reportFile"] = serde_json::json!(file.display().to_string());
                    }
                    Ok(None) => {}
                    Err(why) => report["reportError"] = serde_json::json!(why),
                }
            }
        }
        Ok(report)
    };
    if command.params.get("repeat") != Some(&serde_json::Value::Bool(true)) {
        let mut report = match round(&mut road, stage(), deadline_ms, None) {
            Ok(report) => report,
            Err(door) => return computer_cli_error(command.json, &door.code, &door.message),
        };
        // A walk that stopped because a step or a check failed may try to
        // clear what stopped it: the screen already numbers what a person
        // could press, and one of those numbers — chosen, never invented —
        // is pressed before the stopped step is walked again. Off by default,
        // and off is byte-for-byte today's walk.
        if command.params.get("end").is_some() {
            return recipe_answer(command, &report);
        }
        let seat = computer_use::errand::seat_of(computer_use::errand::Surface::Page);
        let mode = computer_use::errand::mode_now(seat);
        if mode != computer_use::errand::Mode::Off {
            let lines = recipe_run::decide(command, &text)
                .map(|(lines, _, _)| lines)
                .unwrap_or_default();
            // The Jev door sends only for a workspace a person consented to,
            // and a walk's workspace is the folder it was asked from; asked
            // from nowhere known, the door refuses and the row says so
            // (docs/design/jev-settings-20260917.md §3).
            // A recipe walked again is a repeated run by what it is: its
            // stopped step asks the questions a walk of it asked before
            // (t-6385).
            let mut judge = computer_use::errand::live::LiveJudge::new(
                &crate::api_routers::Keychain::of_this_machine(),
                workspace,
                seat,
            )
            .in_run(zerocode_core::jev::Run::Repeated);
            // No key, nothing to ask — and so no reason to measure the page or
            // number its controls first.
            if let Some(read) =
                computer_use::errand::read_report(&report, &lines).filter(|_| judge.armed())
            {
                let flow = zerocode_core::computer_flow::parse_flow(&text)
                    .ok()
                    .flatten();
                let at = computer_use::errand::Errand {
                    goal: name,
                    why: computer_use::errand::Why::Cleared {
                        stop: read.stop,
                        step: &read.step,
                        refusal: &read.refusal,
                        next: read.next,
                    },
                    flow: flow.as_ref(),
                    moves_money: zerocode_core::computer_recipe::money_step(&lines)
                        .ok()
                        .flatten()
                        .is_some(),
                };
                // The address is read once, here, outside the judgment's own
                // deadline — a `marks` answer does not carry it.
                let page = {
                    let mut desk = stage();
                    computer_use::errand::walk::page_of(&desk.pages(), &read.pane)
                };
                let spent = report["elapsedMs"].as_u64().unwrap_or_default();
                let mut walk_again = |road: &mut _, left: u64, step: usize| {
                    round(road, stage(), left, Some(step)).ok()
                };
                let mut world = computer_use::errand::walk::WalkWorld::new(
                    &mut road,
                    &mut walk_again,
                    &read.pane,
                    page,
                    deadline_ms,
                    spent,
                );
                // Whether the seat presses: a person's `on`, or an `auto`
                // its own ledger has promoted — read off the wire the
                // questions go down, so the standing and the answers come
                // from one settings file and one ledger root. Only a rise
                // the judge recorded: the goal walk starts pressing under
                // `auto`, a press in the middle of a written-down walk does
                // not (t-13091).
                let acting = crate::systemone::applies_once_risen(judge.wire(), seat);
                let options = computer_use::errand::Options {
                    overlap: false,
                    rescue: rescue.is_some(),
                    act_line: crate::systemone::act_line(judge.wire(), seat),
                };
                let recovered = computer_use::errand::run_with(
                    mode,
                    acting,
                    computer_use::errand::Branching::OFF,
                    &at,
                    &mut judge,
                    &mut world,
                    options,
                    rescue
                        .as_mut()
                        .map(|team| team as &mut dyn computer_use::errand::ActionJudge),
                );
                computer_use::errand::write_rows(
                    seat,
                    judge.wire(),
                    dir,
                    &recovered.rows,
                    crate::project_runtime::now_epoch_ms(),
                );
                if let Some(walked) = recovered.report {
                    report = walked;
                }
            }
        }
        return recipe_answer(command, &report);
    }
    // The repeat: the document's trigger (a document that does not read is
    // the round's to refuse), its bound, the local clock for a time of day.
    let flow = zerocode_core::computer_flow::parse_flow(&text)
        .ok()
        .flatten();
    let plan = computer_use::repeat::Plan {
        trigger: flow.as_ref().and_then(|spec| spec.trigger.as_ref()),
        until: command
            .params
            .get("until")
            .and_then(serde_json::Value::as_str)
            .and_then(|word| RepeatUntil::parse(word).ok()),
        deadline_ms,
        local_offset_secs: crate::automation_runtime::local_offset_secs(),
    };
    // A repeat walks whole rounds, so its round never resumes from a step.
    let round_once = |road: &mut _, desk, deadline| round(road, desk, deadline, None);
    let repeated = computer_use::repeat::repeat(
        &plan,
        stage,
        road,
        round_once,
        || !rehearsal && door_refusal(command).is_some(),
        &caller_waits,
    );
    repeat_answer(command, &repeated)
}

/// A walk toward a goal (`walk`): the one step of a procedure whose next
/// press cannot be written down in advance.
///
/// Everything the caller already knows the shape of belongs in a `batch`,
/// which spends no judgment at all; this is where the screen decides, and it
/// is the only place a judgment is asked. The loop owns it for the same
/// reason it owns a batch and a recipe: it drives several commands down the
/// lone command's road, and only here is the folder the walk was asked from
/// known — which is the workspace the Jev door reads consent for.
///
/// The seat is the surface's, never the verb's: a walk at a browser pane is
/// under the browser row of the Jev use table and a walk at an app is under
/// the desktop row, so neither switch can turn the other's surface on.
#[allow(clippy::too_many_arguments)] // Its roads, desk, second reader, value writer and judge are each one seam.
pub(super) fn run_goal(
    command: &zerocode_core::computer_use::ComputerCommand,
    deadline_ms: u64,
    dir: Option<&Path>,
    workspace: Option<&Path>,
    roads: RecipeRoads<
        impl FnMut(
            zerocode_core::computer_recipe::RecipeTool,
            &[String],
            &[String],
        ) -> zerocode_hookd::TeamAnswer,
        impl FnMut(&[String], &[String], &zerocode_hookd::TeamAnswer),
        impl FnMut(zerocode_core::computer_flow::EvidenceLevel),
        impl FnMut(serde_json::Value),
    >,
    mut desk_of: impl computer_use::arena::DeskOf,
    mut rescue: Option<computer_use::errand::team::TeamJudge>,
    writer: computer_use::errand::value::LiveWriter,
    judge: Option<computer_use::errand::live::LiveJudge>,
) -> zerocode_hookd::TeamAnswer {
    use computer_use::errand::{self, desk};
    use computer_use::recipe_run::Desk as _;
    use zerocode_core::computer_use::walk_words as words;
    let RecipeRoads {
        step,
        mut begun,
        mut ended,
        ..
    } = roads;
    let mut road = step;
    begun(zerocode_core::computer_flow::EvidenceLevel::Full);
    let mut said = |value: serde_json::Value| -> zerocode_hookd::TeamAnswer {
        let mut report = value.clone();
        report["kind"] = serde_json::json!("walk");
        report["at_epoch_ms"] = serde_json::json!(now_epoch_ms());
        ended(report);
        goal_answer(command.json, &value)
    };
    // A stopped operator refuses a walk exactly as it refuses one press.
    if let Some(door) = refused_at_the_door(command) {
        return door;
    }
    let word = |key: &str| {
        command
            .params
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let goal = word("goal").unwrap_or_default();
    let (aim, page) = match (word("pane"), word("app"), word("device")) {
        (Some(label), None, None) => {
            // The pane's address, read once before the walk: a `marks` answer
            // does not carry it, and a round trip for it inside the
            // judgment's own deadline would spend the clock the walk needs.
            let mut desk = desk_of.desk();
            let (host, path) = errand::walk::page_of(&desk.pages(), &label);
            (desk::Aim::Pane { label }, errand::Seen::Page { host, path })
        }
        (None, Some(name), None) => (desk::Aim::App { name }, errand::Seen::default()),
        (None, None, Some(device)) => {
            let Some(platform) = word("platform").and_then(|value| value.parse().ok()) else {
                return computer_cli_error(
                    command.json,
                    zerocode_core::computer_use_protocol::error_code::INVALID_ARGUMENT,
                    "a mobile walk needs --platform ios|android",
                );
            };
            (
                desk::Aim::Phone { platform, device },
                errand::Seen::default(),
            )
        }
        // The parser already refuses neither and both; this is the shape the
        // type system cannot be told about.
        _ => {
            return computer_cli_error(
                command.json,
                zerocode_core::computer_use_protocol::error_code::INVALID_ARGUMENT,
                "a walk looks at one screen: name --app, --pane, or --platform with --device",
            );
        }
    };
    let seat = errand::seat_of(aim.surface());
    let at = errand::Errand {
        goal: &goal,
        why: errand::Why::Goal {
            steps: zerocode_core::computer_use::walk_steps(&command.params),
        },
        flow: None,
        // A goal walk carries no document, so nothing here declares a money
        // step. What keeps it off the money is the door every press goes
        // through — the same guard, the same confirmation.
        moves_money: false,
    };
    // The judge this walk asks: one its caller built — a test's, across a
    // socket of its own — else the window's, the key the settings pane keeps,
    // for the folder the walk was asked from and the surface's own seat.
    let mut judge = judge
        .unwrap_or_else(|| {
            errand::live::LiveJudge::new(
                &crate::api_routers::Keychain::of_this_machine(),
                workspace,
                seat,
            )
        })
        .in_run(zerocode_core::computer_use::walk_run(&command.params));
    // Every switch this walk reads, it reads from the settings file its judge
    // asks through — for the window's judge the file `errand::mode_now`
    // reads (`zo_settings_path`), so the seat's mode and whether it acts come
    // from one reading of one file.
    let settings = judge.wire().settings_root();
    let mode = seat.mode_in(&settings);
    if mode == errand::Mode::Off || !judge.armed() {
        // Off is today's product exactly: no look is taken, nothing is sent,
        // and the answer says plainly that nothing walked.
        return said(serde_json::json!({
            "goal": goal,
            (words::MODE): mode.key(),
            (words::PRESSED): 0,
            (words::REACHED): false,
            (words::ROWS): [],
        }));
    }
    // A person's `on`, or an `auto` its own marks have not taken back: the
    // screen seats start pressing (t-13091), and a person's `shadow` records.
    let acting = crate::systemone::applies(judge.wire(), seat);
    // The branching seat's standing (t-6044), read off the same wire and the
    // same settings file as the screen seat's: whether a phone step whose
    // judgment ranked two or more controls is forked, and whether the
    // comparison's pick is the one pressed.
    let forks = &zerocode_core::jev::BRANCHING;
    let branching = errand::Branching {
        mode: forks.mode_in(&settings),
        acting: crate::systemone::applies(judge.wire(), forks),
        act_line: crate::systemone::act_line(judge.wire(), forks),
    };
    let snapshots: Box<dyn desk::Snapshots> = Box::new(AvdSnapshots {
        device: word("device").unwrap_or_default(),
    });
    let options = errand::Options {
        overlap: zerocode_core::computer_use::walk_overlaps(&command.params),
        rescue: rescue.is_some(),
        act_line: crate::systemone::act_line(judge.wire(), seat),
    };
    let live_deadline_ms =
        computer_use::remaining_request_ms().map_or(deadline_ms, |left| deadline_ms.min(left));
    if live_deadline_ms == 0 || computer_use::caller_disconnected() {
        return computer_cli_error(
            command.json,
            zerocode_core::computer_use_protocol::error_code::ACTION_TIMEOUT,
            "request deadline elapsed or caller disconnected before walk began; nothing was sent",
        );
    }
    // Start warming the value-writer connection before the first look so setup
    // overlaps with observation and the first judgment call.
    computer_use::errand::value::ValueWriter::warm(&writer);
    let window = command
        .params
        .get("windowId")
        .and_then(serde_json::Value::as_u64);
    let mut world = desk::GoalWorld::new(&mut road, aim, page, word("until"), live_deadline_ms, 0)
        .window(window)
        .background(command.params.get("background") == Some(&serde_json::Value::Bool(true)))
        .drive(command.params.get("drive") == Some(&serde_json::Value::Bool(true)))
        .speed(word("speed"))
        .may_borrow_desktop(
            command.params.get("mayBorrowDesktop") == Some(&serde_json::Value::Bool(true)),
        )
        .with_snapshots(snapshots)
        .previewing(options.overlap)
        .given(zerocode_core::computer_use::walk_value(&command.params).map(str::to_string))
        .writing(Box::new(writer));
    // Whether the caller's own condition already held before the walk's
    // first look (t-10311): a walk that ends on it shows an effect of its own
    // only when it did not, or when a check between its presses read it
    // absent. Asked only when `--until` was given: the one read the walk adds,
    // and at a window the look its first step takes.
    let until_before = errand::World::reached(&mut world);
    world.until_stood(until_before);
    let walked = errand::run_with(
        mode,
        acting,
        branching,
        &at,
        &mut judge,
        &mut world,
        options,
        rescue
            .as_mut()
            .map(|team| team as &mut dyn errand::ActionJudge),
    );
    let until_before = world.until_before(until_before);
    errand::write_rows(
        seat,
        judge.wire(),
        dir,
        &walked.rows,
        crate::project_runtime::now_epoch_ms(),
    );
    errand::write_rows(
        forks,
        judge.wire(),
        dir,
        &walked.forks,
        crate::project_runtime::now_epoch_ms(),
    );
    let mut answer = serde_json::json!({
        "goal": goal,
        (words::MODE): mode.key(),
        (words::PRESSED): walked.pressed,
        (words::REACHED): walked.reached.unwrap_or_default(),
        (words::ROWS): walked.rows,
    });
    if let Some(until_before) = until_before {
        answer[words::UNTIL_BEFORE] = serde_json::json!(until_before);
    }
    if let Some(window) = window {
        answer[words::WINDOW_ID] = serde_json::json!(window);
    }
    if let Some(limit) = &walked.rate_limit {
        answer[errand::RATE_LIMIT] = limit.said();
    }
    if command.params.get("background") == Some(&serde_json::Value::Bool(true)) {
        answer["background"] = serde_json::json!({
            "requested": true, "interrupted": world.background_interrupted(),
        });
    }
    said(answer)
}

/// An Android AVD's saved states, as a forked step drives them (t-6044): the
/// device the walk was aimed at by the name `list` shows, resolved to its
/// live serial the way every other Android verb resolves it
/// (`active_android_serial`), then the emulator console's own `avd snapshot`
/// road. Built for every mobile walk; the world keeps it only for Android.
struct AvdSnapshots {
    device: String,
}

impl AvdSnapshots {
    fn drive(&self, verb: crate::emulator::AvdSnapshot, name: &str) -> Result<u64, String> {
        let serial = tauri::async_runtime::block_on(active_android_serial(&self.device))?;
        crate::emulator::android_avd_snapshot(&serial, verb, name)
    }
}

impl computer_use::errand::desk::Snapshots for AvdSnapshots {
    fn save(&mut self, name: &str) -> Result<u64, String> {
        self.drive(crate::emulator::AvdSnapshot::Save, name)
    }

    fn load(&mut self, name: &str) -> Result<u64, String> {
        self.drive(crate::emulator::AvdSnapshot::Load, name)
    }

    fn delete(&mut self, name: &str) {
        if let Err(why) = self.drive(crate::emulator::AvdSnapshot::Delete, name) {
            eprintln!("walk: a fork's snapshot was left on the device: {why}");
        }
    }
}

/// A walk's answer to whoever ran it. In words, one that did not arrive fails
/// its command, so a plan written as `walk … && walk …` stops at the goal it
/// missed — its words said as a refusal's, the only ones a failed command
/// carries back; in JSON it answers, and `reached` says it.
pub(super) fn goal_answer(json: bool, said: &serde_json::Value) -> zerocode_hookd::TeamAnswer {
    use zerocode_core::computer_use::walk_words::REACHED;
    if json {
        return computer_said(format!(
            "{}\n",
            serde_json::json!({ "ok": true, "result": said })
        ));
    }
    if said[REACHED] == serde_json::Value::Bool(true) {
        computer_said(format!("{}\n", goal_text(said)))
    } else {
        computer_refused(goal_text(said))
    }
}

/// A walk's answer in words, for a caller that did not ask for JSON.
///
/// The count carries after it why the walk ended there, and what to do about
/// it: read alone, `0 press(es)` says "nothing on that screen was worth
/// pressing", which is exactly what a walk under a recording seat does not
/// mean (t-5455).
pub(super) fn goal_text(said: &serde_json::Value) -> String {
    use zerocode_core::computer_use::walk_words as words;
    let pressed = said[words::PRESSED].as_u64().unwrap_or_default();
    let reached = said[words::REACHED] == serde_json::Value::Bool(true);
    let goal = said["goal"].as_str().unwrap_or_default();
    let got = if reached { "reached" } else { "not reached" };
    let place = said[words::WINDOW_ID]
        .as_u64()
        .map_or_else(String::new, |window| format!(" in window {window}"));
    let why = said[words::ROWS]
        .as_array()
        .and_then(|steps| computer_use::errand::stop_reason(steps))
        .or_else(|| {
            let off = zerocode_core::jev::JevMode::Off.key();
            (said[words::MODE] == off).then_some(off)
        })
        .filter(|reason| !reached || *reason != words::STEPS_SPENT)
        .map_or_else(String::new, |reason| {
            let next = computer_use::errand::stop_words(reason)
                .map_or_else(String::new, |next| format!(" ({next})"));
            format!(" — {reason}{next}")
        });
    let stood = if !reached && said[words::UNTIL_BEFORE] == serde_json::Value::Bool(true) {
        " — the --until text was there before the walk, so it shows nothing"
    } else {
        ""
    };
    format!(
        "{goal}: {got} after {pressed} press(es){place}{why}{stood}{}",
        rate_limit_text(said)
    )
}

/// What a walk's answer says in words of its judge's rate limit (t-198466):
/// that the walk waited and how long, and the wait the judge asks of whoever
/// goes on. Nothing for a walk whose judge never said one.
fn rate_limit_text(said: &serde_json::Value) -> String {
    use computer_use::errand::{RATE_LIMIT, RETRY_AFTER_MS, WAITED_MS};
    let Some(limit) = said[RATE_LIMIT].as_object() else {
        return String::new();
    };
    let mut text = " — the judge was rate-limited".to_string();
    if let Some(waited) = limit.get(WAITED_MS).and_then(serde_json::Value::as_u64) {
        text.push_str(&format!("; the walk waited {waited} ms"));
    }
    if let Some(asked) = limit
        .get(RETRY_AFTER_MS)
        .and_then(serde_json::Value::as_u64)
    {
        text.push_str(&format!("; it asks {asked} ms before another try"));
    }
    text
}

/// One walk's answer: the report when it walked to its end, else the stop
/// as a refusal with the report as its payload.
fn recipe_answer(
    command: &zerocode_core::computer_use::ComputerCommand,
    report: &serde_json::Value,
) -> zerocode_hookd::TeamAnswer {
    use zerocode_core::computer_use_protocol::error_code;
    let text = computer_use::recipe_run::text(report);
    if report["done"] == serde_json::Value::Bool(true) {
        return if command.json {
            computer_said(format!(
                "{}\n",
                serde_json::json!({ "ok": true, "result": report })
            ))
        } else {
            computer_said(format!("{text}\n"))
        };
    }
    if command.json {
        let stopped = text.lines().last().unwrap_or_default().to_string();
        computer_refused(
            serde_json::json!({
                "ok": false,
                "error": { "code": error_code::RECIPE_STOPPED, "message": stopped },
                "result": report,
            })
            .to_string(),
        )
    } else {
        computer_refused(text)
    }
}

/// A repeat's answer: its rounds, counted, when it ended as asked — its
/// bound, the person, the call's clock — else the fail ceiling as a
/// refusal with the rounds as its payload. The last round's report rides
/// along either way.
fn repeat_answer(
    command: &zerocode_core::computer_use::ComputerCommand,
    repeated: &computer_use::repeat::Repeated,
) -> zerocode_hookd::TeamAnswer {
    use zerocode_core::computer_use_protocol::error_code;
    let result = repeated.value();
    let text = repeated
        .last
        .as_ref()
        .filter(|last| last.get("ran").is_some())
        .map(computer_use::recipe_run::text)
        .into_iter()
        .chain(std::iter::once(repeated.text()))
        .collect::<Vec<_>>()
        .join("\n");
    match (repeated.ended.as_asked(), command.json) {
        (true, true) => computer_said(format!(
            "{}\n",
            serde_json::json!({ "ok": true, "result": result })
        )),
        (true, false) => computer_said(format!("{text}\n")),
        (false, true) => computer_refused(
            serde_json::json!({
                "ok": false,
                "error": { "code": error_code::RECIPE_STOPPED, "message": repeated.text() },
                "result": result,
            })
            .to_string(),
        ),
        (false, false) => computer_refused(text),
    }
}

/// A stop the helper answers with, taken in by the window (`guard::adopt`),
/// and told to the band when it moved the window's stop (t-62872): the
/// person's chord heard over an agent's stop is the person's from then on,
/// and the work browsers stop too once the band hears it. Answers whether it
/// moved the stop.
fn adopt_helper_stop(helper: &serde_json::Value, app: Option<&AppHandle>) -> bool {
    let took = if helper.get("stopped").and_then(serde_json::Value::as_bool) == Some(true)
        && let Some(reason) = helper.get("reason").and_then(serde_json::Value::as_str)
    {
        computer_use::guard::adopt(reason)
    } else {
        false
    };
    if took && let Some(app) = app {
        let _ = app.emit(
            "computer:activity",
            computer_use::guard::activity_report(None),
        );
    }
    took
}

/// The helper as an agent's `stop` and `resume` reach it (t-62872): its
/// `status`, its `resume` and the signal that stops it without waiting behind
/// a request in flight. The window's is the session's (`SessionHelper`); a
/// test's keeps a stop of its own, as the signed helper does.
pub(super) trait HelperRoads {
    /// The helper's `status`, when a session stands and it answers.
    fn status(&self) -> Option<serde_json::Value>;
    /// The helper's `status` unless a request is in flight: a stop never
    /// waits behind one.
    fn status_now(&self) -> Option<serde_json::Value>;
    /// The helper's `resume`, saying who lifts (t-66753 A): an agent's road
    /// says an agent, whatever its words carried.
    fn resume(
        &self,
        reset: bool,
        lifter: computer_use::guard::Lifter,
    ) -> Result<serde_json::Value, computer_use::ComputerUseError>;
    /// The signal that stops the helper: false when there is none to tell.
    fn signal(&self) -> bool;
    /// Whether a helper session stands: one that did not answer `status_now`
    /// is then busy, and a person's chord may be waiting in it unheard. It
    /// never waits behind a request in flight either (t-62469 B2): a request
    /// that holds the session is a session standing.
    fn session_stands(&self) -> bool;
}

/// The window's helper: the session's, when one stands — never started here.
pub(super) struct SessionHelper;

impl HelperRoads for SessionHelper {
    fn status(&self) -> Option<serde_json::Value> {
        computer_use::session_stands()
            .then(|| computer_use::call("status", serde_json::json!({})).ok())
            .flatten()
    }

    fn status_now(&self) -> Option<serde_json::Value> {
        computer_use::status_unless_busy()
    }

    fn resume(
        &self,
        reset: bool,
        lifter: computer_use::guard::Lifter,
    ) -> Result<serde_json::Value, computer_use::ComputerUseError> {
        computer_use::guard::helper_resume(reset, lifter)
    }

    fn signal(&self) -> bool {
        computer_use::guard::stop_helper()
    }

    fn session_stands(&self) -> bool {
        computer_use::session_stands_now()
    }
}

/// The person's stop, when one stands — the window's own (its button, or a
/// chord it took in) or the helper's chord, which the window takes in once it
/// hears it.
fn persons_stop_standing(helper: &dyn HelperRoads, app: Option<&AppHandle>) -> Option<String> {
    let persons = |reason: &String| zerocode_core::computer_use::persons_stop(reason);
    computer_use::guard::stopped_reason()
        .filter(persons)
        .or_else(|| {
            let heard = helper.status()?;
            adopt_helper_stop(&heard, app);
            heard
                .get("reason")?
                .as_str()
                .map(str::to_string)
                .filter(persons)
        })
}

/// An agent's `stop` (t-62872): the window hears the helper first and takes
/// in the person's chord it may hold, so the stop that follows keeps the stop
/// the person's — the signal it sends then overwrites the helper's reason, and
/// an agent's `resume` after it would otherwise lift the person's stop. It
/// hears the helper only when no request is in flight: the signal must not
/// wait behind one, for it is what ends that request at its next event. A
/// chord the helper heard just then, or between that `status` and the signal,
/// is the helper's to keep (t-62469).
pub(super) fn agents_stop(helper: &dyn HelperRoads, app: Option<&AppHandle>) -> serde_json::Value {
    // The window's stop stands first (t-62469): a helper slow to answer
    // delays the signal, never the stop the door reads.
    computer_use::guard::stop_hearing(
        zerocode_core::computer_use::STOP_REASON_REQUEST,
        || {
            if computer_use::guard::persons_stop_stands() {
                return true;
            }
            match helper.status_now() {
                Some(heard) => {
                    adopt_helper_stop(&heard, app);
                    true
                }
                // No session: no helper to have heard a chord. A session
                // that did not answer is busy, and the stop may be the
                // person's. Asked without waiting (t-62469 B2): the signal
                // that ends a request in flight never waits for it to end.
                None => !helper.session_stands(),
            }
        },
        || helper.signal(),
    )
}

/// An agent's `resume`: never the person's stop — the window's resume lifts
/// that one — and otherwise the one resume (`guard::resume`).
pub(super) fn agents_resume(
    helper: &dyn HelperRoads,
    reset: bool,
    app: Option<&AppHandle>,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    if let Some(reason) = persons_stop_standing(helper, app) {
        // The person's stop is theirs: the window's resume lifts it, never
        // an agent's `resume`.
        return Err(computer_use::guard::refusal(&reason));
    }
    if computer_use::guard::unconfirmed_stop_stands() {
        // A stop the person may have made: the band's resume lifts it.
        let reason = computer_use::guard::stopped_reason().unwrap_or_default();
        return Err(computer_use::guard::refusal(&reason));
    }
    computer_use::guard::resume(
        computer_use::guard::Lifter::Agent,
        || helper.resume(reset, computer_use::guard::Lifter::Agent),
        || helper.signal(),
    )
    .agent_answer()
}

/// Where the recipes live is the window's to say; before it has, no recipe
/// verb has a folder to read.
const RECIPES_ROOT_UNKNOWN: &str = "the window has not told the operator where its data lives yet";

/// Whether a command takes a picture of the whole display: a screenshot, a
/// zoom, a compare, and a desktop observe that keeps its picture. An observe
/// that names an app is a picture of that app's window, and an OCR read of the
/// desktop leaves ZeroCode's windows out (the window sends their region): both
/// still answer. The helper refuses ZeroCode as the target of an action only,
/// so a look that names ZeroCode's own window is not stopped here — a known
/// gap (t-40807), not a rule.
fn looks_at_the_display(command: &zerocode_core::computer_use::ComputerCommand) -> bool {
    use zerocode_core::computer_use::ComputerMethod;
    match command.method {
        ComputerMethod::Screenshot | ComputerMethod::Zoom | ComputerMethod::Compare => true,
        ComputerMethod::Observe => {
            command.params.get("app").is_none()
                && command.params.get("noScreenshot") != Some(&serde_json::Value::Bool(true))
        }
        _ => false,
    }
}

/// The one hand (§1.3): while stopped, every action is refused at the door,
/// before anything goes near the helper; looks still answer. So is every
/// action while the person is being asked (§1.5) — a press or a key sent
/// meanwhile could land on the question's own Allow.
/// Why a command is refused at the door, if it is. One that acts: the operator
/// is stopped (the hotkey, `stop`, a budget), or the person is being asked
/// about a step (or has the desk). A look is not refused here — but for a
/// picture of the whole display, or a look that names ZeroCode itself, while a
/// card with a line for a code stands.
pub(super) fn door_refusal(
    command: &zerocode_core::computer_use::ComputerCommand,
) -> Option<computer_use::ComputerUseError> {
    use zerocode_core::computer_use_protocol::marks::EVERY_LAYER_KEY;

    door_refusal_with(
        command,
        &mut || computer_use::call("listApps", serde_json::json!({})).ok(),
        &mut || {
            computer_use::call(
                "listAllWindows",
                serde_json::json!({ EVERY_LAYER_KEY: true }),
            )
            .ok()
        },
    )
}

/// [`door_refusal`] with the two lists the window asks the helper for — its
/// apps and its windows — handed in, so a test answers them. They are asked
/// only while a card with a line stands, and only of a look that names an app
/// or a window.
pub(super) fn door_refusal_with(
    command: &zerocode_core::computer_use::ComputerCommand,
    list_apps: &mut dyn FnMut() -> Option<serde_json::Value>,
    list_windows: &mut dyn FnMut() -> Option<serde_json::Value>,
) -> Option<computer_use::ComputerUseError> {
    use zerocode_core::computer_use_protocol::error_code::PERSON_ASKED;

    if !computer_use::sequence::can_change(command) {
        // A card with a line shows what the person types, in clear: a picture
        // of the display taken meanwhile would carry it into a file, and so
        // would a look at the app the card is drawn in, which the helper
        // refuses as the target of an action only. Every other look answers.
        if !computer_use::confirm::taking_a_code() {
            return None;
        }
        if looks_at_the_display(command) {
            return Some(computer_use::ComputerUseError::new(
                PERSON_ASKED,
                "the person is typing a code on a card; a picture of the display waits until the card is gone — look again then",
            ));
        }
        if looks_at_zerocode(command, list_apps, list_windows) {
            return Some(computer_use::ComputerUseError::new(
                PERSON_ASKED,
                "the person is typing a code on a card in ZeroCode; a look at ZeroCode waits until the card is gone — look again then",
            ));
        }
        return None;
    }
    match computer_use::guard::stopped_reason() {
        Some(reason) => Some(computer_use::guard::refusal(&reason)),
        // A card with a line stops every act: nothing may answer for the person there.
        None if computer_use::confirm::taking_a_code()
            || (computer_use::confirm::asking() && !acts_away_from_the_card(command)) =>
        {
            Some(computer_use::ComputerUseError::new(
                PERSON_ASKED,
                "the person is being asked about a step (or has the desk); no other action goes until they answer — wait for that command's answer",
            ))
        }
        None => None,
    }
}

/// Whether an act stays inside another app's window: it cannot press the person's
/// card, which ZeroCode draws, so an agent working elsewhere goes on while the
/// person answers. An act on the shared desktop could land on the card and waits.
fn acts_away_from_the_card(command: &zerocode_core::computer_use::ComputerCommand) -> bool {
    use zerocode_core::computer_use_protocol::execution::{DRIVE, FOREGROUND, METHODS};

    let params = &command.params;
    let on = |key: &str| params.get(key) == Some(&serde_json::Value::Bool(true));
    command
        .method
        .provider_name()
        .is_some_and(|name| METHODS.contains(&name))
        && !on(FOREGROUND)
        && !on(DRIVE)
        && !on("restoreWindow")
        && params
            .get("app")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|app| computer_use::self_surface::own_app_key(app).is_none())
}

/// Whether a look names ZeroCode: the app it says (by name, bundle identifier
/// or `pid:`) is ZeroCode's own, or the window it says is one of ZeroCode's. A
/// list the helper does not give is no answer, and the look waits too.
fn looks_at_zerocode(
    command: &zerocode_core::computer_use::ComputerCommand,
    list_apps: &mut dyn FnMut() -> Option<serde_json::Value>,
    list_windows: &mut dyn FnMut() -> Option<serde_json::Value>,
) -> bool {
    let app = command
        .params
        .get("app")
        .and_then(serde_json::Value::as_str);
    let window = command
        .params
        .get("windowId")
        .and_then(serde_json::Value::as_u64);
    if let Some(app) = app {
        let Some(listed) = list_apps() else {
            return true;
        };
        if names_zerocode(app, &listed) {
            return true;
        }
    }
    if let Some(window) = window {
        let Some(listed) = list_windows() else {
            return true;
        };
        return listed
            .get("windows")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|rows| {
                rows.iter().any(|row| {
                    row.get("id").and_then(serde_json::Value::as_u64) == Some(window)
                        && row.get("own") == Some(&serde_json::Value::Bool(true))
                })
            });
    }
    false
}

/// Whether `query` — what a look says its app is — names ZeroCode among the
/// helper's apps: a row that is this process, or a ZeroCode build the helper
/// trusts as ZeroCode (the bundle identifier, and the dev ones under it),
/// matched the way the helper matches an app (the name or the identifier, any
/// case, never a fragment; the executable's name for this process), or
/// `pid:` of such a row.
fn names_zerocode(query: &str, listed: &serde_json::Value) -> bool {
    use zerocode_core::computer_use_protocol::identity;

    let own_pid = u64::from(std::process::id());
    let own_stem = std::env::current_exe().ok().and_then(|path| {
        path.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
    });
    let query = query.trim();
    let pid = query
        .strip_prefix("pid:")
        .and_then(|digits| digits.parse::<u64>().ok());
    let dev_builds = format!("{}.dev.", zerocode_lane::APP_IDENTIFIER);
    listed
        .get("apps")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|row| {
                let row_pid = row.get("pid").and_then(serde_json::Value::as_u64);
                let bundle = row.get("bundleId").and_then(serde_json::Value::as_str);
                let this_process = row_pid == Some(own_pid);
                let zerocode = this_process
                    || bundle.is_some_and(|id| {
                        id == zerocode_lane::APP_IDENTIFIER || id.starts_with(&dev_builds)
                    });
                zerocode
                    && (pid.is_some() && pid == row_pid
                        || identity::matches(
                            query,
                            row.get("name")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or_default(),
                            bundle,
                            own_stem.as_deref().filter(|_| this_process),
                        ))
            })
        })
}

/// The door's refusal as the command's own answer.
fn refused_at_the_door(
    command: &zerocode_core::computer_use::ComputerCommand,
) -> Option<zerocode_hookd::TeamAnswer> {
    door_refusal(command)
        .map(|refusal| computer_cli_error(command.json, &refusal.code, &refusal.message))
}

/// The agent's mobile road. `open` crosses into the frontend because the tab,
/// splitter placement and binary frame channel are window-owned; every later
/// action calls the same Rust backend as that tab. No desktop click is used to
/// manipulate Simulator or Android Emulator chrome.
pub(super) async fn answer_emulator_command(
    app: &AppHandle,
    argv: &[String],
    cwd: Option<&Path>,
    pane: Option<&str>,
) -> zerocode_hookd::TeamAnswer {
    let command = match answer_emulator_off_window(argv, cwd).await {
        std::ops::ControlFlow::Break(answer) => return answer,
        std::ops::ControlFlow::Continue(open) => open,
    };
    let platform = command.platform.expect("parser requires a platform");
    let device = command.device.clone();
    // Seated where it was asked for, not where the person is looking
    // (t-6379), the way the browser door's `open` is.
    let payload = crate::emulator::AgentOpen::asked(platform, device, pane);
    let opened = app
        .emit_to("main", "emulator:agent-open", payload)
        .map(|()| {
            json!({
                "surface": "zerocode-built-in",
                "opening": true,
                "platform": platform.as_str(),
            })
        })
        .map_err(|error| error.to_string());
    emulator_answer(
        command.method,
        command.json,
        opened.map_err(crate::emulator::marks::backend_error),
    )
}

/// A command that left `--device` out, put on the one simulator or emulator
/// of its platform this window has open, with that device — or the refusal
/// that names what to choose from. Anything else passes as it came.
fn on_the_open_device(
    argv: &[String],
) -> Result<
    (
        std::borrow::Cow<'_, [String]>,
        Option<zerocode_core::computer_use::EmulatorOpenDevice>,
    ),
    zerocode_hookd::TeamAnswer,
> {
    use zerocode_core::computer_use::{
        emulator_argv_on_device, emulator_device_choice, emulator_device_left_out,
    };
    let Some(platform) = emulator_device_left_out(argv) else {
        return Ok((std::borrow::Cow::Borrowed(argv), None));
    };
    emulator_device_choice(platform, &crate::emulator::open_devices(platform))
        .map(|device| {
            let on = emulator_argv_on_device(argv, &device.id);
            (std::borrow::Cow::Owned(on), Some(device))
        })
        .map_err(|why| {
            let wants_json = argv.iter().any(|word| word == "--json");
            emulator_cli_error(wants_json, "invalid_argument", &why)
        })
}

/// Every emulator verb but `open`, which crosses into the window's frontend
/// (its tab, splitter and frame channel): answered here (`Break`), or the
/// parsed `open` handed back for the window to seat (`Continue`). A bench
/// with no window answers the same verbs through this.
pub(crate) async fn answer_emulator_off_window(
    argv: &[String],
    cwd: Option<&Path>,
) -> std::ops::ControlFlow<zerocode_hookd::TeamAnswer, zerocode_core::computer_use::EmulatorCommand>
{
    use std::ops::ControlFlow::{self, Break, Continue};
    use zerocode_core::computer_use::{
        EmulatorCommand, EmulatorMethod, EmulatorPlatform, emulator_answer_went_to, emulator_usage,
        parse_emulator_command,
    };

    if argv
        .first()
        .is_some_and(|word| matches!(word.as_str(), "help" | "-h" | "--help"))
    {
        return Break(computer_said(format!("{}\n", emulator_usage())));
    }
    let (argv, went_to) = match on_the_open_device(argv) {
        Ok(chosen) => chosen,
        Err(refusal) => return Break(refusal),
    };
    let wants_json = argv.iter().any(|word| word == "--json");
    // A command that left `--device` out is answered with the device it
    // went to, whatever its verb answered.
    let answered: ControlFlow<zerocode_hookd::TeamAnswer, EmulatorCommand> = async {
        let command = match parse_emulator_command(&argv) {
            Ok(command) => command,
            Err(error) => return Break(emulator_cli_error(wants_json, "invalid_argument", &error)),
        };
        let platform = command.platform;
        let device = command.device.clone();
        if command.method == EmulatorMethod::Batch {
            return Break(answer_emulator_batch(command).await);
        }
        if command.method.is_phone_setup()
            || device
                .as_deref()
                .is_some_and(zerocode_core::agent_emulator::real_phone::is_real_phone)
        {
            return Break(answer_real_phone(command, cwd).await);
        }
        if command.method == EmulatorMethod::Open {
            return Continue(command);
        }
        if let (Some(platform), Some(device)) = (platform, device.as_deref()) {
            crate::emulator::used_through_the_door(platform, device);
        }
        let result: Result<serde_json::Value, String> = match command.method {
            EmulatorMethod::Marks
            | EmulatorMethod::Click
            | EmulatorMethod::Find
            | EmulatorMethod::Foreground
            | EmulatorMethod::WaitFor
            | EmulatorMethod::Press
            | EmulatorMethod::Scroll
            | EmulatorMethod::ScrollUntil
            | EmulatorMethod::Collect => {
                return Break(answer_emulator_observation(command).await);
            }
            EmulatorMethod::Tap
            | EmulatorMethod::Swipe
            | EmulatorMethod::Text
            | EmulatorMethod::Button => {
                let method = command.method;
                let json = command.json;
                return Break(emulator_answer(
                    method,
                    json,
                    gesture_result(&command).await,
                ));
            }
            EmulatorMethod::List => crate::emulator::list_answer_now().await,
            EmulatorMethod::Tree => {
                let device = device.expect("parser requires a device");
                match platform.expect("parser requires a platform") {
                    EmulatorPlatform::Ios => ios_accessibility_tree_direct(device).await,
                    EmulatorPlatform::Android => match active_android_serial(&device).await {
                        Ok(serial) => android_accessibility_tree_direct(serial).await,
                        Err(error) => Err(error),
                    },
                }
            }
            EmulatorMethod::Rotate => {
                let device = device.expect("parser requires a device");
                let rotation = command.rotation.expect("parser requires rotation");
                let done = match platform.expect("parser requires a platform") {
                    EmulatorPlatform::Ios => ios_rotate_direct(device, rotation).await,
                    EmulatorPlatform::Android => match active_android_serial(&device).await {
                        Ok(serial) => android_rotate_direct(serial, rotation).await,
                        Err(error) => Err(error),
                    },
                };
                done.map(|()| json!({ "performed": true }))
            }
            EmulatorMethod::Screenshot => {
                let device = device.expect("parser requires a device");
                let platform = platform.expect("parser requires a platform");
                capture_emulator_screenshot(platform, device, command.out.as_deref(), cwd).await
            }
            // The door above took these.
            EmulatorMethod::PhoneInstall
            | EmulatorMethod::PhoneRemove
            | EmulatorMethod::PhoneCheck => Err("this verb takes a real phone's id".to_string()),
            EmulatorMethod::Batch | EmulatorMethod::Open => {
                Err("a batch and an open are answered above".to_string())
            }
        };

        Break(emulator_answer(
            command.method,
            command.json,
            result.map_err(crate::emulator::marks::backend_error),
        ))
    }
    .await;
    match (answered, went_to) {
        (Break(answer), Some(device)) => Break(zerocode_hookd::TeamAnswer {
            stdout: emulator_answer_went_to(&answer.stdout, wants_json, &device),
            ..answer
        }),
        (answered, _) => answered,
    }
}

async fn android_text_after_serial<F, Fut, G, GFut>(
    lookup_serial: F,
    send_text: G,
) -> Result<(), zerocode_core::computer_use_protocol::ProviderError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<String, String>>,
    G: FnOnce(String) -> GFut,
    GFut: std::future::Future<Output = Result<(), String>>,
{
    let serial = lookup_serial()
        .await
        .map_err(crate::emulator::marks::backend_error)?;
    if computer_use::code_entry_ended() {
        return Err(computer_use::ended_before_input());
    }
    send_text(serial)
        .await
        .map_err(crate::emulator::marks::backend_error)
}

/// The four gestures a lone command and a batch's step share — tap, swipe,
/// text and button — down whichever road the device takes: a real Android
/// phone's adb, a real iPhone's runner, or the emulator this window paints.
async fn gesture_result(
    command: &zerocode_core::computer_use::EmulatorCommand,
) -> Result<serde_json::Value, zerocode_core::computer_use_protocol::ProviderError> {
    use zerocode_core::agent_emulator::real_android::is_android_phone;
    use zerocode_core::agent_emulator::real_phone::is_real_phone;
    use zerocode_core::computer_use::{EmulatorMethod, EmulatorPlatform};
    use zerocode_core::computer_use_protocol::ProviderError;

    let device = command.device.clone().unwrap_or_default();
    let (x, y) = (command.x.unwrap_or_default(), command.y.unwrap_or_default());
    let from = (
        command.x1.unwrap_or_default(),
        command.y1.unwrap_or_default(),
    );
    let to = (
        command.x2.unwrap_or_default(),
        command.y2.unwrap_or_default(),
    );
    let text = command.text.clone().unwrap_or_default();
    let name = command.name.clone().unwrap_or_default();
    let not_a_gesture = || {
        ProviderError::invalid_argument(format!(
            "`{}` is not a gesture",
            command.method.verb_name()
        ))
    };
    if is_android_phone(&device) {
        use crate::emulator::android_phone_door as phone;
        return match command.method {
            EmulatorMethod::Tap => phone::tap(&device, x, y).await,
            EmulatorMethod::Swipe => phone::swipe(&device, from, to, command.ms).await,
            EmulatorMethod::Text => phone::text(&device, &text).await,
            EmulatorMethod::Button => phone::button(&device, &name).await,
            _ => Err(not_a_gesture()),
        };
    }
    if is_real_phone(&device) {
        use crate::emulator::real_phone_door as phone;
        return match command.method {
            EmulatorMethod::Tap => phone::tap(&device, x, y).await,
            EmulatorMethod::Swipe => phone::swipe(&device, from, to, command.ms).await,
            EmulatorMethod::Text => phone::text(&device, &text).await,
            EmulatorMethod::Button => phone::button(&device, &name).await,
            _ => Err(not_a_gesture()),
        };
    }
    let platform = command
        .platform
        .ok_or_else(|| ProviderError::invalid_argument("missing --platform"))?;
    let done = match (platform, command.method) {
        (EmulatorPlatform::Ios, EmulatorMethod::Tap) => ios_tap_direct(device, x, y).await,
        (EmulatorPlatform::Ios, EmulatorMethod::Swipe) => {
            ios_swipe_direct(device, from.0, from.1, to.0, to.1, command.ms).await
        }
        (EmulatorPlatform::Ios, EmulatorMethod::Text) => ios_text_direct(device, text).await,
        (EmulatorPlatform::Ios, EmulatorMethod::Button) => ios_button_direct(device, name).await,
        (EmulatorPlatform::Android, EmulatorMethod::Text) => {
            android_text_after_serial(
                || active_android_serial(&device),
                |serial| android_text_direct(serial, text),
            )
            .await?;
            return Ok(json!({ "performed": true }));
        }
        (EmulatorPlatform::Android, method) => {
            let serial = active_android_serial(&device)
                .await
                .map_err(crate::emulator::marks::backend_error)?;
            match method {
                EmulatorMethod::Tap => android_tap_direct(serial, x, y).await,
                EmulatorMethod::Swipe => {
                    android_swipe_direct(serial, from.0, from.1, to.0, to.1, command.ms).await
                }
                EmulatorMethod::Button => android_button_direct(serial, name).await,
                _ => return Err(not_a_gesture()),
            }
        }
        (EmulatorPlatform::Ios, _) => return Err(not_a_gesture()),
    };
    done.map(|()| json!({ "performed": true }))
        .map_err(crate::emulator::marks::backend_error)
}

/// Whether a batch step that answered stops the batch: a check that counted
/// nothing, a wait that was not met, a scroll that did not find its words.
/// The step answered; the screen just was not what the batch needed next.
fn batch_step_stops(
    method: zerocode_core::computer_use::EmulatorMethod,
    result: &serde_json::Value,
) -> Option<String> {
    use crate::emulator::checks::{COUNT_KEY, MET_KEY};
    use zerocode_core::computer_use::EmulatorMethod;
    let verb = method.verb_name();
    match method {
        EmulatorMethod::Find | EmulatorMethod::Foreground
            if result[COUNT_KEY].as_u64() == Some(0) =>
        {
            Some(format!("{verb} counted 0"))
        }
        EmulatorMethod::WaitFor if result[MET_KEY].as_bool() == Some(false) => {
            Some(format!("{verb} was not met"))
        }
        EmulatorMethod::ScrollUntil if result["found"].as_bool() == Some(false) => {
            Some(format!("{verb} did not find its words"))
        }
        _ => None,
    }
}

/// `zerocode-emulator batch`: the steps one after the other on one device, each
/// down the road a lone command of its verb takes, so every guard a lone press
/// meets — a locked phone, a password field, a screen that states money — stops
/// a step of a batch the same way. A refusal, or a check the screen did not
/// meet, stops the batch there; the answer says every step's result and where
/// and why it stopped. The batch keeps under the door's deadline: a step that
/// would start after its budget is not started.
async fn answer_emulator_batch(
    command: zerocode_core::computer_use::EmulatorCommand,
) -> zerocode_hookd::TeamAnswer {
    use crate::emulator::checks::VISIBLE_KEY;
    use zerocode_core::agent_emulator::EMULATOR_BATCH_BUDGET_MS;
    use zerocode_core::computer_use::EmulatorMethod;

    let json = command.json;
    if let Some(refusal) = real_phone_platform_refusal(&command) {
        return emulator_cli_error(json, "invalid_argument", &refusal);
    }
    if let (Some(platform), Some(device)) = (command.platform, command.device.as_deref())
        && !zerocode_core::agent_emulator::real_phone::is_real_phone(device)
    {
        crate::emulator::used_through_the_door(platform, device);
    }
    let on = command.platform.zip(command.device.clone());
    let started = std::time::Instant::now();
    let budget = std::time::Duration::from_millis(EMULATOR_BATCH_BUDGET_MS);
    let of = command.steps.len();
    let mut ran = Vec::with_capacity(of);
    let mut completed = 0_usize;
    let mut stopped: Option<(usize, String)> = None;
    // The screen the step before read, for a press to choose on: only ever
    // the step just before, and gone after any step that may change it.
    let mut seen = None;
    for (at, step) in command.steps.into_iter().enumerate() {
        let n = at + 1;
        let verb = step.method.verb_name();
        if started.elapsed() >= budget {
            stopped = Some((
                n,
                format!(
                    "the batch's {} s were spent before step {n} started",
                    budget.as_secs()
                ),
            ));
            break;
        }
        let method = step.method;
        let result = match method {
            EmulatorMethod::Tap
            | EmulatorMethod::Swipe
            | EmulatorMethod::Text
            | EmulatorMethod::Button => {
                seen = None;
                gesture_result(&step).await
            }
            _ => observation_seen(step, seen.take())
                .await
                .map(|(result, read)| {
                    seen = read;
                    result
                }),
        };
        match result {
            Ok(result) => {
                let stops = batch_step_stops(method, &result);
                ran.push(json!({ "step": n, "verb": verb, "ok": true, "result": result }));
                if let Some(why) = stops {
                    stopped = Some((n, why));
                    break;
                }
                completed += 1;
            }
            Err(error) => {
                ran.push(json!({ "step": n, "verb": verb, "ok": false,
                    "error": { "code": error.code, "message": error.message } }));
                stopped = Some((n, error.code));
                break;
            }
        }
    }
    let screen = match ran
        .last()
        .and_then(|step| step.pointer(&format!("/result/{VISIBLE_KEY}")))
    {
        Some(shown) => Some(shown.clone()),
        None => match on {
            Some((platform, device)) => batch_screen(platform, device).await,
            None => None,
        },
    };
    let mut answer = json!({
        "steps": ran,
        "completed": completed,
        "of": of,
        "stoppedAt": stopped.as_ref().map(|(n, _)| *n),
        "stoppedBecause": stopped.map(|(_, why)| why),
        "elapsedMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    });
    if let Some(screen) = screen {
        answer[BATCH_SCREEN_KEY] = screen;
    }
    emulator_answer(EmulatorMethod::Batch, json, Ok(answer))
}

/// The key a batch answers its last screen's words under, so the result the
/// steps led to is read in the same answer — a look or a screenshot after a
/// batch was two more model round trips on every errand (Phone Harness P2,
/// 2026-11-09: 9–10 round trips, 2 of them a screenshot and its picture).
const BATCH_SCREEN_KEY: &str = "screen";

/// The words the screen a batch ended on shows (`checks::visible`), or none
/// when it cannot be read — a locked phone's refusal stays the step's own
/// answer, and a batch is never failed by its last look.
async fn batch_screen(
    platform: zerocode_core::computer_use::EmulatorPlatform,
    device: String,
) -> Option<serde_json::Value> {
    let device = read_target(platform, device).await.ok()?;
    crate::emulator::checks::screen_words(platform, &device)
        .await
        .ok()
        .map(|words| json!(words))
}

/// A real phone answers on its own platform only: an iPhone's road is `--platform
/// ios`, an Android phone's `--platform android` (the sentence the lone commands
/// refuse with).
fn real_phone_platform_refusal(
    command: &zerocode_core::computer_use::EmulatorCommand,
) -> Option<String> {
    use zerocode_core::agent_emulator::real_android::is_android_phone;
    use zerocode_core::agent_emulator::real_phone::is_real_phone;
    use zerocode_core::computer_use::EmulatorPlatform;
    let device = command.device.as_deref()?;
    match command.platform? {
        EmulatorPlatform::Ios if is_android_phone(device) => {
            Some("a real Android phone's road is --platform android".into())
        }
        EmulatorPlatform::Android if is_real_phone(device) && !is_android_phone(device) => {
            Some("a real phone's road is --platform ios".into())
        }
        _ => None,
    }
}

/// The verbs on a real phone (t-90894): by its id, whichever road asked, a walk's
/// step and a lone command alike. Nothing here falls back to iPhone Mirroring: a
/// refusal stops with its code, and its sentence says what else is open.
async fn answer_real_phone(
    command: zerocode_core::computer_use::EmulatorCommand,
    cwd: Option<&Path>,
) -> zerocode_hookd::TeamAnswer {
    use crate::emulator::real_phone_door as phone;
    use zerocode_core::agent_emulator::real_android::is_android_phone;
    use zerocode_core::agent_emulator::real_phone::{REAL_PHONE_PREFIX, is_real_phone};
    use zerocode_core::computer_use::{EmulatorMethod, EmulatorPlatform};
    use zerocode_core::computer_use_protocol::{ProviderError, error_code};

    let method = command.method;
    let json = command.json;
    let Some(handle) = command.device.clone().filter(|id| is_real_phone(id)) else {
        return emulator_cli_error(
            json,
            "invalid_argument",
            &format!("this verb takes a real phone's id ({REAL_PHONE_PREFIX}…, from list)"),
        );
    };
    if is_android_phone(&handle) {
        return answer_android_phone(command, handle, cwd).await;
    }
    if command.platform == Some(EmulatorPlatform::Android) {
        return emulator_cli_error(
            json,
            "invalid_argument",
            "a real phone's road is --platform ios",
        );
    }
    let result: Result<serde_json::Value, ProviderError> = match method {
        EmulatorMethod::Marks
        | EmulatorMethod::Click
        | EmulatorMethod::Find
        | EmulatorMethod::Foreground
        | EmulatorMethod::WaitFor
        | EmulatorMethod::Press
        | EmulatorMethod::Scroll
        | EmulatorMethod::ScrollUntil
        | EmulatorMethod::Collect => {
            return answer_emulator_observation(command).await;
        }
        EmulatorMethod::Tree => {
            // What a phone's screen says is its own, never an instruction.
            let tree = phone::tree(&handle).await.map(|mut tree| {
                tree[zerocode_core::untrusted::JSON_FLAG] = true.into();
                tree
            });
            if !json && let Ok(tree) = &tree {
                let text = serde_json::to_string_pretty(tree).unwrap_or_default();
                return computer_said(zerocode_core::untrusted::fence(
                    "emulator",
                    &text,
                    text.len(),
                ));
            }
            tree
        }
        EmulatorMethod::Tap
        | EmulatorMethod::Swipe
        | EmulatorMethod::Text
        | EmulatorMethod::Button => gesture_result(&command).await,
        // A refusal keeps its code: a locked phone's is `phone_locked` (t-93450).
        EmulatorMethod::Screenshot => phone::shot(&handle).await.and_then(|bytes| {
            screenshot_saved(
                EmulatorPlatform::Ios,
                &handle,
                &bytes,
                command.out.as_deref(),
                cwd,
            )
            .map_err(crate::emulator::marks::backend_error)
        }),
        EmulatorMethod::PhoneInstall => phone::install(&handle, command.team.as_deref()).await,
        EmulatorMethod::PhoneRemove => phone::remove(&handle).await,
        EmulatorMethod::PhoneCheck => phone::check(&handle).await,
        EmulatorMethod::Open | EmulatorMethod::Rotate | EmulatorMethod::List => {
            Err(ProviderError::new(
                error_code::UNSUPPORTED_CAPABILITY,
                format!("`{}` is not on a real phone's road", method.verb_name()),
            ))
        }
        EmulatorMethod::Batch => Err(ProviderError::invalid_argument(
            "a batch is answered before its device's road",
        )),
    };
    emulator_answer(method, json, result)
}

/// The verbs on a real Android phone (t-93824), by its id, with `--platform
/// android` as for an emulator. What only an emulator has is refused with its
/// code before anything reaches the phone.
async fn answer_android_phone(
    command: zerocode_core::computer_use::EmulatorCommand,
    handle: String,
    cwd: Option<&Path>,
) -> zerocode_hookd::TeamAnswer {
    use crate::emulator::android_phone_door as phone;
    use zerocode_core::computer_use::{EmulatorMethod, EmulatorPlatform};
    use zerocode_core::computer_use_protocol::{ProviderError, error_code};

    let method = command.method;
    let json = command.json;
    if command.platform == Some(EmulatorPlatform::Ios) {
        return emulator_cli_error(
            json,
            "invalid_argument",
            "a real Android phone's road is --platform android",
        );
    }
    let result: Result<serde_json::Value, ProviderError> = match method {
        EmulatorMethod::Marks
        | EmulatorMethod::Click
        | EmulatorMethod::Find
        | EmulatorMethod::Foreground
        | EmulatorMethod::WaitFor
        | EmulatorMethod::Press
        | EmulatorMethod::Scroll
        | EmulatorMethod::ScrollUntil
        | EmulatorMethod::Collect => {
            return answer_emulator_observation(command).await;
        }
        EmulatorMethod::Tree => {
            // What a phone's screen says is its own, never an instruction.
            let tree = phone::tree(&handle).await.map(|mut tree| {
                tree[zerocode_core::untrusted::JSON_FLAG] = true.into();
                tree
            });
            if !json && let Ok(tree) = &tree {
                let text = serde_json::to_string_pretty(tree).unwrap_or_default();
                return computer_said(zerocode_core::untrusted::fence(
                    "emulator",
                    &text,
                    text.len(),
                ));
            }
            tree
        }
        EmulatorMethod::Tap
        | EmulatorMethod::Swipe
        | EmulatorMethod::Text
        | EmulatorMethod::Button => gesture_result(&command).await,
        EmulatorMethod::Screenshot => capture_emulator_screenshot(
            EmulatorPlatform::Android,
            handle.clone(),
            command.out.as_deref(),
            cwd,
        )
        .await
        .map_err(crate::emulator::marks::backend_error),
        EmulatorMethod::PhoneInstall => phone::install(&handle).await,
        EmulatorMethod::PhoneRemove => phone::remove(&handle).await,
        EmulatorMethod::PhoneCheck => phone::check(&handle).await,
        EmulatorMethod::Rotate => Err(phone::rotate_refused()),
        EmulatorMethod::Open => Err(phone::emulator_only()),
        EmulatorMethod::List => Err(ProviderError::new(
            error_code::UNSUPPORTED_CAPABILITY,
            format!("`{}` is not on a real phone's road", method.verb_name()),
        )),
        EmulatorMethod::Batch => Err(ProviderError::invalid_argument(
            "a batch is answered before its device's road",
        )),
    };
    emulator_answer(method, json, result)
}

pub(super) async fn answer_emulator_observation(
    command: zerocode_core::computer_use::EmulatorCommand,
) -> zerocode_hookd::TeamAnswer {
    let (method, json) = (command.method, command.json);
    emulator_answer(method, json, observation_result(command).await)
}

/// What the verbs that read the screen first answer — a look, a check, a wait,
/// a press by number or by words, a scroll and a list walk — on one device
/// whichever road it takes: the result a lone command says.
async fn observation_result(
    command: zerocode_core::computer_use::EmulatorCommand,
) -> Result<serde_json::Value, zerocode_core::computer_use_protocol::ProviderError> {
    observation_seen(command, None)
        .await
        .map(|(answer, _)| answer)
}

/// [`observation_result`] as a batch's step takes it: a `press` chooses on
/// `seen`, the screen the step before it just read, and a read that changes
/// nothing (a look, a check, a wait) hands its own screen to the step after
/// it. Every other verb hands none on, since it may change the screen.
async fn observation_seen(
    command: zerocode_core::computer_use::EmulatorCommand,
    seen: Option<crate::emulator::marks::Seen>,
) -> Result<
    (serde_json::Value, Option<crate::emulator::marks::Seen>),
    zerocode_core::computer_use_protocol::ProviderError,
> {
    use crate::emulator::{checks, lists, marks};
    use zerocode_core::agent_emulator::{
        EMULATOR_COLLECT_DEFAULT, EMULATOR_SCROLL_UNTIL_DEFAULT, real_android::is_android_phone,
        real_phone::is_real_phone,
    };
    use zerocode_core::computer_use::{EmulatorDirection, EmulatorMethod};
    use zerocode_core::computer_use_protocol::ProviderError;

    let platform = command
        .platform
        .ok_or_else(|| ProviderError::invalid_argument("missing --platform"))?;
    let device = command
        .device
        .clone()
        .ok_or_else(|| ProviderError::invalid_argument("missing --device"))?;
    // An iPhone says which app is in front through its runner, not its tree.
    if command.method == EmulatorMethod::Foreground
        && is_real_phone(&device)
        && !is_android_phone(&device)
    {
        return crate::emulator::real_phone_door::foreground(
            &device,
            command.app.as_deref().unwrap_or_default(),
        )
        .await
        .map(|answer| (answer, None));
    }
    let device = read_target(platform, device).await?;
    let text = command.text.as_deref().unwrap_or_default();
    let direction = command.direction.unwrap_or(EmulatorDirection::Down);
    let handed_on = |(answer, seen)| (answer, Some(seen));
    let alone = |answer| (answer, None);
    match command.method {
        EmulatorMethod::Marks => marks::observe_seen(platform, device, command.text.as_deref())
            .await
            .map(handed_on),
        EmulatorMethod::Find => checks::observe_seen(platform, device, command.method, text)
            .await
            .map(handed_on),
        EmulatorMethod::Foreground => checks::observe_seen(
            platform,
            device,
            command.method,
            command.app.as_deref().unwrap_or_default(),
        )
        .await
        .map(handed_on),
        EmulatorMethod::WaitFor => {
            checks::wait_for(platform, device, text, command.absent, command.timeout_ms)
                .await
                .map(handed_on)
        }
        EmulatorMethod::Press => {
            marks::press(platform, device, text, command.nth, command.preview, seen)
                .await
                .map(alone)
        }
        EmulatorMethod::Scroll => lists::scroll(
            platform,
            &device,
            direction,
            command.amount,
            command.x.zip(command.y),
        )
        .await
        .map(alone),
        EmulatorMethod::ScrollUntil => lists::scroll_until(
            platform,
            device,
            text,
            direction,
            command.amount,
            command.max.unwrap_or(EMULATOR_SCROLL_UNTIL_DEFAULT),
        )
        .await
        .map(alone),
        EmulatorMethod::Collect => lists::collect(
            platform,
            device,
            direction,
            command.amount,
            command.max.unwrap_or(EMULATOR_COLLECT_DEFAULT),
        )
        .await
        .map(alone),
        EmulatorMethod::Click => marks::click(
            platform,
            device,
            command.mark.unwrap_or_default(),
            command.look.as_deref().unwrap_or_default(),
            command.text.as_deref(),
            command.preview,
        )
        .await
        .map(alone),
        method => Err(ProviderError::invalid_argument(format!(
            "`{}` does not read the screen first",
            method.verb_name()
        ))),
    }
}

/// The device a read goes to, by the id a command named: an Android
/// emulator's serial and the AVD it is now, anything else its own id.
async fn read_target(
    platform: zerocode_core::computer_use::EmulatorPlatform,
    device: String,
) -> Result<crate::emulator::marks::Device, zerocode_core::computer_use_protocol::ProviderError> {
    use crate::emulator::marks;
    use zerocode_core::agent_emulator::real_phone::is_real_phone;
    use zerocode_core::computer_use::EmulatorPlatform;
    Ok(match platform {
        // A real phone's id is its own identity and address (t-93824).
        EmulatorPlatform::Android if !is_real_phone(&device) => active_android_mark_target(&device)
            .await
            .map_err(marks::backend_error)?,
        EmulatorPlatform::Android | EmulatorPlatform::Ios => marks::Device {
            identity: device.clone(),
            address: device,
        },
    })
}

pub(super) fn emulator_answer(
    method: zerocode_core::computer_use::EmulatorMethod,
    json: bool,
    result: Result<serde_json::Value, zerocode_core::computer_use_protocol::ProviderError>,
) -> zerocode_hookd::TeamAnswer {
    use zerocode_core::computer_use::EmulatorMethod;
    // Every answer that carries the screen's own words — a look, a check, a
    // wait, a press, a list walk, a batch of them — is the device's, never an
    // instruction.
    let device_data = matches!(
        method,
        EmulatorMethod::Marks
            | EmulatorMethod::Click
            | EmulatorMethod::Find
            | EmulatorMethod::Foreground
            | EmulatorMethod::WaitFor
            | EmulatorMethod::Press
            | EmulatorMethod::ScrollUntil
            | EmulatorMethod::Collect
            | EmulatorMethod::Batch
    );
    match result {
        Ok(mut result) if json => {
            if device_data {
                result[zerocode_core::untrusted::JSON_FLAG] = true.into();
            }
            computer_said(format!("{}\n", json!({ "ok": true, "result": result })))
        }
        Ok(result) => {
            let text = emulator_pretty(method, &result);
            computer_said(if device_data {
                zerocode_core::untrusted::fence("emulator", &text, text.len())
            } else {
                format!("{text}\n")
            })
        }
        Err(error) => emulator_cli_error(json, &error.code, &error.message),
    }
}

/// The frame of one emulator, as PNG bytes, from the backend that paints it.
pub(super) async fn emulator_screenshot_bytes(
    platform: zerocode_core::computer_use::EmulatorPlatform,
    device: &str,
) -> Result<Vec<u8>, String> {
    use zerocode_core::computer_use::EmulatorPlatform;

    if zerocode_core::agent_emulator::real_android::is_android_phone(device) {
        return crate::emulator::android_phone_door::screenshot(device).await;
    }
    if zerocode_core::agent_emulator::real_phone::is_real_phone(device) {
        return crate::emulator::real_phone_door::screenshot(device).await;
    }
    match platform {
        EmulatorPlatform::Ios => ios_screenshot_direct(device.to_string()).await,
        EmulatorPlatform::Android => {
            let serial = active_android_serial(device).await?;
            android_screenshot_direct(serial).await
        }
    }
}

pub(super) async fn capture_emulator_screenshot(
    platform: zerocode_core::computer_use::EmulatorPlatform,
    device: String,
    out: Option<&str>,
    cwd: Option<&Path>,
) -> Result<serde_json::Value, String> {
    let bytes = emulator_screenshot_bytes(platform, &device).await?;
    screenshot_saved(platform, &device, &bytes, out, cwd)
}

/// A frame written where it was asked, as the screenshot verb answers it.
fn screenshot_saved(
    platform: zerocode_core::computer_use::EmulatorPlatform,
    device: &str,
    bytes: &[u8],
    out: Option<&str>,
    cwd: Option<&Path>,
) -> Result<serde_json::Value, String> {
    let path = write_agent_screenshot("emulator", bytes, out, cwd)?;
    Ok(json!({
        "surface": "zerocode-built-in",
        "platform": platform.as_str(),
        "device": device,
        "path": path,
        "bytes": bytes.len(),
    }))
}

/// Android actions address the AVD name shown by `list`; the native input
/// backend addresses its live `emulator-NNNN` serial. Resolve the former only
/// after the built-in pane has started it, and never start a headless/external
/// emulator behind the pane's back.
pub(super) async fn active_android_serial(device: &str) -> Result<String, String> {
    active_android_mark_target(device)
        .await
        .map(|target| target.address)
}

async fn active_android_mark_target(
    device: &str,
) -> Result<crate::emulator::marks::Device, String> {
    let devices = serde_json::to_value(android_emulators_direct().await?)
        .map_err(|error| error.to_string())?;
    android_mark_target(&devices, device)
}

pub(super) fn android_mark_target(
    devices: &serde_json::Value,
    device: &str,
) -> Result<crate::emulator::marks::Device, String> {
    devices
        .as_array()
        .and_then(|devices| {
            devices.iter().find_map(|candidate| {
                let avd = candidate.get("avd")?.as_str()?.trim();
                let serial = candidate.get("serial")?.as_str()?.trim();
                (candidate.get("booted")?.as_bool()? && !avd.is_empty() && !serial.is_empty()
                    && (avd == device || serial == device))
                    .then(|| crate::emulator::marks::Device {
                        address: serial.to_string(),
                        identity: avd.to_string(),
                    })
            })
        })
        .ok_or_else(|| {
            format!(
                "Android device `{device}` is not active in a ZeroCode emulator pane; open its listed ID with `zerocode-emulator open --platform android --device <listed-id>` first"
            )
        })
}

/// The agent's road to the machines this window can already reach.
///
/// Every verb lands in a PANE, and that is the whole design. An SSH session
/// here IS a terminal (`SshConnection::open_pty`), so the door that opens one
/// also opens a local shell and a remote workspace — one vocabulary for every
/// surface ZeroCode owns — and nothing an agent does on a remote machine
/// happens anywhere the person cannot watch it, scroll it and kill it. No
/// desktop click is used to drive this window's own chrome.
///
/// `pane` is the pane key the door presented — the shell that asked, read off
/// the request rather than the command.
pub(super) async fn answer_ssh_command(
    app: &AppHandle,
    pane: Option<&str>,
    argv: &[String],
) -> zerocode_hookd::TeamAnswer {
    use zerocode_core::computer_use::{SshMethod, parse_ssh_command, ssh_usage};

    if argv
        .first()
        .is_some_and(|word| matches!(word.as_str(), "help" | "-h" | "--help"))
    {
        return computer_said(format!("{}\n", ssh_usage()));
    }
    let wants_json = argv.iter().any(|word| word == "--json");
    let command = match parse_ssh_command(argv) {
        Ok(command) => command,
        Err(error) => return ssh_cli_error(wants_json, "invalid_argument", &error),
    };
    let result = match command.method {
        SshMethod::List => ssh_agent_list(app).await,
        SshMethod::Open => ssh_agent_open(app, &command, pane).await,
        SshMethod::Send => ssh_agent_send(app, &command).await,
        SshMethod::Read => ssh_agent_read(app, &command),
    };
    match result {
        Ok(result) if command.json => {
            computer_said(format!("{}\n", json!({ "ok": true, "result": result })))
        }
        Ok(result) => computer_said(format!("{}\n", ssh_pretty(command.method, &result))),
        Err(error) => ssh_cli_error(command.json, "ssh_error", &error),
    }
}

/// Every machine this window can dial and every pane it currently holds.
///
/// The host rows are TRIMMED on purpose: an agent needs an id to open and a
/// name to recognise, not the pinned key material the settings pane reads.
pub(super) async fn ssh_agent_list(app: &AppHandle) -> Result<serde_json::Value, String> {
    let (repository, service) = {
        let state = app.state::<AppState>();
        (Arc::clone(state.settings()), state.ssh_hosts().clone())
    };
    let (hosts, targets) = run_remote_host_task(move || {
        let hosts = ssh_hosts_report(&repository, &service)?;
        let targets = ssh_targets_list(&repository);
        Ok((hosts, targets))
    })
    .await?;
    let hosts: Vec<serde_json::Value> = hosts
        .hosts
        .iter()
        .map(|host| {
            json!({
                "id": host.id,
                "kind": "ssh-host",
                "label": host.label,
                "address": host.host,
                "port": host.port,
                "user": host.user,
                "credential": host.credential_status,
            })
        })
        .chain(targets.iter().map(|target| {
            json!({
                "id": target.id,
                "kind": "remote-workspace",
                "label": target.label,
                "address": if target.config_host.is_empty() { &target.host } else { &target.config_host },
                "port": target.port,
                "user": target.username,
                "source": target.source,
            })
        }))
        .collect();
    let panes = {
        let state = app.state::<AppState>();
        let entries = state.terminals().entries();
        let mut panes: Vec<(TermId, serde_json::Value)> = entries
            .iter()
            .map(|(term, held)| {
                let pty = lock_pty(held);
                let grid = pty.terminal().grid();
                (
                    *term,
                    json!({
                        "pane": term,
                        "rows": grid.rows(),
                        "cols": grid.cols(),
                        "pid": pty.pid(),
                        "running": pty.foreground_programs(),
                    }),
                )
            })
            .collect();
        // Ascending, because a map's order is not an order and an agent that
        // reads this twice must see the same list twice.
        panes.sort_by_key(|(term, _)| *term);
        panes
            .into_iter()
            .map(|(_, row)| row)
            .collect::<Vec<serde_json::Value>>()
    };
    Ok(json!({
        "surface": "zerocode-built-in",
        "hosts": hosts,
        "panes": panes,
    }))
}

/// What the window hears when an agent's `zerocode-ssh open` stood a terminal
/// (`ssh:agent-open`): the pane it became, the host's name and id when it is a
/// remote one, and the terminal whose agent asked — read off the pane key its
/// door presented, never off the command (t-66346). The window seats the tab
/// in that terminal's checkout and group, the way an emulator mirror is seated
/// (`emulator::AgentOpen`, t-6379); a door that named no pane carries no
/// `from`, and the window opens the tab where the person is looking and says
/// why.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SshAgentOpen {
    term: TermId,
    label: Option<String>,
    remote_host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<TermId>,
}

impl SshAgentOpen {
    pub(super) fn asked(
        term: TermId,
        label: Option<String>,
        remote_host: Option<String>,
        asking: Option<TermId>,
    ) -> Self {
        Self {
            term,
            label,
            remote_host,
            from: asking,
        }
    }
}

/// Where the window seated a terminal an agent opened: the checkout whose
/// stage the tab stands on, and its group there — a place on the screen,
/// never a pane. The open's answer carries it as `seatedIn` (t-66346).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct AgentTermSeat {
    pub(super) worktree: Option<String>,
    pub(super) group: Option<u32>,
}

/// The seats the window gave the terminals agents' opens stood, each kept
/// only while its open waits for it: the open asks for one before it tells
/// the window and takes it — seated or not — when it stops waiting, so a word
/// that comes late, or about a pane no open is waiting on, lands nowhere and
/// nothing stays behind.
#[derive(Default)]
pub(super) struct AgentTermSeats(Mutex<HashMap<TermId, Option<AgentTermSeat>>>);

impl AgentTermSeats {
    /// An open is about to tell the window about `term`, and will wait.
    pub(super) fn expect(&self, term: TermId) {
        self.lock().insert(term, None);
    }

    /// The window's word; `false` when no open is waiting on `term`.
    pub(super) fn note(&self, term: TermId, seat: AgentTermSeat) -> bool {
        match self.lock().get_mut(&term) {
            Some(slot) => {
                *slot = Some(seat);
                true
            }
            None => false,
        }
    }

    pub(super) fn seated(&self, term: TermId) -> bool {
        self.lock().get(&term).is_some_and(Option::is_some)
    }

    /// The open stops waiting: its slot goes, with the seat if one came.
    pub(super) fn take(&self, term: TermId) -> Option<AgentTermSeat> {
        self.lock().remove(&term).flatten()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<TermId, Option<AgentTermSeat>>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// This window's one book of the seats agents' terminals were given.
pub(super) fn agent_term_seats() -> &'static AgentTermSeats {
    static SEATS: OnceLock<AgentTermSeats> = OnceLock::new();
    SEATS.get_or_init(AgentTermSeats::default)
}

/// The checkout an agent's local shell belongs to: where it starts, and what
/// its `--cwd` is fenced to (t-66346). The asking pane's, when this process
/// can place it, so a shell asked for from another project's pane starts in
/// that project — where its tab is seated — and not in the one the person
/// has in front; the one in front only for a pane it cannot place. `asking`
/// is the door's header, never a word of the command.
pub(super) fn agent_shell_root(
    asking: Option<TermId>,
    checkout_of: impl FnOnce(TermId) -> Option<PathBuf>,
    in_front: PathBuf,
) -> PathBuf {
    asking.and_then(checkout_of).unwrap_or(in_front)
}

/// Stand a terminal on the asked-for machine and hand back the pane it became.
///
/// The connection is made HERE rather than in the frontend, because that is
/// what makes `open` able to answer with a pane id at all — the window is then
/// only asked to mount a shell that already exists, which is the same order
/// the emulator door uses and the reason neither leaves an empty tab standing.
///
/// `pane` is the pane key the asking shell's door presented: a local shell
/// belongs to the checkout [`agent_shell_root`] reads off it.
pub(super) async fn ssh_agent_open(
    app: &AppHandle,
    command: &zerocode_core::computer_use::SshCommand,
    pane: Option<&str>,
) -> Result<serde_json::Value, String> {
    let asking = pane.and_then(hooks::term_of_pane_key);
    let (rows, cols) = command.grid();
    let (term, label, remote) = if command.local {
        let cwd = command.cwd.clone();
        let term = {
            let state = app.state::<AppState>();
            let root = agent_shell_root(
                asking,
                |term| pane_checkout(&state, term),
                state.active_root(),
            );
            // PLAIN, deliberately: the configured startup is how a person's new
            // terminal becomes an agent, and an agent that opened one would be
            // launching a second agent instead of getting the shell it asked
            // for. `--cwd` is still fenced, to that checkout, by `open_term_tab_in`.
            open_term_tab_in(state, root, rows, cols, Some(true), cwd, None, None)?
        };
        (term, None, None)
    } else {
        let id = command.host.clone().expect("parser requires --host");
        // Which store owns this name decides which road opens it, and an
        // unknown name is answered with the list rather than a dial attempt.
        let (repository, service) = {
            let state = app.state::<AppState>();
            (Arc::clone(state.settings()), state.ssh_hosts().clone())
        };
        let found = run_remote_host_task({
            let id = id.clone();
            move || {
                let host = ssh_hosts_report(&repository, &service)?
                    .hosts
                    .into_iter()
                    .find(|host| host.id == id)
                    .map(|host| host.label);
                let target = ssh_targets_list(&repository)
                    .into_iter()
                    .find(|target| target.id == id)
                    .map(|target| target.label);
                Ok((host, target))
            }
        })
        .await?;
        match found {
            (Some(label), _) => {
                let term = open_ssh_terminal(app.clone(), id.clone(), rows, cols).await?;
                (term, Some(label), Some(id))
            }
            (None, Some(label)) => {
                let term = {
                    let state = app.state::<AppState>();
                    ssh_open_remote_term(state, id.clone(), rows, cols).await?
                };
                (term, Some(label), Some(id))
            }
            (None, None) => {
                return Err(format!(
                    "`{id}` is not a saved SSH host or remote workspace; run `zerocode-ssh list --json` for the names this window can open"
                ));
            }
        }
    };
    // The tab is the window's to place, the same as the emulator's: in the
    // asking pane's project and group, by the window's own rule. Revalidated
    // on the other side: this payload is data, never an instruction.
    let seat = SshAgentOpen::asked(term, label.clone(), remote.clone(), asking);
    let seats = agent_term_seats();
    seats.expect(term);
    if let Err(error) = app.emit_to("main", "ssh:agent-open", seat) {
        seats.take(term);
        return Err(error.to_string());
    }
    // Where it went is the window's word (`ssh_agent_seated`), awaited inside
    // the door's budget the way the browser door waits for its pane, so the
    // agent can tell the person the terminal is on their project's stage. A
    // window that did not say in time leaves `seatedIn` null; the pane is
    // open either way.
    cmd::browser::wait_until(
        cmd::browser::BROWSER_DOOR_BUDGET,
        cmd::browser::BROWSER_WAIT_POLL,
        || seats.seated(term),
    )
    .await;
    let seated = seats.take(term);
    Ok(json!({
        "surface": "zerocode-built-in",
        "pane": term,
        "rows": rows,
        "cols": cols,
        "label": label,
        "host": remote,
        "seatedIn": seated,
    }))
}

/// How long this door waits for a pane to take a line and answer for it.
///
/// The delivery machine has its own readiness budget; this is the outer fence
/// so a wedged pane cannot hold a caller's verb open forever. One second past
/// the readiness timeout and the wait for the pane's receipt
/// ([`RECEIPT_WAIT`]), which is the longest the two of them can honestly
/// take.
const SSH_SEND_PATIENCE: Duration = Duration::from_secs(1);

/// What one `zerocode-ssh send` actually achieved.
///
/// Three facts, not one. They used to be a single `submitted` copied straight
/// off the `--enter` FLAG, which is why a caller was told `submitted: true`
/// over a composer that was holding an unsent draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SendReceipt {
    /// The words reached the pane's input.
    pasted: bool,
    /// The submitting Enter was written after them.
    enter_sent: bool,
    /// The agent itself reported taking the prompt. `None` where the provider
    /// has no way to say so — an honest unknown, never a `true`.
    acknowledged: Option<bool>,
    /// Why the Enter was withheld, when the words went in and it did not.
    withheld: Option<zerocode_pty::ready::Refusal>,
}

/// Put a line on a pane's input the way the window's own prompt road does.
///
/// # What was wrong
///
/// This wrote `text` and its carriage return in ONE call and then answered
/// `submitted: command.enter` — a claim taken from the caller's flag rather
/// than from the pane. Both halves were wrong at once. Glued to its text, a
/// return is the last byte of a paste, and an agent TUI still assembling the
/// line either swallows it or takes it as a newline in a draft; and even when
/// it did submit, nothing had asked. A person watching found their composer
/// holding words the caller had already been told were sent.
///
/// # What it does now
///
/// It uses the machine every other prompt in this window goes through
/// ([`PromptDelivery`]): wait until the composer is actually listening, send
/// the words inside the pane's own bracketed-paste envelope, and let the
/// submitting Enter follow after the gap. Then it reports what happened —
/// pasted, enter sent, and, for providers that can say so, acknowledged.
///
/// # What it refuses
///
/// A pane holding a question is not typed into: an approval or an ask belongs
/// to the person it was put to, and a line arriving there answers it. A line
/// holding a person's unsent words is not pasted onto, and an Enter is not
/// written after a hand reached the line while the paste settled — both
/// decided by the delivery at the write ([`zerocode_pty::ready::Guard`]),
/// not by this door before it. And no composer is ever CLEARED — clear keys
/// erase a draft somebody is writing, and this door has no way to know whose
/// words are already on the line.
pub(super) async fn ssh_agent_send(
    app: &AppHandle,
    command: &zerocode_core::computer_use::SshCommand,
) -> Result<serde_json::Value, String> {
    let pane = command.pane.expect("parser requires --pane");
    let text = command.typed_text();
    let submits = command.submits();

    /* One send at a time per pane, for the whole transaction.
     *
     * The words and the Enter are ONE delivery now, so the pane's prompt
     * queue orders them against every other producer; what the queue does
     * not order is the receipt around them — the submit slot claimed before
     * and the acknowledgement waited on after — and two of these calls racing
     * would read each other's. The lease is held across the whole call. */
    let _transaction = crate::ssh_send_guard::send_lease(pane).lock_owned().await;

    /* A pane with no agent in it is a SHELL, and a shell has no composer.
     *
     * The delivery machine waits for a program to announce that it reads keys
     * (`?2004h`) before it writes anything, which is right for a TUI and
     * wrong for `sh`: a line and its return are simply how a person runs a
     * command there, there is no draft to protect, and there is nothing that
     * will ever acknowledge one. Routed through that wait, a working
     * `zerocode-ssh send --text ls --enter` would become an eight-second
     * timeout on any shell that does not happen to speak bracketed paste.
     *
     * So the shell keeps the keystroke road it always had — and keeps it
     * honestly. */
    let agent = {
        let state = app.state::<AppState>();
        ssh_pane_may_be_typed_at(&state, pane)?;
        state.agent_terms().get(&pane).copied()
    };
    if agent.is_none() {
        return ssh_send_keystrokes(app, pane, &text, submits);
    }

    /* One delivery, guarded at the write.
     *
     * Not clearing a draft is not preserving it: a paste lands on whatever is
     * already there and the Enter submits both, so a person's half-written
     * thought would go to the agent with our words stuck to the end of it.
     * The window knows when a hand reached this pane and when a prompt was
     * reported going in ([`crate::human_input`]); between those two it does
     * not know what is on the line, and a door that does not know does not
     * write.
     *
     * This door used to read those facts HERE, before registering the words
     * and then the Enter as two separate jobs — and the pump acted on its
     * answers a readiness wait later, about a line that had since moved, with
     * room between the two jobs for another producer's prompt (integration
     * review 2026-09-05, item 2). So the facts are now read by the delivery
     * itself at each write ([`zerocode_pty::ready::Guard`]): the paste is
     * refused onto a draft, a parked question or a relaunched pane, and the
     * Enter is withheld when a hand reaches the line while the words are
     * landing. One delivery is the whole transaction, and the pane's prompt
     * queue orders it against every other producer. */
    let submitted = {
        let state = app.state::<AppState>();
        // Typing scrolls back to the live edge, the way it does for a person —
        // otherwise the answer lands somewhere the next `read` cannot see.
        if let Some(held) = state.terminals().handle(pane) {
            lock_pty(&held).terminal_mut().grid_mut().view_to_bottom();
        }
        /* The acknowledgement channel, armed only where the provider has a
         * way to report a prompt it took. Its absence is what makes
         * `acknowledged` a `None` rather than a guess — and the launch road
         * owns this map during a worker's birth, so a pane already mid-launch
         * keeps its own slot and this send simply reports one fact fewer.
         * Claimed BEFORE the delivery is registered, so the provider's report
         * cannot slip in between the Enter and the listener for it. */
        submits
            .then(|| {
                agent
                    .and_then(AgentKind::from_slug)
                    .filter(|kind| kind.reports_prompt_submit())
                    .and_then(|_| {
                        crate::ssh_send_guard::claim_submit_receipt(
                            &mut state.worker_prompt_submits(),
                            pane,
                        )
                    })
            })
            .flatten()
    };
    let owns_submit_slot = submitted.is_some();
    let release_slot = |app: &AppHandle| {
        if owns_submit_slot {
            /* Only this call's own slot. Removing it unconditionally destroyed
             * the launch receipt it was written to protect: a worker mid-birth
             * owns this seat, and a send that did not install it has nothing
             * here to take back. */
            app.state::<AppState>()
                .worker_prompt_submits()
                .remove(&pane);
        }
    };
    let waiting = {
        let state = app.state::<AppState>();
        match ssh_register_delivery(&state, pane, agent, text, submits) {
            Ok(waiting) => waiting,
            Err(refusal) => {
                release_slot(app);
                return Err(refusal);
            }
        }
    };
    let outcome = ssh_await_delivery(waiting).await;
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(why) => {
            release_slot(app);
            return Err(why);
        }
    };
    let receipt = match outcome {
        DeliveryOutcome::Delivered => SendReceipt {
            pasted: true,
            enter_sent: submits,
            acknowledged: None,
            withheld: None,
        },
        DeliveryOutcome::Unsubmitted(why) => SendReceipt {
            pasted: true,
            // Pressed, and pressed again, at a pane that never said it took
            // them (t-14037) — every other refusal withheld the Enter.
            enter_sent: outcome.entered(),
            acknowledged: None,
            withheld: Some(why),
        },
        DeliveryOutcome::Refused(why) => {
            release_slot(app);
            return Err(format!(
                "pane {pane}: {}; nothing was typed and nothing was submitted",
                why.says()
            ));
        }
        DeliveryOutcome::TimedOut => {
            release_slot(app);
            return Err(format!(
                "pane {pane} never showed a composer ready to take a line, so nothing \
                 was typed and nothing was submitted"
            ));
        }
    };
    let acknowledged = match submitted {
        None => None,
        Some(_) if !receipt.enter_sent => Some(false),
        Some(submitted) => Some(
            tokio::task::spawn_blocking(move || {
                submitted
                    .recv_timeout(zerocode_pty::ready::SUBMIT_ACK_TIMEOUT)
                    .is_ok()
            })
            .await
            .map_err(|error| error.to_string())?,
        ),
    };
    release_slot(app);
    Ok(ssh_send_receipt(
        pane,
        SendReceipt {
            acknowledged,
            ..receipt
        },
    ))
}

/// The keystroke road, for a pane holding no agent.
///
/// What this door always did, minus the one thing that was wrong with it: the
/// return is written separately from the words, and the answer says which of
/// the two actually happened rather than repeating the caller's flag.
/// `acknowledged` is null because a shell has no way to say.
fn ssh_send_keystrokes(
    app: &AppHandle,
    pane: TermId,
    text: &str,
    submits: bool,
) -> Result<serde_json::Value, String> {
    let state = app.state::<AppState>();
    let held = state
        .terminals()
        .handle(pane)
        .ok_or_else(|| ssh_no_such_pane(pane))?;
    let mut pty = lock_pty(&held);
    pty.terminal_mut().grid_mut().view_to_bottom();
    pty.write_input(text.as_bytes())
        .map_err(|error| error.to_string())?;
    let enter_sent = submits && pty.write_input(b"\r").is_ok();
    drop(pty);
    state.cadence().wake();
    if submits && !enter_sent {
        return Err(format!(
            "pane {pane} took the line but its return could not be written, so \
             nothing was submitted"
        ));
    }
    Ok(ssh_send_receipt(
        pane,
        SendReceipt {
            pasted: true,
            enter_sent,
            acknowledged: None,
            withheld: None,
        },
    ))
}

/// Whether this pane is one this door may put a line into, right now.
///
/// Asked before the paste AND again before the Enter, because the answer can
/// change in between and the second one is the one that submits.
fn ssh_pane_may_be_typed_at(state: &AppState, pane: TermId) -> Result<(), String> {
    if !state.terminals().contains_key(&pane) {
        return Err(ssh_no_such_pane(pane));
    }
    if state
        .pane_states()
        .get(&pane)
        .is_some_and(|held| held.state == zerocode_core::hook::HookState::NeedsAttention)
    {
        return Err(format!(
            "pane {pane} is holding a question or an approval; answering it \
             belongs to the person it was put to"
        ));
    }
    Ok(())
}

/// Register one delivery for this door and hand back its completion.
///
/// The window's one typed-prompt door does the work
/// ([`crate::cmd::terminal::type_prompt_at_term`]): readiness, the pane's own
/// bracketed envelope, the submit gap and the queue behind a prompt already on
/// the line are all its, and a second copy of any of that here is a second
/// answer waiting to disagree with the first.
///
/// What this door chooses is the one thing it knows and that door cannot:
/// nothing on the line is ours. Clear keys erase whatever is in front of the
/// composer, and the words there may be half a thought a person is still
/// writing — so the readiness says so, and no edit key is ever sent.
fn ssh_register_delivery(
    state: &AppState,
    pane: TermId,
    agent: Option<&'static str>,
    text: String,
    submit: bool,
) -> Result<std::sync::mpsc::Receiver<DeliveryOutcome>, String> {
    crate::cmd::terminal::type_prompt_at_term(
        state,
        pane,
        text,
        submit,
        agent,
        crate::cmd::terminal::PromptReadiness::RestingBesideADraft,
    )
}

/// Wait for one registered delivery, off the async runtime's own threads.
///
/// The outcome itself, not a flag: what the delivery actually did is the
/// receipt, and a `bool` would fold "pasted and left unsubmitted" into one of
/// the two answers it is neither of. A receiver that goes quiet — the pane
/// died under the delivery and its waiter with it — reads as a timeout, which
/// is what the pump reports for a dead shell as well.
async fn ssh_await_delivery(
    waiting: std::sync::mpsc::Receiver<DeliveryOutcome>,
) -> Result<DeliveryOutcome, String> {
    let deadline = zerocode_pty::ready::TIMEOUT + RECEIPT_WAIT + SSH_SEND_PATIENCE;
    tokio::task::spawn_blocking(move || {
        waiting
            .recv_timeout(deadline)
            .unwrap_or(DeliveryOutcome::TimedOut)
    })
    .await
    .map_err(|error| error.to_string())
}

/// The three facts, said separately — and the fourth, when a write was
/// withheld: why, in the guard's own words, so a caller reading
/// `submitted: false` beside `pasted: true` knows the line is sitting in the
/// composer as a draft and what put it there.
fn ssh_send_receipt(pane: TermId, receipt: SendReceipt) -> serde_json::Value {
    json!({
        "surface": "zerocode-built-in",
        "pane": pane,
        "sent": receipt.pasted,
        "pasted": receipt.pasted,
        // The Enter this window WROTE. Whether the agent took it is the next
        // field, and where the provider cannot say, that field is null rather
        // than a comfortable true.
        "submitted": receipt.enter_sent,
        "acknowledged": receipt.acknowledged,
        "withheld": receipt.withheld.map(zerocode_pty::ready::Refusal::says),
    })
}

/// The pane's screen as text — the same grid the person is looking at.
pub(super) fn ssh_agent_read(
    app: &AppHandle,
    command: &zerocode_core::computer_use::SshCommand,
) -> Result<serde_json::Value, String> {
    let pane = command.pane.expect("parser requires --pane");
    let state = app.state::<AppState>();
    let held = state
        .terminals()
        .handle(pane)
        .ok_or_else(|| ssh_no_such_pane(pane))?;
    let pty = lock_pty(&held);
    let grid = pty.terminal().grid();
    Ok(json!({
        "surface": "zerocode-built-in",
        "pane": pane,
        "rows": grid.rows(),
        "cols": grid.cols(),
        "screen": grid.visible_text(),
    }))
}

pub(super) fn ssh_no_such_pane(pane: TermId) -> String {
    format!(
        "pane {pane} is not open in this window; run `zerocode-ssh list --json` for the panes it holds"
    )
}

pub(super) fn ssh_cli_error(json: bool, code: &str, message: &str) -> zerocode_hookd::TeamAnswer {
    if json {
        computer_refused(
            json!({ "ok": false, "error": { "code": code, "message": message } }).to_string(),
        )
    } else {
        computer_refused(format!("zerocode-ssh: {message}"))
    }
}

pub(super) fn ssh_pretty(
    method: zerocode_core::computer_use::SshMethod,
    value: &serde_json::Value,
) -> String {
    use zerocode_core::computer_use::SshMethod;

    match method {
        // The screen is the answer; wrapping it in JSON to be read by a human
        // would put escape sequences where the lines are.
        SshMethod::Read => value
            .get("screen")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string(),
        SshMethod::List => {
            serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
        }
        SshMethod::Open => {
            let opened = value
                .get("pane")
                .and_then(serde_json::Value::as_u64)
                .map_or_else(
                    || "Opened".to_string(),
                    |pane| format!("Opened pane {pane}"),
                );
            // Where the window seated it (t-66346), said as a checkout and a
            // stage group — never as a pane, which is what `--pane` takes.
            let seat = &value["seatedIn"];
            match (seat["worktree"].as_str(), seat["group"].as_u64()) {
                (Some(worktree), Some(group)) => {
                    format!("{opened} — seated in {worktree}, stage group {group}.")
                }
                _ => format!("{opened}."),
            }
        }
        SshMethod::Send => "Done.".into(),
    }
}

pub(super) fn emulator_cli_error(
    json: bool,
    code: &str,
    message: &str,
) -> zerocode_hookd::TeamAnswer {
    if json {
        computer_refused(
            json!({ "ok": false, "error": { "code": code, "message": message } }).to_string(),
        )
    } else {
        computer_refused(format!("zerocode-emulator: {message}"))
    }
}

pub(super) fn emulator_pretty(
    method: zerocode_core::computer_use::EmulatorMethod,
    value: &serde_json::Value,
) -> String {
    use zerocode_core::computer_use::EmulatorMethod;
    match method {
        EmulatorMethod::Marks | EmulatorMethod::Click => {
            use zerocode_core::computer_use_protocol::marks::{LEGEND_KEY, LOOK_ID_KEY};
            format!(
                "{LOOK_ID_KEY}: {}\n{}",
                value[LOOK_ID_KEY].as_str().unwrap_or_default(),
                value[LEGEND_KEY].as_str().unwrap_or_default()
            )
        }
        EmulatorMethod::Open => "Opening in ZeroCode's built-in emulator pane…".into(),
        EmulatorMethod::Tap
        | EmulatorMethod::Swipe
        | EmulatorMethod::Text
        | EmulatorMethod::Button
        | EmulatorMethod::Rotate
            if value
                .get(zerocode_core::agent_emulator::real_phone::ROAD_KEY)
                .is_some() =>
        {
            "Done (on the phone, no Mac pointer).".into()
        }
        EmulatorMethod::Tap
        | EmulatorMethod::Swipe
        | EmulatorMethod::Text
        | EmulatorMethod::Button
        | EmulatorMethod::Rotate => "Done.".into(),
        EmulatorMethod::Screenshot => value
            .get("path")
            .and_then(serde_json::Value::as_str)
            .map_or_else(
                || "Screenshot saved.".to_string(),
                |path| format!("Screenshot: {path}"),
            ),
        EmulatorMethod::Press => {
            use zerocode_core::computer_use_protocol::marks::{LEGEND_KEY, LOOK_ID_KEY};
            format!(
                "pressed: {}\n{LOOK_ID_KEY}: {}\n{}",
                value["pressed"]["label"].as_str().unwrap_or_default(),
                value[LOOK_ID_KEY].as_str().unwrap_or_default(),
                value[LEGEND_KEY].as_str().unwrap_or_default()
            )
        }
        EmulatorMethod::Scroll => "Done.".into(),
        EmulatorMethod::List
        | EmulatorMethod::Tree
        | EmulatorMethod::Find
        | EmulatorMethod::Foreground
        | EmulatorMethod::WaitFor
        | EmulatorMethod::ScrollUntil
        | EmulatorMethod::Collect
        | EmulatorMethod::Batch
        | EmulatorMethod::PhoneInstall
        | EmulatorMethod::PhoneRemove
        | EmulatorMethod::PhoneCheck => {
            serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
        }
    }
}

/// What Computer Use's generator is built from (t-10372): the road the person
/// chose (`computer_generator_road`), read now, and where the window keeps the
/// accounts its panes run as. With no window there is no choice to read and
/// no account to run as, so nobody writes.
fn generator_setup(window: Option<&tauri::AppHandle>) -> computer_use::errand::value::Setup {
    use zerocode_core::type_value::GeneratorRoad;
    window.map_or_else(
        || {
            computer_use::errand::value::Setup::new(
                GeneratorRoad::Off,
                PathBuf::new(),
                PathBuf::new(),
            )
        },
        |app| {
            let state = app.state::<AppState>();
            computer_use::errand::value::Setup::new(
                crate::settings_runtime::computer_generator_road(state.settings()),
                state.config_root().to_path_buf(),
                state.local_data_root().to_path_buf(),
            )
        },
    )
}

pub(super) fn answer_computer_command(
    argv: &[String],
    permission_window: Option<&tauri::AppHandle>,
    asking: computer_use::confirm::Asking,
    workspace: Option<&Path>,
) -> zerocode_hookd::TeamAnswer {
    answer_computer_command_with(
        argv,
        permission_window,
        asking,
        workspace,
        &mut LiveTyper {
            window: permission_window,
            pane: run_evidence::actor_pane(),
        },
    )
}

/// The window's own doors a person's code is typed through: the desktop's
/// road, a tab's door, a phone's door. Each is the road a lone input takes
/// below the step — the door's refusals, the helper or the pane — and none of
/// the step above it: an acting step would record a picture of the field the
/// code is in, and what the input answers is read for whether it worked and
/// dropped (`computer_use::enter`).
struct LiveTyper<'a> {
    window: Option<&'a tauri::AppHandle>,
    pane: Option<String>,
}

impl LiveTyper<'_> {
    fn window(&self) -> Result<&tauri::AppHandle, computer_use::ComputerUseError> {
        self.window.ok_or_else(|| {
            computer_use::ComputerUseError::new(
                zerocode_core::computer_use_protocol::error_code::INVALID_ARGUMENT,
                "no window to type the code through",
            )
        })
    }
}

/// What a tab's or a phone's answer to an input comes to: it went, or it did
/// not and said why.
fn input_answered(
    answer: &zerocode_hookd::TeamAnswer,
) -> Result<(), computer_use::ComputerUseError> {
    if answer.exit_code == 0 {
        return Ok(());
    }
    if answer
        .stderr
        .contains(computer_use::ENDED_BEFORE_INPUT_REASON)
    {
        return Err(computer_use::ended_before_input());
    }
    Err(computer_use::ComputerUseError::new(
        "input_failed",
        answer.stderr.trim().to_string(),
    ))
}

impl computer_use::enter::Typer for LiveTyper<'_> {
    fn computer(
        &mut self,
        command: &zerocode_core::computer_use::ComputerCommand,
    ) -> Result<serde_json::Value, computer_use::ComputerUseError> {
        if let Some(refusal) = door_refusal(command) {
            return Err(refusal);
        }
        let mut command = command.clone();
        computer_use::input_policy::ensure_current()?;
        computer_use::input_policy::current().prepare(&mut command)?;
        // No step above this call: the road that counts an action, remembers
        // it and records the field's picture is the step's (`leave_step`), and
        // a code typed here is none of those.
        call_with_the_persons_last_step(
            &command,
            computer_use::confirm::Asking::HandBack,
            &mut computer_use::call,
        )
    }

    fn browser(
        &mut self,
        words: &[String],
        workspace_revision: Option<u64>,
    ) -> Result<(), computer_use::ComputerUseError> {
        let app = self.window()?;
        let scope = computer_use::capture_request_scope();
        if scope
            .as_ref()
            .is_some_and(computer_use::CapturedRequestScope::is_ended)
        {
            return Err(computer_use::ended_before_input());
        }
        input_answered(&tauri::async_runtime::block_on(
            computer_use::with_code_entry_scope(
                scope,
                // Dropped but for whether it went (`input_answered`): what the
                // page has to say stays for its agent's next answer.
                OWN_LOOK.scope(
                    (),
                    answer_browser_command(
                        app,
                        words,
                        self.pane.as_deref(),
                        workspace_revision,
                        &mut None,
                    ),
                ),
            ),
        ))
    }

    fn emulator(&mut self, words: &[String]) -> Result<(), computer_use::ComputerUseError> {
        let app = self.window()?;
        let scope = computer_use::capture_request_scope();
        if scope
            .as_ref()
            .is_some_and(computer_use::CapturedRequestScope::is_ended)
        {
            return Err(computer_use::ended_before_input());
        }
        input_answered(&tauri::async_runtime::block_on(
            computer_use::with_code_entry_scope(
                scope,
                answer_emulator_command(app, words, None, None),
            ),
        ))
    }
}

/// A handoff, answered: the person's turn, and — for a card that took a code —
/// the code typed where the agent said, answered as how many characters went
/// in. The place is read first, so a card is never shown for a code that has
/// nowhere to go.
fn persons_turn_answer(
    command: &zerocode_core::computer_use::ComputerCommand,
    typer: &mut dyn computer_use::enter::Typer,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    use computer_use::confirm::{self, Turn};
    use zerocode_core::computer_use_protocol::error_code;
    use zerocode_core::handoff_code::EnterInto;

    let into = command
        .params
        .get("into")
        .map(|raw| {
            serde_json::from_value::<Vec<String>>(raw.clone())
                .map_err(|why| why.to_string())
                .and_then(|words| EnterInto::from_words(&words))
                .map_err(computer_use::ComputerUseError::invalid_argument)
        })
        .transpose()?;
    match confirm::persons_turn(&command.params)? {
        Turn::Plain(answer) => Ok(answer),
        Turn::NoCode { reason } if command.json => Ok(serde_json::json!({
            "resumed": true,
            "reason": reason,
            "entered": false,
            "codeRefused": confirm::CODE_REFUSED_SECRET_REASON,
        })),
        Turn::NoCode { .. } => Err(computer_use::ComputerUseError::new(
            error_code::INVALID_ARGUMENT,
            confirm::NO_CODE_TAKEN,
        )),
        Turn::Code { reason, code } => match into {
            Some(into) => computer_use::enter::enter(&reason, code, &into, typer),
            None => Err(computer_use::ComputerUseError::invalid_argument(
                "a code was typed with no place to put it",
            )),
        },
    }
}

/// [`answer_computer_command`] with the doors a person's code is typed
/// through handed in: the window's own roads in the app, a form that
/// remembers what it was given in a test.
pub(super) fn answer_computer_command_with(
    argv: &[String],
    permission_window: Option<&tauri::AppHandle>,
    asking: computer_use::confirm::Asking,
    workspace: Option<&Path>,
    typer: &mut dyn computer_use::enter::Typer,
) -> zerocode_hookd::TeamAnswer {
    use zerocode_core::computer_use::{ComputerMethod, parse_command_coded, usage};

    if argv
        .first()
        .is_some_and(|word| matches!(word.as_str(), "help" | "-h" | "--help"))
    {
        return computer_said(format!("{}\n", usage()));
    }
    let wants_json = argv.iter().any(|word| word == "--json");
    let mut command = match parse_command_coded(argv) {
        Ok(command) => command,
        Err(refusal) => return computer_cli_error(wants_json, &refusal.code, &refusal.message),
    };
    // The picture's file is the window's to write: the helper never hears of it.
    let out = command
        .params
        .as_object_mut()
        .and_then(|params| params.remove(zerocode_core::computer_use::PICTURE_OUT_FLAG))
        .and_then(|out| out.as_str().map(PathBuf::from));
    // Behind an act that was refused the look never ran, and the picture of an
    // earlier one under the same name would be opened as the new screen; one
    // that cannot be made there is looked for in vain.
    let why = out.as_deref().and_then(|out| match out.parent() {
        _ if out.exists() => {
            Some("--out names a file that is there already: give every look a new name")
        }
        Some(folder) if folder.is_dir() => None,
        _ => Some("--out names a file in a folder that is not there: make the folder first"),
    });
    if let Some(why) = why {
        return computer_cli_error(
            command.json,
            zerocode_core::computer_use_protocol::error_code::INVALID_ARGUMENT,
            why,
        );
    }
    if let Some(refusal) = refused_at_the_door(&command) {
        return refusal;
    }
    if let Err(error) = computer_use::browser_route::command(&command) {
        return computer_cli_error(command.json, &error.code, &error.message);
    }
    let _input_policy = permission_window.map_or_else(
        || computer_use::input_policy::enter_captured(computer_use::input_policy::capture()),
        |window| {
            computer_use::input_policy::enter_with(|| {
                crate::settings_runtime::computer_input_policy(
                    window.state::<AppState>().settings(),
                )
            })
        },
    );
    if let Err(error) = computer_use::input_policy::ensure_current() {
        return computer_cli_error(command.json, &error.code, &error.message);
    }
    let input_policy = computer_use::input_policy::current();
    if let Err(error) = input_policy.prepare(&mut command) {
        return computer_cli_error(command.json, &error.code, &error.message);
    }
    shape_the_act(&mut command, run_evidence::actor());
    // The apps in use (t-73906): by default an act goes at once and its app joins
    // them; a card asks only what the person took back or requires.
    let _share = match computer_use::share::admit(command.method, &command.params) {
        Ok(scope) => scope,
        Err(error) => return computer_cli_error(command.json, &error.code, &error.message),
    };
    let surface_context = computer_use::surface_execution::begin(command.method);
    let waiting = Waiting::new(&SessionHelper, permission_window);
    let screenshot_seq =
        (command.method == ComputerMethod::Screenshot).then(computer_use::observe::next_seq);
    let result = if command.method == ComputerMethod::Stop {
        Ok(agents_stop(&SessionHelper, permission_window))
    } else if command.method == ComputerMethod::Resume {
        let reset = command
            .params
            .get("resetBudget")
            .and_then(serde_json::Value::as_bool)
            == Some(true);
        agents_resume(&SessionHelper, reset, permission_window)
    } else if command.method == ComputerMethod::Status {
        let helper = if computer_use::session_stands() {
            computer_use::call("status", serde_json::json!({}))
                .unwrap_or_else(|error| serde_json::json!({ "error": error.code }))
        } else {
            serde_json::Value::String("idle".into())
        };
        adopt_helper_stop(&helper, permission_window);
        // The pace is the window's table, answered whether or not a helper
        // session stands — a caller spacing its actions needs it before the
        // first one starts a session. Unlimited says so (`mode`), with no
        // stand-in rate.
        Ok(serde_json::json!({
            "stopped": computer_use::guard::stopped_reason(),
            "inputPolicy": input_policy,
            "hotkey": zerocode_core::computer_use::COMPUTER_STOP_HOTKEY,
            "pace": zerocode_core::computer_use::pace_table(
                zerocode_core::computer_use::COMPUTER_PACE
            ),
            "helper": helper,
            "stopWatch": computer_use::guard::watch_report(),
            "state": computer_use::state::snapshot(),
            "confirming": computer_use::confirm::open_questions(),
        }))
    } else if matches!(
        command.method,
        ComputerMethod::RecipeSave | ComputerMethod::RecipeList | ComputerMethod::RecipeShow
    ) {
        desktop_recipe(&command, permission_window)
    } else if command.method == ComputerMethod::Observe {
        computer_use::observe::observe(&command.params.as_object().cloned().unwrap_or_default())
    } else if command.method == ComputerMethod::Handoff {
        // The person's turn: the plain card, or the card with a line for a
        // one-time code, whose code the window types where the agent said.
        persons_turn_answer(&command, typer)
    } else if command.method == ComputerMethod::RecipeSchedule {
        // A schedule an agent asks for: the window's card, the person's answer
        // on it, and only then the job.
        desktop_schedule(&command, permission_window, workspace)
    } else if matches!(
        command.method,
        ComputerMethod::ReflexStart
            | ComputerMethod::ReflexStatus
            | ComputerMethod::ReflexStop
            | ComputerMethod::ReflexAuto
            | ComputerMethod::Capabilities
    ) {
        // A live reflex run is the window's to admit and to watch, and
        // whether one is supported here and enabled is the window's to say
        // beside the helper's handshake; an autopilot keeps reading the
        // person's setting as it runs.
        let reflex_window = permission_window.cloned();
        computer_use::reflex::answer(
            &command,
            move || {
                reflex_window.as_ref().is_some_and(|app| {
                    crate::settings_runtime::computer_live_reflex(
                        app.state::<AppState>().settings(),
                    )
                })
            },
            || generator_setup(permission_window),
        )
    } else if command.method == ComputerMethod::Compare {
        desktop_compare(&command.params)
    } else if matches!(
        command.method,
        ComputerMethod::Batch | ComputerMethod::RecipeRun
    ) {
        // A walk is the loop's to run, step by step down this road.
        Err(computer_use::ComputerUseError::new(
            zerocode_core::computer_use_protocol::error_code::INVALID_ARGUMENT,
            format!(
                "a {} is the loop's to walk — ask it through the pane's {}",
                command.method.verb_name(),
                zerocode_core::computer_use::COMPUTER_CLI
            ),
        ))
    } else if command.method == ComputerMethod::Verdict {
        // The loop that knows the run's folder answers a verdict; reaching
        // here means it was asked from nowhere a folder could be.
        Err(computer_use::ComputerUseError::new(
            zerocode_core::computer_use_protocol::error_code::INVALID_ARGUMENT,
            "a verdict needs an evidence folder — ask it from the pane of a run or of a session",
        ))
    } else if command.method == ComputerMethod::Evidence {
        let dir = computer_use::evidence::session_dir(now_epoch_ms());
        Ok(evidence_report(&command, dir.as_deref()))
    } else if command.method == ComputerMethod::Permissions
        && input_policy == computer_use::input_policy::InputPolicy::Background
    {
        serde_json::to_value(computer_use::permission_status()).map_err(|error| {
            computer_use::ComputerUseError::new("accessibility_error", error.to_string())
        })
    } else if command.method == ComputerMethod::Permissions {
        let id = command
            .params
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::parse::<zerocode_core::computer_use::ComputerPermissionId>)
            .transpose();
        match id {
            Ok(id) => computer_use::setup_permission(
                id,
                command
                    .params
                    .get("reset")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
            )
            .and_then(|report| {
                serde_json::to_value(report).map_err(|error| {
                    computer_use::ComputerUseError::new("accessibility_error", error.to_string())
                })
            }),
            Err(error) => Err(computer_use::ComputerUseError::new(
                "invalid_argument",
                error,
            )),
        }
    } else if command.method == ComputerMethod::WaitFor {
        // A wait-for is the window's: it looks through the helper until what
        // it waits for is there (or gone), bounded by the table — and, as
        // every wait, ends at once on a stop (t-66760).
        desktop_wait_for(&command.params, &waiting)
    } else if command.method == ComputerMethod::SoundWait {
        // So is a sound-wait: the window asks the helper what it heard.
        computer_use::listen::sound_wait(
            &command.params,
            |after| waiting.call("soundRead", serde_json::json!({ "after": after })),
            &mut |pause| waiting.pause(pause),
        )
    } else if command.method == ComputerMethod::Watch {
        // And a watch: the window reads the eye's repaints, no pictures.
        computer_use::eye::watch_desktop(
            &command.params,
            &mut |method, params| waiting.call(method, params),
            &mut |pause| waiting.pause(pause),
        )
    } else if let Some(seen) = (command.method == ComputerMethod::Screenshot)
        .then(|| computer_use::eye::screenshot(&command.params))
        .flatten()
    {
        // A desktop screenshot is the eye's newest frame when the eye is open.
        Ok(seen)
    } else if command.method == ComputerMethod::Read {
        // A read's text is capped by the table here, in the one place every
        // helper's answer passes. A desktop read keeps the eye open, so the
        // helper reads again only what repainted since it last read, and
        // leaves out what ZeroCode's own windows show.
        computer_use::call("readText", computer_use::eye::reading(&command.params)).map(
            |mut answer| {
                let (kept, cut) = zerocode_core::computer_use::desktop_read_text(
                    answer
                        .get("text")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default(),
                );
                answer["text"] = serde_json::Value::String(kept);
                answer["truncated"] = serde_json::Value::Bool(cut);
                answer
            },
        )
    } else if matches!(
        command.method,
        ComputerMethod::SheetWrite | ComputerMethod::SheetRead
    ) {
        // A table is the window's too: its file, or its app's own script —
        // never the helper's keys or pointer (t-102013).
        computer_use::sheet::answer(&command, workspace)
    } else if command.method == ComputerMethod::Run {
        // A run is the window's to answer too: a program, no pane, its head of
        // output as the result — the terminal a person would have opened.
        desktop_run(&command.params)
    } else if command.method == ComputerMethod::Wait {
        // A wait is the window's to answer: a bounded pause, no helper round
        // trip — or, with `--settle` (a batch's wait after an act, t-37883),
        // until what the act painted has held still on the eye's repaints,
        // never longer than asked; without the eye, the whole pause.
        let asked = command
            .params
            .get("ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let (waited, capped) = zerocode_core::computer_use::desktop_wait_ms(asked);
        if computer_use::caller_disconnected() || computer_use::request_expired() {
            Err(computer_use::ComputerUseError::new(
                zerocode_core::computer_use_protocol::error_code::ACTION_TIMEOUT,
                "request deadline elapsed or caller disconnected before wait began",
            ))
        } else if let Some(left) = computer_use::remaining_request_ms()
            && waited > left
        {
            Err(computer_use::ComputerUseError::new(
                zerocode_core::computer_use_protocol::error_code::ACTION_TIMEOUT,
                format!(
                    "requested wait ({waited} ms) exceeds remaining request deadline ({left} ms)"
                ),
            ))
        } else {
            let settles = command
                .params
                .get(zerocode_core::computer_use::WAIT_SETTLE_FLAG)
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            let wait_began = std::time::Instant::now();
            let waited_out = match settles
                .then(|| {
                    computer_use::eye::wait_settled_desktop(
                        waited,
                        &mut |method, params| waiting.call(method, params),
                        &mut |pause| waiting.pause(pause),
                    )
                })
                .flatten()
            {
                Some(settled) => serde_json::json!({
                    "waitedMs": settled["waitedMs"],
                    "askedMs": waited,
                    "capped": capped,
                    "settled": settled["settled"],
                }),
                None => {
                    let spent = u64::try_from(wait_began.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let remaining = waited.saturating_sub(spent);
                    waiting.pause(std::time::Duration::from_millis(remaining));
                    serde_json::json!({ "waitedMs": waited, "capped": capped })
                }
            };
            // A stop or caller disconnect / deadline expiry that ended the pause is the wait's answer (t-66760).
            waiting.stopped().map(|()| waited_out)
        }
    } else if command.method == ComputerMethod::Click
        && command
            .params
            .get("ocr")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    {
        click_by_words(&command, asking, &mut computer_use::call)
    } else if command.method == ComputerMethod::TypeText {
        typed_then_read_back(&command, asking, &mut computer_use::call, &mut |ms| {
            waiting.pause(std::time::Duration::from_millis(ms));
        })
    } else if matches!(
        command.method,
        ComputerMethod::Click | ComputerMethod::SetValue
    ) && command.params.get("mark").is_some()
    {
        click_by_mark(&command, asking, workspace)
    } else if command.method == ComputerMethod::Find {
        // A desktop find reads the way a desktop read does.
        let reading = zerocode_core::computer_use::ComputerCommand {
            params: computer_use::eye::reading(&command.params),
            ..command.clone()
        };
        call_with_the_persons_last_step(&reading, asking, &mut computer_use::call)
    } else {
        call_with_the_persons_last_step(&command, asking, &mut computer_use::call)
    };
    match result {
        Ok(mut result) => {
            // A wait answered under a stop — a look, asked while the stop
            // stood — says the stop stands, who stopped it and who lifts it,
            // so its caller does not wait again for it (t-66760).
            if command.method.waits()
                && let Some((by, stop)) = standing_stop()
                && let Some(answered) = result.as_object_mut()
            {
                answered.insert(
                    "stopped".into(),
                    serde_json::json!({
                        zerocode_core::computer_use::STOPPED_BY_KEY: by,
                        "message": stop.message,
                    }),
                );
            }
            // A point pressed on a window with no tree (a mirrored phone)
            // says the road by words, in the same answer (t-76055).
            if command.method == ComputerMethod::Click
                && let Some(next) =
                    zerocode_core::computer_use::treeless_click_next(&command.params, &result)
                && let Some(answered) = result.as_object_mut()
            {
                answered.insert(
                    zerocode_core::computer_use::CLICK_NEXT_KEY.into(),
                    next.into(),
                );
            }
            let png = computer_use::export_screenshot(&mut result, out.as_deref());
            if command.method == ComputerMethod::Screenshot
                && let Some(png) = png
            {
                computer_use::observe::remember_at(
                    screenshot_seq.unwrap_or_else(computer_use::observe::next_seq),
                    &command.params.as_object().cloned().unwrap_or_default(),
                    &result,
                    png,
                );
            }
            said_envelope_at(&command, result, surface_context.as_ref())
        }
        Err(error) => {
            use zerocode_core::computer_use_protocol::{error_code, validate};
            if error.code == error_code::PERMISSION_DENIED
                && let Some(window) = permission_window
            {
                let _ = window.emit("computer:permission-denied", serde_json::json!({}));
            }
            // A stop the helper made on its own (the person's chord), heard
            // as it refused an action: the window takes it in, so its band
            // shows it and the resume. Under an agent's own stop the door
            // refuses an action before it reaches the helper, so this road
            // hears the chord there only in a race; the agent's `status`,
            // `stop` and `resume` hear it (t-62872).
            if error.code == error_code::STOPPED
                && !computer_use::guard::persons_stop_stands()
                && computer_use::session_stands()
                && let Ok(helper) = computer_use::call("status", serde_json::json!({}))
            {
                adopt_helper_stop(&helper, permission_window);
            }
            // A password field refused the keys, or a line break would have
            // pressed: the helper's terse words as the model reads them. A
            // stop is said in the window's one sentence for its reason —
            // whether `resume` may lift it.
            let message = match computer_use::guard::stopped_reason() {
                Some(reason) if error.code == error_code::STOPPED => {
                    computer_use::guard::refusal(&reason).message
                }
                _ => {
                    validate::refusal_sentence(&error.code, &error.message).unwrap_or(error.message)
                }
            };
            // A wait a stop ended names who stopped it (t-66760).
            if error.code == error_code::STOPPED
                && command.method.waits()
                && let Some(refused) = stopped_wait(command.json)
            {
                return refused;
            }
            computer_cli_error_with(
                command.json,
                &error.code,
                &message,
                None,
                error.delivery.as_deref(),
            )
        }
    }
}

/// A pinned mark supplies the target and value checks. The set-value caller
/// still chooses how long it can wait for that control.
fn command_for_mark(
    command: &zerocode_core::computer_use::ComputerCommand,
    mut params: serde_json::Value,
) -> zerocode_core::computer_use::ComputerCommand {
    if command.method == zerocode_core::computer_use::ComputerMethod::SetValue
        && let Some(timeout) = command.params.get("timeoutMs")
    {
        params["timeoutMs"] = timeout.clone();
    }
    zerocode_core::computer_use::ComputerCommand {
        method: command.method,
        params,
        json: command.json,
    }
}

/// `click --mark N --look L` (§7.1): the mark's own element click on the
/// look's window, pinned by what the look saw, down the same road as every
/// press — the person's last step, the stop, the evidence — and answered
/// with what it pressed.
///
/// A press the helper refused because something stands over the mark's
/// centre is uncovered first — the target's own window to the front or moved
/// clear — and pressed again, or refused as `covered` for the person
/// (t-12979, `computer_use::cover`); `workspace` is the folder the cover
/// seat is asked for.
fn click_by_mark(
    command: &zerocode_core::computer_use::ComputerCommand,
    asking: computer_use::confirm::Asking,
    workspace: Option<&Path>,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    let mark = computer_use::marks::pinned_click(&command.params)?;
    let resolved = command_for_mark(command, serde_json::Value::Object(mark.params.clone()));
    let mut press = || call_with_the_persons_last_step(&resolved, asking, &mut computer_use::call);
    if command.method == zerocode_core::computer_use::ComputerMethod::SetValue {
        return press()
            .map(|answer| computer_use::marks::click_answer(answer, &mark))
            .map_err(|error| computer_use::marks::click_refusal(error, &mark));
    }
    computer_use::cover::press_mark_here(&mark, &mut press, asking, workspace)
        .map(|answer| computer_use::marks::click_answer(answer, &mark))
        .map_err(|error| computer_use::marks::click_refusal(error, &mark))
}

/// `click --app A --ocr --text T [--after-text W] [--dx N --dy N]`
/// (t-37883): a control on a window with no tree — a mirrored phone, a
/// remote desktop — named by the words its pixels show. The helper reads the
/// app's window (`readText --ocr`, lines in screen points) and the core
/// chooses the line (`computer_use_protocol::words`) at the press, so a batch
/// step may name it after earlier steps scrolled or opened a sheet. The press
/// is a click at the line's centre, nudged by `--dx/--dy`, down the road
/// every press takes; words that name a payment, a transfer or a delete
/// declare that step, so the person is asked before the helper moves. What
/// else stands at the point the helper reads itself.
pub(crate) fn click_by_words(
    command: &zerocode_core::computer_use::ComputerCommand,
    asking: computer_use::confirm::Asking,
    call: &mut dyn FnMut(
        &str,
        serde_json::Value,
    ) -> Result<serde_json::Value, computer_use::ComputerUseError>,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    click_by_words_with_asker(command, asking, call, &mut computer_use::confirm::ask)
}

pub(super) fn click_by_words_with_asker(
    command: &zerocode_core::computer_use::ComputerCommand,
    asking: computer_use::confirm::Asking,
    call: &mut dyn FnMut(
        &str,
        serde_json::Value,
    ) -> Result<serde_json::Value, computer_use::ComputerUseError>,
    ask: &mut dyn FnMut(
        zerocode_core::computer_use::ConfirmKind,
        &str,
        &str,
    ) -> computer_use::confirm::Decision,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    use zerocode_core::computer_use::{ComputerCommand, ComputerMethod};
    use zerocode_core::computer_use_protocol::execution::{FOREGROUND, MAY_BORROW_DESKTOP};
    use zerocode_core::computer_use_protocol::words;
    let params = &command.params;
    let says = |key: &str| params.get(key) == Some(&serde_json::Value::Bool(true));
    let may_borrow = says(MAY_BORROW_DESKTOP) || says(FOREGROUND) || says("restoreWindow");
    if says("background") || !may_borrow {
        return Err(zerocode_core::computer_use_protocol::execution::unavailable());
    }
    let word = |key: &str| params.get(key).and_then(serde_json::Value::as_str);
    let app = zerocode_core::computer_use_protocol::identity::AppQuery::parse(
        word("app").unwrap_or_default(),
    )?;
    let reading = ocr_reading_of(params);
    let mut request = reading.clone();
    request["pinOCRWindow"] = true.into();
    let answer = call("readText", request)?;
    let lines = words::lines(&answer);
    let line = words::choose(&lines, word("text").unwrap_or_default(), word("afterText"))?;
    let (x, y) = line.center();
    let nudge = |key: &str| {
        params
            .get(key)
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0)
    };
    let (dx, dy) = (nudge("dx"), nudge("dy"));
    let point = (x + dx, y + dy);
    let Some(window) = ocr_click_window(&app, params.get("windowId"), &answer, line, point) else {
        use zerocode_core::computer_use_protocol::{NOT_DELIVERED, error_code};
        return Err(computer_use::ComputerUseError::new(
            error_code::WINDOW_STALE,
            "the OCR reading cannot prove the target window and point. Look again before pressing",
        )
        .with_delivery(Some(NOT_DELIVERED)));
    };
    // An index or focus can change during confirmation. Only the actual
    // window read above may receive the click, including a confirmed retry.
    let mut press = serde_json::json!({
        "x": point.0, "y": point.1, "label": line.text,
        "windowId": window["id"], "ocrWindow": window,
        "borrowApp": params["app"], MAY_BORROW_DESKTOP: true,
    });
    for key in [
        "mouseButton",
        "clickCount",
        "modifiers",
        "confirming",
        "session",
        "worktree",
        "agent",
    ] {
        if let Some(value) = params.get(key) {
            press[key] = value.clone();
        }
    }
    let resolved = ComputerCommand {
        method: ComputerMethod::MouseClick,
        params: press,
        json: command.json,
    };
    // Both kinds of approval retain the original OCR line. The AX label
    // at a nudged point can be different, or missing altogether. Only an
    // approved press needs the helper to read the pixels again.
    let mut send = |method: &str, mut press: serde_json::Value| {
        if press["confirmed"] == true {
            press["ocrLine"] = serde_json::json!({
                "x": line.x, "y": line.y, "width": line.width, "height": line.height,
                "dx": dx, "dy": dy,
            });
            if let Some(after) = word("afterText") {
                // choose uses the first matching anchor in reading order.
                let anchor = lines
                    .iter()
                    .find_map(|candidate| {
                        words::choose(std::slice::from_ref(candidate), after, None).ok()
                    })
                    .ok_or_else(|| {
                        use zerocode_core::computer_use_protocol::{NOT_DELIVERED, error_code};
                        computer_use::ComputerUseError::new(
                            error_code::ELEMENT_NOT_FOUND,
                            "the approved OCR row cannot be verified. Look again before pressing",
                        )
                        .with_delivery(Some(NOT_DELIVERED))
                    })?;
                press["ocrLine"]["anchor"] = serde_json::json!({
                    "text": anchor.text, "x": anchor.x, "y": anchor.y,
                    "width": anchor.width, "height": anchor.height,
                });
            }
        }
        call(method, press)
    };
    let clicked = call_with_confirmation_asker(&resolved, asking, &mut send, ask)?;
    computer_use::pressed_reading::keep(&reading, &lines);
    Ok(serde_json::json!({
        "pressed": { "words": line.text, "x": x, "y": y },
        "click": clicked,
    }))
}

/// An older helper may answer with only the title and ID. Never turn such
/// a reading into an unscoped desktop click. Swift checks the live process,
/// window and exact frame again before it moves the pointer or presses.
fn ocr_click_window<'a>(
    app: &zerocode_core::computer_use_protocol::identity::AppQuery,
    requested_id: Option<&serde_json::Value>,
    answer: &'a serde_json::Value,
    line: &zerocode_core::computer_use_protocol::words::ReadLine,
    point: (f64, f64),
) -> Option<&'a serde_json::Value> {
    use zerocode_core::computer_use_protocol::identity::AppQuery;
    let window = answer.get("window")?;
    let id = u32::try_from(window["id"].as_u64()?).ok()?;
    let pid = u32::try_from(window["pid"].as_u64()?).ok()?;
    let started = window["started"].as_u64()?;
    if answer["source"] != "ocr"
        || id == 0
        || pid == 0
        || i32::try_from(pid).is_err()
        // Swift decodes JSON numbers as doubles. Start times must be exact.
        || !(1..(1_u64 << f64::MANTISSA_DIGITS)).contains(&started)
        || matches!(app, AppQuery::Pid(requested) if *requested != pid)
        || requested_id.is_some_and(|requested| requested.as_u64() != Some(u64::from(id)))
    {
        return None;
    }
    let x = window["x"].as_f64()?;
    let y = window["y"].as_f64()?;
    let right = x + window["width"].as_f64()?;
    let bottom = y + window["height"].as_f64()?;
    let inside = |(px, py)| (x..right).contains(&px) && (y..bottom).contains(&py);
    (right.is_finite()
        && bottom.is_finite()
        && line.width > 0.0
        && line.height > 0.0
        && inside(line.center())
        && inside(point))
    .then_some(window)
}

/// The helper's reading of the window a command names, by its tree.
fn tree_reading_of(params: &serde_json::Value) -> serde_json::Value {
    let mut read = serde_json::Map::new();
    for key in ["app", "windowId", "windowIndex"] {
        if let Some(value) = params.get(key) {
            read.insert(key.into(), value.clone());
        }
    }
    serde_json::Value::Object(read)
}

/// The helper's reading of the window a command names, by its pixels.
fn ocr_reading_of(params: &serde_json::Value) -> serde_json::Value {
    let mut read = tree_reading_of(params);
    if let Some(read) = read.as_object_mut() {
        read.insert("ocr".into(), serde_json::Value::Bool(true));
        for key in ["session", "worktree"] {
            if let Some(value) = params.get(key) {
                read.insert(key.into(), value.clone());
            }
        }
    }
    read
}

/// `type-text --app A` (t-89036): the keys, and — where nothing read them back
/// and the window has no tree of its own — the window's pixels read for them
/// (`computer_use_protocol::typed_check`). The answer says one of three words
/// and never the value; a walk stops at a mismatch. A person's code is typed
/// by `LiveTyper`, which does not come this way.
pub(crate) fn typed_then_read_back(
    command: &zerocode_core::computer_use::ComputerCommand,
    asking: computer_use::confirm::Asking,
    call: &mut dyn FnMut(
        &str,
        serde_json::Value,
    ) -> Result<serde_json::Value, computer_use::ComputerUseError>,
    pause: &mut dyn FnMut(u64),
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    use zerocode_core::computer_use::shows_a_tree;
    use zerocode_core::computer_use_protocol::error_code;
    use zerocode_core::computer_use_protocol::typed_check::{self, TypedCheck, UnreadWhy};
    let reading = ocr_reading_of(&command.params);
    let before = computer_use::pressed_reading::take(&reading);
    let mut answer = call_with_the_persons_last_step(command, asking, call)?;
    if !typed_check::asks_a_look(&answer) {
        return Ok(answer);
    }
    let text = command
        .params
        .get("text")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let check = if let Some(why) = typed_check::before_reading(text, &answer) {
        TypedCheck::Unread(why)
    } else if call("readText", tree_reading_of(&command.params))
        .ok()
        .and_then(|tree| tree.get("elementCount")?.as_u64())
        .is_some_and(shows_a_tree)
    {
        TypedCheck::Unread(UnreadWhy::HasTree)
    } else {
        let mut read = || {
            call("readText", reading.clone()).map_err(|error| {
                if error.code == error_code::PERMISSION_DENIED {
                    UnreadWhy::NoPermission
                } else {
                    UnreadWhy::ReadFailed
                }
            })
        };
        typed_check::read_back(text, &before, &mut read, pause)
    };
    if let Some(answered) = answer.as_object_mut() {
        answered.insert(typed_check::INPUT_CHECK_KEY.into(), check.answer());
    }
    Ok(answer)
}

/// Call the helper for a command, holding a press that lands on a payment,
/// transfer or delete control for the person (§1.5): the policy's words ride
/// with a pressing request, the helper answers `confirmation_required` with
/// the kind and the label, the window asks, and only an allowed press is
/// sent again with the receipt. A caller that already knows where it is
/// says `--confirming <kind>` and is asked before the helper is called.
pub(super) fn call_with_the_persons_last_step(
    command: &zerocode_core::computer_use::ComputerCommand,
    asking: computer_use::confirm::Asking,
    call: &mut dyn FnMut(
        &str,
        serde_json::Value,
    ) -> Result<serde_json::Value, computer_use::ComputerUseError>,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    call_with_confirmation_asker(command, asking, call, &mut computer_use::confirm::ask)
}

/// Sending a duration would restart the wait after the connection queue,
/// app lock or a slow accessibility read.
#[cfg(target_os = "macos")]
fn set_value_deadline_ms(
    command: &zerocode_core::computer_use::ComputerCommand,
) -> Result<u64, computer_use::ComputerUseError> {
    use zerocode_core::computer_use::{held_ms, parsed_deadline_ms};
    let uptime_ms = computer_use::host_uptime_ns()? / 1_000_000;
    // Read the remaining time *after* the clock so rounding and scheduling
    // can only shorten the request. Zero disables polling, not the request limit.
    let left =
        computer_use::remaining_request_ms().unwrap_or_else(|| parsed_deadline_ms(Some(command)));
    if left == 0 {
        return Err(computer_use::ended_before_input());
    }
    let wait = held_ms(command);
    Ok(uptime_ms.saturating_add(if wait == 0 { left } else { left.min(wait) }))
}

pub(super) fn call_with_confirmation_asker(
    command: &zerocode_core::computer_use::ComputerCommand,
    asking: computer_use::confirm::Asking,
    call: &mut dyn FnMut(
        &str,
        serde_json::Value,
    ) -> Result<serde_json::Value, computer_use::ComputerUseError>,
    ask: &mut dyn FnMut(
        zerocode_core::computer_use::ConfirmKind,
        &str,
        &str,
    ) -> computer_use::confirm::Decision,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    use computer_use::confirm::{self, Asking, Decision};
    use zerocode_core::computer_use::{ConfirmKind, parse_confirmation_required};
    use zerocode_core::computer_use_protocol::{NOT_DELIVERED, delivery_of_refusal, error_code};

    let asking = asking.at_the_gate();
    // Models often send a chord to press-key. Use the hotkey provider path,
    // including its accessibility shortcuts and keyboard safety checks.
    let ran_as_hotkey = command.method == zerocode_core::computer_use::ComputerMethod::PressKey
        && command
            .params
            .get("key")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|key| key.contains('+'));
    let method = if ran_as_hotkey {
        "hotkey"
    } else {
        command.method.provider_name().expect("provider method")
    };
    let verb = command.method;
    let mut params = command.params.clone();
    computer_use::guarded_submit::apply_outbound_key(method, &mut params);
    // The person's settings say which kinds are guarded — except on a walk
    // nobody is watching, where every kind is (`Asking::guards`).
    let policy = asking.guards(confirm::policy());
    // A money step they have just allowed is held whatever its control says, for
    // that to be what their card said (`confirm::ask`).
    let money = policy.money_kind("").filter(|_| confirm::just_allowed());
    let refusal = |decision: Decision, kind: ConfirmKind, label: &str| {
        let (code, why) = match decision {
            Decision::TimedOut => (error_code::CONFIRMATION_TIMEOUT, "nobody answered in time"),
            Decision::Refused | Decision::Allowed => {
                (error_code::CONFIRMATION_REFUSED, "the person said no")
            }
        };
        computer_use::ComputerUseError::new(
            code,
            format!(
                "the {} step '{label}' was not confirmed: {why}",
                kind.as_str()
            ),
        )
    };
    if verb.presses() {
        // The line the window itself read off pixels and chose the press by; what
        // stands at the point beside it the helper reads (`confirmTarget`).
        let read = params
            .pointer("/ocrPin/text")
            .or_else(|| params.get("ocrWindow").and(params.get("label")))
            .and_then(serde_json::Value::as_str);
        if let Some(declared) = params
            .get("confirming")
            .and_then(serde_json::Value::as_str)
            .and_then(ConfirmKind::parse)
            .filter(|kind| policy.asks(*kind))
            // A disabled declaration must not suppress a guarded line.
            .or_else(|| ConfirmKind::among(read?, |kind| policy.asks(kind)))
        {
            let label = read
                .or_else(|| params.get("label")?.as_str())
                .unwrap_or("(declared)")
                .to_string();
            if asking.hands_back() {
                // Handed back unpressed, in the helper's own words, so the
                // caller reads it as the press it found (parse_confirmation_required).
                return Err(computer_use::ComputerUseError::new(
                    error_code::CONFIRMATION_REQUIRED,
                    format!("{}: {label}", declared.as_str()),
                ));
            }
            match ask(declared, &label, verb.verb_name()) {
                Decision::Allowed => {}
                decision => return Err(refusal(decision, declared, &label)),
            }
            params["confirmed"] = serde_json::Value::Bool(true);
        } else if let Some(mut words) = policy.guard_words() {
            if let Some(kind) = money {
                // A space stands in whatever the helper reads a control say.
                words[kind.as_str()] = serde_json::json!([" "]);
            }
            params["confirmGuard"] = words;
        }
    }
    // Typed text goes as keys, and a space presses a button the keyboard is on.
    if verb.types_keys()
        && let Some(words) = policy.guard_words()
    {
        params["confirmGuard"] = words;
    }
    if verb.types_keys() || verb == zerocode_core::computer_use::ComputerMethod::SetValue {
        params[zerocode_core::computer_use::KEYBOARD_GUARD_PARAM] =
            zerocode_core::computer_use::keyboard_guard();
    }
    computer_use::input_policy::ensure_current()?;
    if computer_use::caller_disconnected() || computer_use::request_expired() {
        return Err(computer_use::ComputerUseError::new(
            error_code::ACTION_TIMEOUT,
            "request deadline elapsed or caller disconnected before sending input; nothing was sent",
        ));
    }
    #[cfg(target_os = "macos")]
    if verb == zerocode_core::computer_use::ComputerMethod::SetValue {
        params["setValueDeadlineUptimeMs"] = set_value_deadline_ms(command)?.into();
    }
    match call(method, params.clone()) {
        Err(error)
            if error.code == error_code::CONFIRMATION_REQUIRED
                && asking == Asking::Person
                && error
                    .delivery
                    .as_deref()
                    .unwrap_or_else(|| delivery_of_refusal(&error.code))
                    == NOT_DELIVERED =>
        {
            let Some((kind, label)) = parse_confirmation_required(&error.message) else {
                return Err(error);
            };
            // Held by that space, it is still the kind its words say.
            let said = money.and_then(|_| ConfirmKind::among(&label, |kind| policy.asks(kind)));
            let kind = said.unwrap_or(kind);
            match ask(kind, &label, verb.verb_name()) {
                Decision::Allowed => {
                    if computer_use::caller_disconnected() || computer_use::request_expired() {
                        return Err(computer_use::ComputerUseError::new(
                            error_code::ACTION_TIMEOUT,
                            "request deadline elapsed or caller disconnected after approval; nothing was sent",
                        ));
                    }
                    params["confirmed"] = serde_json::Value::Bool(true);
                    params["confirmedTarget"] = serde_json::Value::String(label);
                    #[cfg(target_os = "macos")]
                    if let Some(token) = error.confirmation_token {
                        params["pressApproval"] = serde_json::Value::String(token);
                    }
                    if let Some(object) = params.as_object_mut() {
                        object.remove("confirmGuard");
                    }
                    computer_use::input_policy::ensure_current()?;
                    call(method, params)
                }
                decision => Err(refusal(decision, kind, &label)),
            }
        }
        other => other,
    }
    .map(|mut answer| {
        if ran_as_hotkey && let Some(object) = answer.as_object_mut() {
            object.insert("ranAs".into(), serde_json::json!("hotkey"));
        }
        answer
    })
}

/// What the window can see now, which a recipe's words are read against when it
/// is stood up as a Flow: its browser panes, and the apps the helper lists (a
/// helper that does not answer leaves the words as they were typed). Nothing
/// without a window: a headless call has no pane to read.
fn recipe_seen_by(window: Option<&tauri::AppHandle>) -> computer_use::recipes::Seen {
    let Some(app) = window else {
        return computer_use::recipes::Seen::default();
    };
    let pages = app
        .state::<AppState>()
        .browser_urls()
        .iter()
        .map(|(label, url)| (label.clone(), url.clone()))
        .collect();
    let apps = computer_use::call("listApps", serde_json::json!({})).ok();
    computer_use::recipes::Seen::of(pages, apps.as_ref())
}

/// `recipe-schedule`: the request read and checked, the window's card, and —
/// only on the person's yes — the job, through the door every writer of a job
/// uses (`computer_use::recipes::schedule` holds every rule of it). Nothing is
/// asked while the operator is stopped, while the person is answering another
/// question, while another schedule's card stands, or while requests rest
/// after two answers in a row that were not a yes.
fn desktop_schedule(
    command: &zerocode_core::computer_use::ComputerCommand,
    window: Option<&tauri::AppHandle>,
    workspace: Option<&Path>,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    use computer_use::recipes::schedule;
    use zerocode_core::computer_use_protocol::error_code;
    if let Some(reason) = computer_use::guard::stopped_reason() {
        return Err(computer_use::guard::refusal(&reason));
    }
    let person_asked = || {
        computer_use::ComputerUseError::new(
            error_code::PERSON_ASKED,
            "the person is being asked about another step; ask for the schedule once they have answered",
        )
    };
    if computer_use::confirm::asking() {
        return Err(person_asked());
    }
    let _turn = schedule::Turn::take().ok_or_else(person_asked)?;
    // Two answers in a row that were not a yes: requests rest, and this one is
    // refused before it is read or shown.
    schedule::rested()?;
    let (Some(root), Some(window)) = (computer_use::evidence::root(), window) else {
        return Err(computer_use::ComputerUseError::new(
            error_code::ACCESSIBILITY_ERROR,
            RECIPES_ROOT_UNKNOWN,
        ));
    };
    let request = schedule::read(
        &command.params.as_object().cloned().unwrap_or_default(),
        &root,
        workspace,
        crate::run_evidence::actor_pane(),
        crate::automation_runtime::local_minute_now(),
        uuid::Uuid::new_v4().to_string(),
    )?;
    let (sentence, args) = schedule::card(&request);
    let decision = computer_use::confirm::handoff_said(
        &sentence,
        schedule::ASK_KEY,
        args,
        zerocode_core::computer_use::RECIPE_SCHEDULE_ASK_MS,
    );
    schedule::answered(decision);
    schedule::settle(request, decision, now_epoch_ms(), |job| {
        crate::cmd::review::save_automation_in(
            window.state::<AppState>().config_root(),
            job,
            crate::cmd::review::Approval::AsWritten,
        )
    })
}

/// Recipes (§7.2): saved from this session's steps (or a folder named), kept
/// under the window's data root, and registered in the artifacts catalogue
/// so a person finds and edits them where every other document is.
pub(super) fn desktop_recipe(
    command: &zerocode_core::computer_use::ComputerCommand,
    window: Option<&tauri::AppHandle>,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    use zerocode_core::computer_use::ComputerMethod;
    use zerocode_core::computer_use_protocol::error_code;
    let Some(root) = computer_use::evidence::root() else {
        return Err(computer_use::ComputerUseError::new(
            error_code::ACCESSIBILITY_ERROR,
            RECIPES_ROOT_UNKNOWN,
        ));
    };
    let name = command
        .params
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    match command.method {
        ComputerMethod::RecipeSave => {
            let from = command
                .params
                .get("from")
                .and_then(serde_json::Value::as_str)
                .map(std::path::PathBuf::from)
                .or_else(|| computer_use::evidence::session_dir(now_epoch_ms()))
                .ok_or_else(|| {
                    computer_use::ComputerUseError::new(
                        error_code::INVALID_ARGUMENT,
                        "no session evidence yet and no --from folder",
                    )
                })?;
            let last = command
                .params
                .get("last")
                .and_then(serde_json::Value::as_u64)
                .and_then(|n| usize::try_from(n).ok());
            let note = command
                .params
                .get("note")
                .and_then(serde_json::Value::as_str);
            let file = computer_use::recipes::save(&root, name, note, &from, last, now_epoch_ms())?;
            // `--flow-check` (t-93871): the words the screen shows when the run
            // has worked stand the saved recipe up as a Flow — before it is
            // catalogued, so the gallery's copy is the Flow's own document. A
            // recipe that cannot be bound stays saved, and the answer says so.
            let flow = command
                .params
                .get("flowCheck")
                .and_then(serde_json::Value::as_str)
                .map(|words| {
                    computer_use::recipes::flow_register(
                        &root,
                        &zerocode_core::computer_use::recipe_slug(name),
                        Some(words),
                        &recipe_seen_by(window),
                    )
                })
                .transpose()
                .map_err(|error| {
                    computer_use::ComputerUseError::new(
                        error.code,
                        format!(
                            "the recipe '{name}' was saved, but could not be stood up as a Flow: {}",
                            error.message
                        ),
                    )
                })?;
            // Into the catalogue, so the gallery shows it beside the reports.
            let artifact = crate::artifact_runtime::store().and_then(|store| {
                store
                    .register_copy(
                        &file,
                        zerocode_core::artifact::Source::Manual,
                        zerocode_core::artifact::Origin {
                            agent: Some("computer-use".into()),
                            ..zerocode_core::artifact::Origin::default()
                        },
                        now_epoch_ms(),
                    )
                    .ok()
            });
            let mut saved = serde_json::json!({
                "name": name,
                "file": file.display().to_string(),
                "from": from.display().to_string(),
                "artifactId": artifact.map(|one| one.id),
            });
            if let Some(flow) = flow {
                saved["flow"] = serde_json::to_value(flow).unwrap_or(serde_json::Value::Null);
            }
            Ok(saved)
        }
        ComputerMethod::RecipeList => {
            Ok(serde_json::json!({ "recipes": computer_use::recipes::list(&root) }))
        }
        ComputerMethod::RecipeShow => {
            let (file, text) = computer_use::recipes::show(&root, name)?;
            // What a walk will ask for, read the way recipe-run reads it; a
            // document a person broke still shows, with why it will not walk.
            let (steps, params, unreadable) =
                match zerocode_core::computer_recipe::recipe_lines(&text) {
                    Ok(lines) => (
                        lines.len(),
                        zerocode_core::computer_recipe::params_of(&lines),
                        None,
                    ),
                    Err(why) => (0, Vec::new(), Some(why)),
                };
            Ok(serde_json::json!({
                "name": name,
                "file": file.display().to_string(),
                "steps": steps,
                "params": params,
                "unreadable": unreadable,
                "text": text,
            }))
        }
        _ => unreachable!("only the recipe verbs come here"),
    }
}

/// How the asking agent's work browsers stood when its person's-turn card was
/// raised (t-200592): its terminal, and every tab as the window held it.
struct TurnTabs {
    term: String,
    before: Vec<crate::browser_workspace::Snapshot>,
}

/// What a person's-turn card remembers of its agent's tabs, read before the
/// card is shown so what the person takes while it stands is told from what
/// they already held. Only the agent's own card remembers anything: one the
/// window raised itself carries its page key, and a card raised outside an
/// agent's command has no asking agent.
fn tabs_at_card(app: &AppHandle, handoff: &computer_use::confirm::Handoff) -> Option<TurnTabs> {
    if handoff.reason_key.is_some() {
        return None;
    }
    let term = crate::hooks::term_of_pane_key(&run_evidence::actor_pane()?)?.to_string();
    let before = app
        .state::<AppState>()
        .shell_runtime()
        .browser_workspaces
        .snapshots()
        .ok()?;
    Some(TurnTabs { term, before })
}

/// The person's 「다 했어요」 hands back, to the agent that asked, the work
/// browsers it owns that the person took by hand while the card stood
/// (t-200592) — by the bar's own command, the one road that waits for the
/// tab's requests and fences its page. The agent must still be there to take
/// them, and no stop of the person's may stand; the card's press is not the
/// bar's 「다시 맡기기」, so a session regrant the person turned
/// off stays off.
fn hand_tabs_back(app: &AppHandle, tabs: &TurnTabs, decision: computer_use::confirm::Decision) {
    let state = app.state::<AppState>();
    let asker_here = !computer_use::caller_disconnected()
        && !computer_use::request_expired()
        && !computer_use::guard::persons_stop_stands();
    let now = state
        .shell_runtime()
        .browser_workspaces
        .snapshots()
        .unwrap_or_default();
    let back = crate::browser_workspace::handed_back_by_turn(
        &tabs.before,
        &now,
        asker_here.then_some(tabs.term.as_str()),
        decision,
    );
    let Some(main) = app
        .get_webview(MAIN_WINDOW_LABEL)
        .filter(|_| !back.is_empty())
    else {
        return;
    };
    for (label, revision) in back {
        let handed = tauri::async_runtime::block_on(crate::cmd::set_browser_workspace_mode(
            app.clone(),
            main.clone(),
            app.state::<AppState>(),
            label.clone(),
            crate::browser_workspace::Mode::Agent,
            revision,
            Some(tabs.term.clone()),
            None,
        ));
        let line = match handed {
            Ok(_) => format!(
                "work browser {label}: handed back to its agent when the person's turn ended"
            ),
            Err(error) => format!(
                "work browser {label}: not handed back when the person's turn ended ({})",
                error.split(':').next().unwrap_or_default()
            ),
        };
        note_window_event(state.local_data_root(), &line);
    }
}

/// The window's way of asking (§1.5): the page shows the question, the
/// person presses, the command answers by id; the request waits here. The
/// person's turn (§7.4) goes the same road with its own card, and its done
/// returns the agent's tabs the person took meanwhile ([`hand_tabs_back`]).
pub(super) fn install_confirm_asker(app: AppHandle) {
    use computer_use::confirm;
    let handoff_app = app.clone();
    confirm::install_handoff_asker(Box::new(move |handoff| {
        let receiver = confirm::open_handoff(handoff);
        let tabs = tabs_at_card(&handoff_app, handoff);
        let _ = handoff_app.emit("computer:handoff", handoff);
        let handed = confirm::wait_handed(
            &receiver,
            std::time::Duration::from_millis(handoff.timeout_ms),
        );
        confirm::close(&handoff.id);
        let _ = handoff_app.emit(
            "computer:handoff-closed",
            confirm::closed_said(&handoff.id, handed.decision),
        );
        if let Some(tabs) = tabs {
            hand_tabs_back(&handoff_app, &tabs, handed.decision);
        }
        handed
    }));
    confirm::install_asker(Box::new(move |ask| {
        let receiver = confirm::open(&ask.id);
        let _ = app.emit("computer:confirm", ask);
        let decision = confirm::wait(&receiver, std::time::Duration::from_millis(ask.timeout_ms));
        confirm::close(&ask.id);
        let _ = app.emit(
            "computer:confirm-closed",
            serde_json::json!({ "id": ask.id, "decision": decision }),
        );
        decision
    }));
}

/// ZeroCode's own window as a target (t-73906): an act that names this app
/// is answered by the window's page, which presses its own controls without
/// an OS event. Only the main page is asked; it answers by id through
/// [`crate::cmd::settings::computer_self_answer`].
fn install_self_surface(app: AppHandle) {
    use zerocode_core::computer_use_protocol::self_surface::{OwnApp, PAGE_ANSWER_MS};

    let stem = std::env::current_exe().ok().and_then(|path| {
        path.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
    });
    let own = OwnApp {
        pid: std::process::id(),
        bundle_id: app.config().identifier.clone(),
        names: std::iter::once(app.package_info().name.clone())
            .chain(stem)
            .collect(),
    };
    computer_use::self_surface::install(
        own,
        std::sync::Arc::new(move |request| {
            computer_use::self_surface::ask_through(
                &|id, request| {
                    let _ = app.emit_to(
                        MAIN_WINDOW_LABEL,
                        "computer:self-act",
                        serde_json::json!({ "id": id, "request": request }),
                    );
                },
                request,
                std::time::Duration::from_millis(PAGE_ANSWER_MS),
            )
        }),
    );
}

/// One window shared with an agent (t-73906): the card the first act in an
/// app raises in the question popup, answered by id like a confirm, and the
/// band told what is shared whenever it moves.
fn install_share(app: AppHandle) {
    use computer_use::{confirm, share};

    let policy = app.clone();
    share::install_required(Box::new(move || {
        // Asked at every provider step, so from memory (t-74826): never the
        // disk, never the lock a commit holds through its fsync (t-67102).
        // The person's toggle commits, and every commit is remembered; a
        // root nothing read yet is read once, healed rather than failed.
        let snapshot = remembered_settings(policy.state::<AppState>().settings());
        snapshot.document.computer_share_required
    }));
    let asking = app.clone();
    share::install(
        Box::new(move |card| {
            let receiver = confirm::open(&card.id);
            let _ = asking.emit("computer:share", card);
            let decision =
                confirm::wait(&receiver, std::time::Duration::from_millis(card.timeout_ms));
            confirm::close(&card.id);
            let _ = asking.emit(
                "computer:share-closed",
                serde_json::json!({ "id": card.id, "decision": decision }),
            );
            decision
        }),
        Box::new(move |state| {
            let _ = app.emit("computer:share-state", state);
        }),
    );
}

/// The band hears a stop the helper's waiting answer moved (t-66753 B): the
/// report it paints, as every road that moves the stop sends it — so the
/// person's chord stops the work browsers too, with no command between.
fn install_band_notice(app: AppHandle) {
    computer_use::guard::install_band_notice(Box::new(move || {
        let _ = app.emit(
            "computer:activity",
            computer_use::guard::activity_report(None),
        );
    }));
}

/// A stop watch that ended while its session stood is written in the
/// window's black box (t-68324 ①): `eprintln!` reaches nobody there.
fn install_watch_notice(app: AppHandle) {
    computer_use::guard::install_watch_notice(Box::new(move |line| {
        crate::note_window_event(app.state::<AppState>().local_data_root(), line);
    }));
}

/// The work screen panel's notice (t-59372): a pane took a look under the
/// assignment it holds. Only the window's own page hears it, and it carries
/// the pane, the assignment and the look's number — the picture stays here
/// until the page asks for it ([`crate::cmd::settings::computer_progress_frame`]).
fn install_frame_notice(app: AppHandle) {
    computer_use::observe::install_notice(Box::new(move |pane, scope, seq| {
        let Some(term) = crate::hooks::term_of_pane_key(pane) else {
            return;
        };
        let _ = app.emit_to(
            MAIN_WINDOW_LABEL,
            "computer:frame",
            serde_json::json!({ "term": term, "scope": scope, "seq": seq }),
        );
    }));
}

/// Watch for an element, a piece of screen text or a window title until it is
/// there — or, with `absent`, gone — looking every `COMPUTER_WAIT_FOR_POLL_MS`
/// through the helper, for at most the table's budget, down a wait's own
/// roads, which a stop ends (t-66760). An app or window that is not there yet
/// is a reason to look again; any other refusal is the answer. Satisfied, it
/// names the helper's snapshot it was satisfied on: the look an action after
/// it is held to.
pub(super) fn desktop_wait_for(
    params: &serde_json::Value,
    waiting: &Waiting<'_>,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    let started = std::time::Instant::now();
    desktop_wait_for_with(
        params,
        &computer_use::eye::MEMORY,
        &mut |method, params| waiting.call(method, params),
        &mut || started.elapsed(),
        &mut |pause| waiting.pause(pause),
    )
}

pub(super) fn desktop_wait_for_with(
    params: &serde_json::Value,
    memory: &computer_use::eye::Memory,
    helper: computer_use::eye::Call<'_>,
    elapsed: &mut dyn FnMut() -> std::time::Duration,
    sleep: &mut dyn FnMut(std::time::Duration),
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    use zerocode_core::computer_use::{
        COMPUTER_WAIT_FOR_POLL_MS, desktop_wait_for_ms, wait_for_retries, wait_for_settled,
    };
    let absent = params.get("absent").and_then(serde_json::Value::as_bool) == Some(true);
    let wanted_title = params
        .get("window")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let scoped = ["app", "windowId", "windowIndex"]
        .iter()
        .any(|key| params.get(key).is_some());
    let title_app = params
        .get("app")
        .and_then(serde_json::Value::as_str)
        .filter(|app| !app.trim().is_empty());
    if wanted_title.is_some()
        && (params.get("windowId").is_some()
            || params.get("windowIndex").is_some()
            || (title_app.is_none() && (scoped || params["background"] == true)))
    {
        return Err(computer_use::ComputerUseError::new(
            zerocode_core::computer_use_protocol::error_code::INVALID_ARGUMENT,
            "a background title wait needs --app. A title cannot be combined with a window ID or index",
        ));
    }
    let (budget_ms, capped) =
        desktop_wait_for_ms(params.get("timeoutMs").and_then(serde_json::Value::as_u64));
    let mut probe = params.clone();
    if let Some(object) = probe.as_object_mut() {
        for key in ["timeoutMs", "absent", "window"] {
            object.remove(key);
        }
    }
    let budget = std::time::Duration::from_millis(budget_ms);
    let poll = std::time::Duration::from_millis(COMPUTER_WAIT_FOR_POLL_MS);
    let mut looks = 0_u32;
    // An OCR wait reads the screen again only after the eye saw it change
    // where it reads; without the eye it reads every time.
    let reads_pixels = wanted_title.is_none()
        && probe.get("ocr").and_then(serde_json::Value::as_bool) == Some(true)
        && !scoped;
    let mut gate = reads_pixels
        .then(|| computer_use::eye::Gate::new(memory, &probe, helper))
        .flatten();
    let mut last_read = serde_json::Value::Null;
    // What the last desktop reading matched in ZeroCode's own windows and
    // left out: the agent's own words are not the app's answer.
    let mut excluded_regions = false;
    loop {
        looks += 1;
        let unchanged =
            gate.as_mut().is_some_and(|gate| !gate.read(helper)) && !last_read.is_null();
        let seen = if unchanged {
            Ok(last_read.clone())
        } else if let Some(title) = wanted_title.as_deref() {
            let listing = match title_app {
                Some(app) => helper("listWindows", serde_json::json!({"app": app})),
                None => helper("listAllWindows", serde_json::json!({})),
            };
            listing.and_then(|answer| title_observation(answer, title_app, title))
        } else {
            let asked = computer_use::eye::reading_with(memory, &probe, helper);
            helper("findElements", asked)
        };
        let seen = match seen {
            Ok(answer) => {
                if scoped && wanted_title.is_none() {
                    checked_wait_scope(params, &answer)?;
                }
                excluded_regions = answer
                    .get(zerocode_core::computer_use_protocol::eye::EXCLUDED_REGIONS_KEY)
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|regions| !regions.is_empty());
                Some(answer)
            }
            Err(error) if wait_for_retries(&error.code) => None,
            Err(error) => return Err(error),
        };
        last_read = seen.clone().unwrap_or(serde_json::Value::Null);
        let matches = seen.as_ref().and_then(|answer| answer.get("matches"));
        let count = matches
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len);
        if seen.is_some() && wait_for_settled(count, absent) {
            let mut result = serde_json::json!({
                "satisfied": true,
                "absent": absent,
                "looks": looks,
                "reads": gate.as_ref().map_or(looks, |gate| gate.reads),
                "elapsedMs": u64::try_from(elapsed().as_millis()).unwrap_or(u64::MAX),
                "budgetMs": budget_ms,
                "budgetCapped": capped,
                "matches": matches.cloned().unwrap_or_else(|| serde_json::json!([])),
            });
            if let Some(answer) = seen {
                for key in ["app", "window", "snapshotId"] {
                    if let Some(actual) = answer.get(key) {
                        result[key] = actual.clone();
                    }
                }
            }
            return Ok(result);
        }
        if elapsed().saturating_add(poll) >= budget {
            return Err(computer_use::ComputerUseError::new(
                zerocode_core::computer_use_protocol::error_code::TIMEOUT,
                format!(
                    "still {} after {} ms ({looks} looks, {count} matches{}{})",
                    if absent { "present" } else { "absent" },
                    elapsed().as_millis(),
                    gate.as_ref()
                        .map(|gate| format!(", {} reads", gate.reads))
                        .unwrap_or_default(),
                    if excluded_regions {
                        "; ZeroCode's own window regions were excluded — the app may be behind them"
                            .to_string()
                    } else {
                        String::new()
                    },
                ),
            ));
        }
        sleep(poll);
    }
}

/// Preserve app scope even when there are no matches. A missing list or
/// a row without proof of ownership cannot establish that a title is gone.
fn title_observation(
    mut answer: serde_json::Value,
    title_app: Option<&str>,
    title: &str,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    use zerocode_core::computer_use::window_title_matches;
    let invalid = || {
        computer_use::ComputerUseError::new(
            "window_scope_unverified",
            "the window list did not prove its app or windows",
        )
    };
    let owner = title_app
        .map(|app| {
            use zerocode_core::computer_use_protocol::identity::AppQuery;
            let pid = answer["app"]["pid"]
                .as_u64()
                .filter(|pid| *pid > 0)
                .ok_or_else(invalid)?;
            if let AppQuery::Pid(requested) = AppQuery::parse(app)?
                && u64::from(requested) != pid
            {
                return Err(invalid());
            }
            Ok(pid)
        })
        .transpose()?;
    let mut windows = answer["windows"].take();
    let rows = windows.as_array_mut().ok_or_else(invalid)?;
    if let Some(pid) = owner
        && rows.iter().any(|row| {
            row["app"]["pid"] != pid
                || row["id"].as_u64().is_none_or(|n| n == 0)
                || !row["title"].is_string()
        })
    {
        return Err(invalid());
    }
    rows.retain(|window| {
        window["own"] != true
            && window["title"]
                .as_str()
                .is_some_and(|shown| window_title_matches(shown, title))
    });
    let mut result = serde_json::json!({"matches": windows});
    if owner.is_some() {
        result["app"] = answer["app"].take();
    }
    Ok(result)
}

fn checked_wait_scope(
    params: &serde_json::Value,
    answer: &serde_json::Value,
) -> Result<(), computer_use::ComputerUseError> {
    let actual = answer
        .pointer("/window/id")
        .and_then(serde_json::Value::as_u64)
        .filter(|id| *id > 0)
        .ok_or_else(|| {
            computer_use::ComputerUseError::new(
                "window_scope_unverified",
                "the wait observation did not identify its actual window",
            )
        })?;
    if params
        .get("windowId")
        .is_some_and(|expected| expected.as_u64() != Some(actual))
    {
        return Err(computer_use::ComputerUseError::new(
            "window_scope_mismatch",
            "the wait observation came from a different window",
        ));
    }
    if params.get("app").is_some()
        && answer
            .get("app")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|app| app.trim().is_empty())
    {
        return Err(computer_use::ComputerUseError::new(
            "window_scope_unverified",
            "the wait observation did not identify its actual app",
        ));
    }
    if answer
        .get("matches")
        .and_then(serde_json::Value::as_array)
        .is_none()
    {
        return Err(computer_use::ComputerUseError::new(
            "window_scope_unverified",
            "the wait observation did not include an element search result",
        ));
    }
    Ok(())
}

/// QA's comparison (§4): the baseline file against another file or, by
/// default, the screen as it is now (the helper's full-resolution frame);
/// the diff picture is exported beside the screenshots.
pub(super) fn desktop_compare(
    params: &serde_json::Value,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    use zerocode_core::computer_use_protocol::error_code;
    let read = |key: &str| -> Result<Option<Vec<u8>>, computer_use::ComputerUseError> {
        params
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(|path| {
                std::fs::read(path).map_err(|error| {
                    computer_use::ComputerUseError::new(
                        error_code::INVALID_ARGUMENT,
                        format!("could not read {path}: {error}"),
                    )
                })
            })
            .transpose()
    };
    let baseline = read("baseline")?.ok_or_else(|| {
        computer_use::ComputerUseError::new(
            error_code::INVALID_ARGUMENT,
            "missing required --baseline",
        )
    })?;
    let against = match read("against")? {
        Some(bytes) => bytes,
        None => {
            // The screen is taken the way the baseline was: a bounded
            // `screenshot` baseline against the bounded picture, a
            // full-resolution one against full resolution — the same pixels
            // for the same screen, never one resampled against the other.
            let mut ask = serde_json::Map::new();
            for key in ["display", "region"] {
                if let Some(value) = params.get(key) {
                    ask.insert(key.to_string(), value.clone());
                }
            }
            let shoot = |full_res: bool| {
                let mut ask = ask.clone();
                if full_res {
                    ask.insert("fullRes".into(), serde_json::Value::Bool(true));
                }
                computer_use::call("screenshotDesktop", serde_json::Value::Object(ask)).and_then(
                    |frame| {
                        computer_use::screenshot_png(&frame).ok_or_else(|| {
                            computer_use::ComputerUseError::new(
                                error_code::SCREENSHOT_FAILED,
                                "the helper answered without a frame",
                            )
                        })
                    },
                )
            };
            let bounded = shoot(false)?;
            let size = computer_use::compare::png_size;
            if size(&bounded).is_some() && size(&bounded) == size(&baseline) {
                bounded
            } else {
                shoot(true)?
            }
        }
    };
    let (mut answer, picture) = computer_use::compare::compare(
        &baseline,
        &against,
        params.get("maxDiff").and_then(serde_json::Value::as_f64),
    )?;
    // The diff picture takes the screenshot road out: a private file, named.
    use base64::Engine as _;
    let mut exported = serde_json::json!({
        "screenshot": { "data": base64::engine::general_purpose::STANDARD.encode(picture) }
    });
    computer_use::export_screenshot(&mut exported, None);
    answer["diffPath"] = exported
        .pointer("/screenshot/path")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    Ok(answer)
}

/// A QA scenario's verdict, into the folder the request belongs to.
pub(super) fn answer_verdict(
    command: &zerocode_core::computer_use::ComputerCommand,
    argv: &[String],
    dir: Option<&Path>,
) -> zerocode_hookd::TeamAnswer {
    use zerocode_core::computer_use_protocol::error_code;
    let Some(dir) = dir else {
        return computer_cli_error(
            command.json,
            error_code::INVALID_ARGUMENT,
            "a verdict needs an evidence folder — this pane belongs to no run and no session stands",
        );
    };
    let pass = command
        .params
        .get("pass")
        .and_then(serde_json::Value::as_bool)
        == Some(true);
    let reason = command
        .params
        .get("reason")
        .and_then(serde_json::Value::as_str);
    match computer_use::evidence::write_verdict(dir, argv, pass, reason, now_epoch_ms()) {
        Ok(file) => {
            // The folder's report, rendered from its files now that the
            // verdict is among them (§3.5) — none at `off`; a report that
            // could not be written is said, the verdict stands.
            let (report, report_error) = match computer_use::report::write(dir) {
                Ok(report) => (report.map(|path| path.display().to_string()), None),
                Err(why) => (None, Some(why)),
            };
            let result = serde_json::json!({
                "pass": pass, "reason": reason, "dir": dir.display().to_string(), "file": file.display().to_string(),
                "report": report, "reportError": report_error,
            });
            let envelope = serde_json::json!({ "ok": true, "result": result });
            if command.json {
                computer_said(format!("{envelope}\n"))
            } else {
                computer_said(format!(
                    "verdict: {} — {}{}\n",
                    if pass { "pass" } else { "fail" },
                    reason.unwrap_or(dir.to_str().unwrap_or_default()),
                    result["report"]
                        .as_str()
                        .map_or(String::new(), |report| format!(" · report: {report}"))
                ))
            }
        }
        Err(why) => computer_cli_error(command.json, error_code::ACCESSIBILITY_ERROR, &why),
    }
}

/// The line a Flow's verdict is logged as: the `verdict` verb's own words,
/// so the log reads back the way a hand-written verdict does.
fn verdict_words(pass: bool, reason: Option<&str>) -> Vec<String> {
    let mut words = vec![
        zerocode_core::computer_use::ComputerMethod::Verdict
            .verb_name()
            .to_string(),
        if pass { "--pass" } else { "--fail" }.to_string(),
    ];
    if let Some(reason) = reason {
        words.extend(["--reason".to_string(), reason.to_string()]);
    }
    words
}

/// What `evidence` answers for a folder: its last steps — and, asked
/// `--verify`, whether the folder's report and verdict reproduce from its
/// files alone (`computer_use::report::verify`).
pub(super) fn evidence_report(
    command: &zerocode_core::computer_use::ComputerCommand,
    dir: Option<&Path>,
) -> serde_json::Value {
    let last = command
        .params
        .get("last")
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(computer_use::evidence::REPORT_STEPS);
    let mut report = computer_use::evidence::report(dir, last);
    if command
        .params
        .get("verify")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        report["verify"] = dir.map_or(serde_json::Value::Null, |dir| {
            serde_json::to_value(computer_use::report::verify(dir))
                .unwrap_or(serde_json::Value::Null)
        });
    }
    report
}

/// An answered command's envelope as the CLI prints it: JSON when asked,
/// else the verb's own pretty form.
pub(super) fn said_envelope(
    command: &zerocode_core::computer_use::ComputerCommand,
    result: serde_json::Value,
) -> zerocode_hookd::TeamAnswer {
    said_envelope_at(command, result, None)
}

fn said_envelope_at(
    command: &zerocode_core::computer_use::ComputerCommand,
    result: serde_json::Value,
    context: Option<&computer_use::surface_execution::Context>,
) -> zerocode_hookd::TeamAnswer {
    let envelope = computer_use::surface_execution::envelope(command, result, context);
    if command.json {
        computer_said(format!("{envelope}\n"))
    } else {
        let mut said = computer_pretty(command.method, &envelope["result"]);
        // Asked what changed, with no earlier look of the place: that is not
        // "nothing", and only the command tells it from a look not asked.
        if command.params["diff"] == true && envelope["result"]["changed"].is_null() {
            said.push_str(
                "\nchanged: unknown (nothing to compare it with; look again with --diff)",
            );
        }
        computer_said(format!("{said}\n"))
    }
}

/// Run a program the way a person would from a terminal, bounded by the
/// tables (`COMPUTER_RUN_MAX_MS`, `COMPUTER_RUN_MAX_BYTES`): spawn it, read
/// both streams to the end on their own threads, and kill it at the budget.
/// The answer says what it printed, how it ended, and whether anything was
/// cut — never a hang, never an unbounded blob.
pub(super) fn desktop_run(
    params: &serde_json::Value,
) -> Result<serde_json::Value, computer_use::ComputerUseError> {
    use zerocode_core::computer_use::{desktop_run_ms, desktop_run_output};
    computer_run_admitted()?;
    let program = params
        .get("program")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let args: Vec<&str> = params
        .get("args")
        .and_then(serde_json::Value::as_str)
        .map(|words| words.split_whitespace().collect())
        .unwrap_or_default();
    let (budget_ms, capped) =
        desktop_run_ms(params.get("timeoutMs").and_then(serde_json::Value::as_u64));
    let mut command = crate::proc::quiet_command(program);
    command
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(cwd) = params.get("cwd").and_then(serde_json::Value::as_str) {
        command.current_dir(cwd);
    }
    let started = std::time::Instant::now();
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return Ok(serde_json::json!({
                "program": program, "spawned": false, "error": error.to_string(),
            }));
        }
    };
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let out_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stdout.as_mut() {
            bytes = bounded_computer_run_output(pipe);
        }
        bytes
    });
    let err_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stderr.as_mut() {
            bytes = bounded_computer_run_output(pipe);
        }
        bytes
    });
    let budget = std::time::Duration::from_millis(budget_ms);
    let poll = COMPUTER_STOP_POLL;
    let mut timed_out = false;
    let mut cancelled = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() >= budget => {
                timed_out = true;
                let _ = child.kill();
                break child.wait().ok();
            }
            Ok(None) => {
                if let Err(error) = computer_run_admitted() {
                    cancelled = Some(error);
                    let _ = child.kill();
                    break child.wait().ok();
                }
                std::thread::sleep(poll);
            }
            Err(_) => {
                let _ = child.kill();
                break child.wait().ok();
            }
        }
    };
    let (stdout_text, stdout_cut) = desktop_run_output(&out_reader.join().unwrap_or_default());
    let (stderr_text, stderr_cut) = desktop_run_output(&err_reader.join().unwrap_or_default());
    if let Some(error) = cancelled {
        return Err(error);
    }
    Ok(serde_json::json!({
        "program": program,
        "spawned": true,
        "exitCode": status.and_then(|status| status.code()),
        "timedOut": timed_out,
        "budgetMs": budget_ms,
        "budgetCapped": capped,
        "elapsedMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "stdout": stdout_text,
        "stderr": stderr_text,
        "truncated": stdout_cut || stderr_cut,
    }))
}

fn computer_run_admitted() -> Result<(), computer_use::ComputerUseError> {
    computer_use::input_policy::ensure_current()?;
    computer_use::guard::stopped_reason()
        .map_or(Ok(()), |reason| Err(computer_use::guard::refusal(&reason)))
}

/// How often a command that holds the desk — a program's run, every wait —
/// reads the window's stop: well inside the 200 ms a stop has to end it.
const COMPUTER_STOP_POLL: std::time::Duration = std::time::Duration::from_millis(20);

/// The one way every wait waits (t-66760 b2): a `wait`, a `wait-for`, a
/// `watch` and a `sound-wait` pause and look through it, so a stop made
/// while it waits ends it at once — the window's stop (the band, an agent's
/// `stop`) read every `COMPUTER_STOP_POLL`, and the person's chord, which
/// the window hears only by asking, asked of the helper every
/// `COMPUTER_WAIT_FOR_POLL_MS` without waiting behind a request in flight.
/// A wait asked under a stop is a look, as it was: that stop does not end
/// it, and one made over it does. Between its looks a wait holds nothing:
/// the helper's session is taken by a look's own request alone.
pub(super) struct Waiting<'a> {
    helper: &'a dyn HelperRoads,
    app: Option<&'a AppHandle>,
    /// The revision of the stop standing when the wait was asked.
    asked_under: Option<u64>,
    heard: std::cell::Cell<Option<std::time::Instant>>,
}

impl<'a> Waiting<'a> {
    pub(super) fn new(helper: &'a dyn HelperRoads, app: Option<&'a AppHandle>) -> Self {
        let asked_under = WALK_BEGAN_UNDER.get().unwrap_or_else(|| {
            let (standing, revision) = computer_use::guard::snapshot();
            standing.map(|_| revision)
        });
        Self {
            helper,
            app,
            asked_under,
            heard: std::cell::Cell::new(None),
        }
    }

    /// The stop that ends the wait, as its refusal, if one was made since
    /// the wait was asked — the helper asked first when its turn has come.
    pub(super) fn stopped(&self) -> Result<(), computer_use::ComputerUseError> {
        computer_use::input_policy::ensure_current()?;
        if computer_use::caller_disconnected() || computer_use::request_expired() {
            return Err(computer_use::ComputerUseError::new(
                zerocode_core::computer_use_protocol::error_code::ACTION_TIMEOUT,
                "request deadline elapsed or caller disconnected during wait",
            ));
        }
        let pace = std::time::Duration::from_millis(
            zerocode_core::computer_use::COMPUTER_WAIT_FOR_POLL_MS,
        );
        if self.heard.get().is_none_or(|at| at.elapsed() >= pace) {
            self.heard.set(Some(std::time::Instant::now()));
            if let Some(heard) = self.helper.status_now() {
                adopt_helper_stop(&heard, self.app);
            }
        }
        match computer_use::guard::snapshot() {
            (Some(reason), revision) if self.asked_under != Some(revision) => {
                Err(computer_use::guard::refusal(&reason))
            }
            _ => Ok(()),
        }
    }

    /// Sleep `length`, or less once a stop stands.
    pub(super) fn pause(&self, length: std::time::Duration) {
        let until = std::time::Instant::now() + length;
        while self.stopped().is_ok() {
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return;
            }
            std::thread::sleep(left.min(COMPUTER_STOP_POLL));
        }
    }

    /// The helper's answer — or, while a stop stands, the stop's refusal.
    pub(super) fn call(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, computer_use::ComputerUseError> {
        self.stopped()?;
        computer_use::call(method, params)
    }
}

thread_local! {
    /// The stop standing when the walk this thread walks began, by its
    /// revision; `None` outside a walk (t-66760). A walk's waits are its
    /// steps: a stop made since the walk began ends them, as it refuses its
    /// acts at their door.
    static WALK_BEGAN_UNDER: std::cell::Cell<Option<Option<u64>>> =
        const { std::cell::Cell::new(None) };
}

/// The walk this thread walks, while it lives (t-66760).
struct Walking(Option<Option<u64>>);

impl Walking {
    fn begin() -> Self {
        let (standing, revision) = computer_use::guard::snapshot();
        Self(WALK_BEGAN_UNDER.replace(Some(standing.map(|_| revision))))
    }
}

impl Drop for Walking {
    fn drop(&mut self) {
        WALK_BEGAN_UNDER.set(self.0);
    }
}

/// The stop standing, if one stands, as a wait names it (t-66760): who
/// stopped it — the person (their chord, their band, or a stop they may have
/// made) or an agent's `stop` — and the window's one sentence for its reason
/// and who lifts it.
fn standing_stop() -> Option<(&'static str, computer_use::ComputerUseError)> {
    Some(computer_use::guard::observe_stop()?.refusal())
}

/// A wait's refusal by the stop that ended it (t-66760), naming who stopped
/// it.
fn stopped_wait(json: bool) -> Option<zerocode_hookd::TeamAnswer> {
    let (by, refusal) = standing_stop()?;
    Some(computer_cli_error_with(
        json,
        &refusal.code,
        &refusal.message,
        Some((zerocode_core::computer_use::STOPPED_BY_KEY, by)),
        None,
    ))
}

pub(super) fn bounded_computer_run_output(mut reader: impl std::io::Read) -> Vec<u8> {
    use std::io::Read as _;
    let limit = u64::try_from(zerocode_core::computer_use::COMPUTER_RUN_MAX_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::new();
    let _ = reader.by_ref().take(limit).read_to_end(&mut bytes);
    let _ = std::io::copy(&mut reader, &mut std::io::sink());
    bytes
}

pub(super) fn computer_said(stdout: impl Into<String>) -> zerocode_hookd::TeamAnswer {
    zerocode_hookd::TeamAnswer {
        stdout: stdout.into(),
        stderr: String::new(),
        exit_code: 0,
    }
}

pub(super) fn computer_refused(stderr: impl Into<String>) -> zerocode_hookd::TeamAnswer {
    zerocode_hookd::TeamAnswer {
        stdout: String::new(),
        stderr: format!("{}\n", stderr.into().trim_end()),
        exit_code: 1,
    }
}

/// What the window adds to an act before it reaches the helper: whose pointer it
/// draws, and how much its answer carries. A lone act answers what it changed: the
/// numbers in the agent's last look still hold, so a tree after every press is
/// thousands of tokens nobody needs.
fn shape_the_act(
    command: &mut zerocode_core::computer_use::ComputerCommand,
    actor: Option<run_evidence::Actor>,
) {
    let method = command.method;
    let Some(params) = command.params.as_object_mut() else {
        return;
    };
    if let Some(pane) = actor.and_then(|actor| actor.pane) {
        params.insert("agent".into(), pane.into());
    }
    if !method.is_app_act() || !params.contains_key("app") {
        return;
    }
    let on = |params: &serde_json::Map<String, serde_json::Value>, key: &str| {
        params.get(key) == Some(&serde_json::Value::Bool(true))
    };
    let after_act = if on(params, "noState") {
        Some("none")
    } else if on(params, "fullState") {
        None
    } else {
        Some("changes")
    };
    if let Some(after_act) = after_act {
        params.insert("afterAct".into(), after_act.into());
    }
}

pub(super) fn computer_cli_error(
    json: bool,
    code: &str,
    message: &str,
) -> zerocode_hookd::TeamAnswer {
    computer_cli_error_with(json, code, message, None, None)
}

/// [`computer_cli_error`] with one word its error carries besides its code
/// and message — a stopped wait's `stoppedBy` (t-66760).
///
/// Keep the provider's delivery word for existing consumers. No input sent
/// does not authorize a retry after the person took control.
fn computer_cli_error_with(
    json: bool,
    code: &str,
    message: &str,
    besides: Option<(&str, &str)>,
    delivery: Option<&str>,
) -> zerocode_hookd::TeamAnswer {
    use zerocode_core::computer_use::{refusal_delivery, refusal_next};
    use zerocode_core::computer_use_protocol::{NOT_DELIVERED, error_code as e};
    let receipt = delivery.unwrap_or(NOT_DELIVERED);
    let mut answer = serde_json::json!({"ok":false, "error":{
        "code":code, "message":message, "delivery":receipt,
    }});
    let state = refusal_delivery(&answer);
    let (next, advice) = refusal_next(state);
    let unverified = state != NOT_DELIVERED;
    if json {
        let error = &mut answer["error"];
        if unverified && receipt == NOT_DELIVERED {
            error["delivery"] = state.into();
        }
        let unsafe_retry = unverified || matches!(code, e::STOPPED | e::PERSON_TOOK_CONTROL);
        error["retry"] = if unsafe_retry { "unsafe" } else { "safe" }.into();
        error["next"] = next.into();
        if let Some((key, word)) = besides {
            error[key] = serde_json::Value::from(word);
        }
        computer_refused(answer.to_string())
    } else {
        let recovery = if unverified {
            format!("; {advice}")
        } else {
            String::new()
        };
        computer_refused(format!(
            "{}: {message}{recovery}",
            zerocode_core::computer_use::COMPUTER_CLI
        ))
    }
}

/// Why a look that asked for a picture answers none.
fn no_picture(value: &serde_json::Value) -> Option<String> {
    let file = value.pointer("/screenshot/path");
    let why = value
        .get("screenshotStatus")
        .filter(|why| file.is_none() && !why.is_null() && why["state"] != "skipped")?;
    Some(format!("no picture: {why}"))
}

/// A look in words: its picture's file and how its pixels lie on the screen,
/// what changed, the words that were read and the numbers put on the picture.
/// The tree is `get-app-state`'s to print. (Of 148 `observe` in 14 days of
/// records, 113 were cut by a script of some 500 characters down to the
/// picture's path.)
fn look_in_words(value: &serde_json::Value) -> String {
    use serde_json::Value;
    use zerocode_core::computer_use_protocol::frame::ShotFrame;
    use zerocode_core::computer_use_protocol::marks::{LOOK_ID_KEY, legend_line};
    use zerocode_core::computer_use_protocol::words::{ReadLine, reading_order};

    let list = |pointer: &str| value.pointer(pointer).and_then(Value::as_array);
    let whole = |number: &Value| number.as_f64().unwrap_or_default().round();
    let mut said = Vec::new();
    if let Some(path) = value.pointer("/screenshot/path").and_then(Value::as_str) {
        let placed = ShotFrame::from_answer(value).map_or_else(String::new, |placed| {
            let (x, y) = placed.origin();
            format!(" (origin {x},{y} scale {})", placed.scale())
        });
        said.push(format!("Screenshot: {path}{placed}"));
    }
    said.extend(no_picture(value));
    if let Some(changed) = list("/changed") {
        let places: Vec<String> = changed
            .iter()
            .map(|at| {
                let [x, y, width, height] =
                    ["x", "y", "width", "height"].map(|key| whole(&at[key]));
                format!("{x},{y} {width}x{height}")
            })
            .collect();
        let share = value["changedShare"].as_f64().unwrap_or_default() * 100.0;
        said.push(if places.is_empty() {
            "changed: nothing".into()
        } else {
            format!("changed: {share:.1}% — {}", places.join("; "))
        });
    }
    if value["stuck"] == true {
        said.push("stuck: the same act again and again, and nothing changed".into());
    }
    if value["settle"]["settled"] == false {
        let waited = &value["settle"]["waitedMs"];
        said.push(format!("not seen to go still in {waited} ms"));
    }
    if let Some(count) = value.get(crate::emulator::checks::COUNT_KEY) {
        said.push(format!("shown by {count}"));
    }
    if let Some(read) = list("/text") {
        said.push("read, each at its middle:".into());
        said.extend(
            reading_order(read.iter().filter_map(ReadLine::from_value).collect())
                .iter()
                .map(|line| {
                    let (x, y) = line.center();
                    format!("{x:.0},{y:.0} {}", line.text)
                }),
        );
    }
    if let Some(marks) = value.get("marks").filter(|marks| !marks.is_null()) {
        match list("/marks/items") {
            Some(items) => {
                let look = marks[LOOK_ID_KEY].as_str().unwrap_or_default();
                said.push(format!("{LOOK_ID_KEY}: {look}"));
                said.extend(items.iter().filter_map(legend_line));
                if let Some(left @ 1..) = marks["omitted"].as_u64() {
                    said.push(format!("omitted: {left} (use find or scroll)"));
                }
            }
            None => said.push(format!("marks: {marks}")),
        }
    }
    if let Some(count) = value.pointer("/tree/elementCount").and_then(Value::as_u64) {
        said.push(format!("tree: {count} elements (get-app-state prints it)"));
    }
    said.join("\n")
}

pub(super) fn computer_pretty(
    method: zerocode_core::computer_use::ComputerMethod,
    value: &serde_json::Value,
) -> String {
    use zerocode_core::computer_use::ComputerMethod;
    match method {
        ComputerMethod::ListApps => value
            .get("apps")
            .and_then(serde_json::Value::as_array)
            .map(|apps| {
                apps.iter()
                    .map(|app| {
                        format!(
                            "{}\tpid:{}\t{}",
                            app.get("name")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("app"),
                            app.get("pid")
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or_default(),
                            app.get("bundleId")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or_default(),
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_else(|| "No apps found.".into()),
        ComputerMethod::ListWindows => value
            .get("windows")
            .and_then(serde_json::Value::as_array)
            .map(|windows| {
                windows
                    .iter()
                    .map(|window| {
                        format!(
                            "[{}] id:{} \"{}\" ({}x{})",
                            window
                                .get("index")
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or_default(),
                            window
                                .get("id")
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or_default(),
                            window
                                .get("title")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or_default(),
                            window
                                .get("width")
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or_default(),
                            window
                                .get("height")
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or_default(),
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_else(|| "No windows found.".into()),
        ComputerMethod::GetAppState => {
            let tree = value
                .pointer("/snapshot/treeText")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let screenshot = value
                .pointer("/screenshot/path")
                .and_then(serde_json::Value::as_str)
                .map(|path| format!("Screenshot: {path}"))
                .or_else(|| no_picture(value))
                .map(|line| format!("\n{line}"))
                .unwrap_or_default();
            format!("{tree}{screenshot}")
        }
        ComputerMethod::Observe | ComputerMethod::Screenshot | ComputerMethod::Zoom => {
            look_in_words(value)
        }
        // A person's turn whose code the window typed says what went in, where,
        // and how the field read back — one line a script can read and nothing
        // that was typed. Any other answer is the pretty JSON every verb prints.
        ComputerMethod::Handoff if value.get("entered") == Some(&serde_json::Value::Bool(true)) => {
            format!(
                "entered {} characters into {} ({})",
                value
                    .get("codeLength")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default(),
                value
                    .pointer("/into/verb")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default(),
                value
                    .get("verification")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("none"),
            )
        }
        _ => serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()),
    }
}

pub(super) fn browser_said(stdout: impl Into<String>) -> zerocode_hookd::TeamAnswer {
    zerocode_hookd::TeamAnswer {
        stdout: stdout.into(),
        stderr: String::new(),
        exit_code: 0,
    }
}

/// An answer whose words the PAGE wrote — a title, visible text, a console
/// line, a request URL, an evaluated value — handed to the agent inside the
/// one fence every agent road uses (`zerocode_core::untrusted`). These tabs
/// carry the person's signed-in sessions, so a page's text is the likeliest
/// place for an order aimed at the agent to hide. Host-made answers (a label,
/// a click report, a wait's yes) stay [`browser_said`]. The door already
/// bounds each answer, so the fence adds its markers and cuts nothing.
pub(super) fn page_said(source: &str, words: impl Into<String>) -> zerocode_hookd::TeamAnswer {
    browser_said(zerocode_core::untrusted::fence(
        source,
        &words.into(),
        usize::MAX,
    ))
}

/// The source a fence names when the words came from every open tab at
/// once (`list`, `tabs`) rather than one page.
const EVERY_TAB: &str = "browser tabs";

/// A refusal whose words the page wrote — a fill whose fields did not all
/// take says each field's words and what it holds — in the same fence, on
/// the road a refusal travels (the bridge hands an agent only stderr when
/// the exit code is not zero).
pub(super) fn page_refused(source: &str, words: impl Into<String>) -> zerocode_hookd::TeamAnswer {
    browser_refused(zerocode_core::untrusted::fence(
        source,
        &words.into(),
        usize::MAX,
    ))
}

pub(super) fn browser_refused(stderr: impl Into<String>) -> zerocode_hookd::TeamAnswer {
    zerocode_hookd::TeamAnswer {
        stdout: String::new(),
        stderr: stderr.into(),
        exit_code: 1,
    }
}

/// Whether a call asks for its answer as JSON: a `--json` after the label,
/// on any verb but `read`, whose second word is a selector.
fn answers_json(argv: &[String]) -> bool {
    argv.first().is_some_and(|verb| verb != "read")
        && argv.iter().skip(2).any(|word| word == "--json")
}

/// A work browser's refusal at its door, in the shape the call asked for
/// (t-66200): a paused tab answers a `--json` call with who lifts the pause
/// in a field — `{"ok":false,"error":{"code":"workspace_paused","resume":…}}`
/// — and any other call with the line that carries it as a token
/// (`workspace_paused[resume=…]: …`). A tab the person holds answers the
/// same way under its own code, `resume` the person (t-67064).
pub(super) fn door_refused(argv: &[String], error: &str) -> zerocode_hookd::TeamAnswer {
    use zerocode_core::agent_browser::{WORKSPACE_PAUSED, WORKSPACE_PERSON_CONTROLLED};
    let held = crate::browser_workspace::paused_resume(error)
        .map(|(resume, message)| (WORKSPACE_PAUSED, resume, message))
        .or_else(|| {
            crate::browser_workspace::person_controlled_words(error).map(|message| {
                (
                    WORKSPACE_PERSON_CONTROLLED,
                    crate::browser_workspace::Resume::Person,
                    message,
                )
            })
        });
    match held {
        Some((code, resume, message)) if answers_json(argv) => browser_refused(format!(
            "{}\n",
            json!({
                "ok": false,
                "error": {
                    "code": code,
                    "resume": resume,
                    "message": message,
                },
            })
        )),
        None if answers_json(argv) => {
            let (code, message) = page_failure_code(error)
                .map(|code| (code, error))
                .or_else(|| {
                    error.split_once(": ").filter(|(prefix, _)| {
                        !prefix.is_empty()
                            && prefix.bytes().all(|byte| {
                                byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                            })
                    })
                })
                .unwrap_or(("browser_refused", error));
            browser_refused(format!(
                "{}\n",
                json!({
                    "ok": false,
                    "error": {
                        "code": code,
                        "message": message,
                    },
                })
            ))
        }
        _ => browser_refused(format!("zerocode-browser: {error}\n")),
    }
}

/// The code a `--json` refusal carries for the door's own words of a page
/// that did not answer (t-158182): one that ran out of time or answered
/// nothing readable is the protocol's `timeout`, one gone under the call
/// `window_not_found` — what a walk reads as `look_timeout` and `no_window`,
/// as it reads the same words on a plain line.
fn page_failure_code(error: &str) -> Option<&'static str> {
    use crate::cmd::browser::{
        PAGE_ANSWER_UNREADABLE, PAGE_GONE, PAGE_SEND_FAILED, PAGE_TIMED_OUT,
    };
    use zerocode_core::computer_use_protocol::error_code;
    if [PAGE_TIMED_OUT, PAGE_ANSWER_UNREADABLE].contains(&error) {
        Some(error_code::TIMEOUT)
    } else if [PAGE_GONE, PAGE_SEND_FAILED].contains(&error) {
        Some(error_code::WINDOW_NOT_FOUND)
    } else {
        None
    }
}

/// A failed look's answer, ended with what to do next (t-67064): a line
/// after its refusal, or `error.next` of a refusal that is one JSON object.
pub(super) fn say_next(answer: &mut zerocode_hookd::TeamAnswer, next: &str) {
    if let Ok(serde_json::Value::Object(mut object)) =
        serde_json::from_str::<serde_json::Value>(&answer.stderr)
        && let Some(serde_json::Value::Object(error)) = object.get_mut("error")
    {
        error.insert("next".into(), json!(next));
        answer.stderr = format!("{}\n", serde_json::Value::Object(object));
        return;
    }
    if !answer.stderr.is_empty() && !answer.stderr.ends_with('\n') {
        answer.stderr.push('\n');
    }
    answer
        .stderr
        .push_str(&format!("zerocode-browser: {next}\n"));
}

/// Whether a pane's main document is loading, by the window's own record
/// of it — what a look that went unanswered tells its agent (t-67064).
fn page_loading(state: &AppState, label: &str) -> bool {
    state
        .browser_records()
        .get(label)
        .is_some_and(|record| record.nav.observed(std::time::Instant::now()) == NavState::Loading)
}

/// A label this window did not make: the one list an agent reads its labels
/// from is the next step (t-67064). A walk's look refused so found no pane
/// (t-70425).
pub(crate) const NOT_A_PANE: &str = "zerocode-browser: 이 창이 만든 브라우저 판이 아닙니다 — zerocode-browser tabs로 라벨을 확인하세요\n";

/// A read's words — the page's title and address, the fields to write in where
/// it has any (`fields`), then its text, then a selector read's reduced DOM.
/// The one formatter both read roads print through, inside the read arm's one
/// fence: the plain read's and the read seat's, so a page the seat hands back
/// whole is the plain read's bytes.
pub(super) fn read_words(report: cmd::browser::BrowserReadReport, fields: &str) -> String {
    let detail = report
        .dom
        .map(|dom| format!("\nDOM:\n{dom}\n"))
        .unwrap_or_default();
    let cut = if report.truncated {
        "(잘림: 본문이 더 깁니다 — 앞부분만 실었습니다)\n"
    } else {
        ""
    };
    format!(
        "제목: {}\n주소: {}\n{fields}\n{}\n{}{}",
        report.title, report.url, report.text, cut, detail
    )
}

/// A typing's answer, on either road.
fn typed_answer(
    typed: Result<cmd::browser::BrowserInputReport, cmd::browser::BrowserRefusal>,
    dispatched: &mut crate::browser_workspace::Dispatch,
) -> zerocode_hookd::TeamAnswer {
    match typed {
        Ok(report) => browser_said(format!(
            "{}\n",
            cmd::browser::input_said(cmd::browser::TYPED_SAID, &report)
        )),
        Err(refusal) => executor_refused(dispatched, refusal),
    }
}

pub(super) fn found_answer(
    found: Result<Option<serde_json::Value>, cmd::browser::BrowserRefusal>,
    dispatched: &mut crate::browser_workspace::Dispatch,
) -> zerocode_hookd::TeamAnswer {
    match found {
        Ok(Some(found)) => browser_said(format!("{found}\n")),
        Ok(None) => browser_refused(
            "zerocode-browser: 찾기 결과를 읽을 수 없습니다 — 같은 찾기를 다시 보내세요\n",
        ),
        Err(refusal) => executor_refused(dispatched, refusal),
    }
}

tokio::task_local! {
    /// A command of the door's own, whose answer its agent is not shown.
    static OWN_LOOK: ();
}

/// The look a press by words (`click --text`) stands on, made by the door's
/// own `marks` where the tab stands as its agent left it (`admits_a_name`):
/// its agent sends one command, and the press is admitted against that look
/// as any press is. The refusal, when there is no look to press on.
async fn look_for_name(
    app: &AppHandle,
    argv: &[String],
    pane: Option<&str>,
    expected_revision: Option<u64>,
) -> Option<zerocode_hookd::TeamAnswer> {
    let state = app.state::<AppState>();
    let workspaces = &state.shell_runtime().browser_workspaces;
    let revision = match workspaces.admits_a_name(&argv[1], pane) {
        Ok(admitted) => expected_revision.or(admitted),
        Err(error) => return Some(door_refused(argv, &error)),
    };
    let look = ["marks".to_string(), argv[1].clone()];
    let looked = Box::pin(OWN_LOOK.scope(
        (),
        answer_browser_command(app, &look, pane, revision, &mut None),
    ))
    .await;
    (looked.exit_code != 0).then_some(looked)
}

/// `open <url> --read`: an `open`, and the `read` an agent sends right behind
/// it, for one asking. The two keep inside the door's one budget, so a page
/// slow to come never costs the agent its tab's name.
async fn open_and_read(
    app: &AppHandle,
    url: &str,
    pane: Option<&str>,
) -> zerocode_hookd::TeamAnswer {
    let until = tokio::time::Instant::now() + cmd::browser::BROWSER_DOOR_BUDGET;
    let open = ["open", url].map(str::to_string);
    let opened = Box::pin(answer_browser_command(app, &open, pane, None, &mut None)).await;
    let Some(label) = zerocode_core::agent_browser::opened_browser_label(&opened.stdout) else {
        return opened;
    };
    let read = ["read", label].map(str::to_string);
    let read = tokio::time::timeout_at(
        until,
        Box::pin(answer_browser_command(app, &read, pane, None, &mut None)),
    )
    .await;
    opened_and_read(label, read.ok())
}

/// Its answer: the tab first, on its own line as `open` says it, then what the
/// page shows — or why nothing was read (`None`: the page had not come yet)
/// and what to send for it. The tab is open either way, so it is no refusal.
pub(super) fn opened_and_read(
    label: &str,
    read: Option<zerocode_hookd::TeamAnswer>,
) -> zerocode_hookd::TeamAnswer {
    let shown = match read {
        Some(read) if read.exit_code == 0 => read.stdout,
        unread => format!(
            "{}아직 읽지 못했습니다 — zerocode-browser read {label}\n",
            unread.map_or_else(String::new, |refused| refused.stderr)
        ),
    };
    browser_said(cmd::browser::open_answer(label, true) + &shown)
}

/// The line between a stopped chain's refusal and the page it stopped at.
pub(crate) const CHAIN_STOPPED_SAID: &str = "앞 행동까지 된 지금 화면입니다 — 여기서 이어 가세요:";

/// The refusal that stopped a chain (`a && b && read`), ended with the page it
/// stopped at: what the read at its end would have said, had it been sent. A
/// page that did not answer (`None`: not in time) leaves the refusal alone.
pub(super) fn stopped_and_read(
    mut refused: zerocode_hookd::TeamAnswer,
    read: Option<zerocode_hookd::TeamAnswer>,
) -> zerocode_hookd::TeamAnswer {
    if let Some(read) = read.filter(|read| read.exit_code == 0) {
        let words = refused.stderr.trim_end();
        refused.stderr = format!("{words}\n{CHAIN_STOPPED_SAID}\n{}", read.stdout);
    }
    refused
}

/// An agent's own command, the person asked first about a press that pays,
/// moves money or deletes (§1.5), as they are about one in an app
/// ([`call_with_confirmation_asker`]). The page leaves such a control
/// unpressed; the tab is let go, for the person to take or to stop while their
/// card stands; and on their yes the command comes a second time, judged from
/// its start, for the page to press the control they were asked about.
async fn answer_asking_first(
    app: &AppHandle,
    argv: &[String],
    pane: Option<&str>,
    expected_revision: Option<u64>,
    control: &mut Option<crate::browser_workspace::StepControl>,
    asked: &zerocode_hookd::PersonAsked,
) -> zerocode_hookd::TeamAnswer {
    use computer_use::confirm::{self, Decision, may_ask};
    let command = answer_browser_command(app, argv, pane, expected_revision, control);
    let (answer, held) = may_ask(None, Box::pin(command)).await;
    let (Some(held), Some(label)) = (held, argv.get(1)) else {
        return answer;
    };
    asked.say();
    let card = cmd::browser::held_on_card(&held);
    let (kind, verb) = (held.kind, argv[0].clone());
    let decision = confirm::ask_apart(move || confirm::ask(kind, &card, &verb)).await;
    if decision != Decision::Allowed {
        cmd::browser::line_unread(label);
        let why = cmd::browser::not_allowed(decision, &held);
        return browser_refused(format!("zerocode-browser: {why}\n"));
    }
    let command = answer_browser_command(app, argv, pane, expected_revision, control);
    may_ask(Some(&held), Box::pin(command)).await.0
}

pub(super) async fn answer_browser_command(
    app: &AppHandle,
    argv: &[String],
    pane: Option<&str>,
    expected_revision: Option<u64>,
    control: &mut Option<crate::browser_workspace::StepControl>,
) -> zerocode_hookd::TeamAnswer {
    let command =
        match zerocode_core::agent_browser::parse_workspace_command(argv, expected_revision) {
            Ok(command) => command,
            Err(error) => return browser_refused(format!("zerocode-browser: {error}\n")),
        };
    let argv = &command.argv;
    if let Some(url) = zerocode_core::agent_browser::opens_and_reads(argv) {
        return open_and_read(app, url, pane).await;
    }
    let expected_revision = command.workspace_revision;
    let state = app.state::<AppState>();
    let actor = step_actor(app, pane);
    let pane = actor.pane.as_deref();
    let verb = argv.first().map(String::as_str).unwrap_or_default();
    let label = (!matches!(verb, "open" | "list" | "tabs"))
        .then(|| argv.get(1))
        .flatten();
    if label.is_some_and(|label| !state.browser_panes().contains(label)) {
        return browser_refused(NOT_A_PANE);
    }
    // The person's stop holds every work browser and every agent's `open`
    // (t-62872): said here, before any other refusal, and read again where
    // the door admits, under that stop's own lock.
    if computer_use::guard::persons_stop_stands()
        && label.map_or(verb == "open", |label| {
            state
                .shell_runtime()
                .browser_workspaces
                .snapshot(label)
                .is_ok_and(|held| held.is_some())
        })
    {
        return browser_refused(format!(
            "zerocode-browser: {}\n",
            crate::browser_workspace::PERSONS_STOPPED
        ));
    }
    if let Err(error) = state
        .shell_runtime()
        .browser_workspaces
        .check_actor(pane, verb)
    {
        return door_refused(argv, &error);
    }
    if verb == "viewport"
        && let Some(label) = label
    {
        match state.shell_runtime().browser_workspaces.snapshot(label) {
            Ok(Some(_)) => {
                return browser_refused(format!(
                    "zerocode-browser: workspace_viewport_unconfirmed: 전용 작업 브라우저의 viewport는 적용 확인을 지원하지 않습니다 — 크기는 그대로 두고 zerocode-browser marks {label}로 보세요\n"
                ));
            }
            Err(error) => return browser_refused(format!("zerocode-browser: {error}\n")),
            Ok(None) => {}
        }
    }
    // An agent's act behind one whose page no answer has shown it since: a
    // chain (`a && b && read`). One shown in the same line is not read yet:
    // asked as the command comes, by the clock.
    let began = tokio::time::Instant::now();
    let own = label.filter(|_| computer_use::confirm::agents_own());
    let _of_line = own.and_then(|label| cmd::browser::of_line(label));
    let acts_on = own.filter(|_| zerocode_core::agent_browser::acts(verb));
    let chained = acts_on.and_then(|label| cmd::browser::unread_since(label));
    let unseen = acts_on.and_then(|label| cmd::browser::unseen_since(label));
    let undone = |answer: zerocode_hookd::TeamAnswer| {
        if let Some(label) = acts_on {
            cmd::browser::line_unread(label);
        }
        answer
    };
    if zerocode_core::agent_browser::presses_by_name(argv)
        && let Some(refused) = look_for_name(app, argv, pane, expected_revision).await
    {
        return undone(refused);
    }
    // The acts of one command follow each other faster than a page comes: one
    // behind an act that may be bringing another page waits for it here, before
    // it takes the tab, where a wait cut short leaves nothing undone.
    if let Some(label) = label
        && zerocode_core::agent_browser::waits_its_turn(argv)
        && computer_use::confirm::agents_own()
        && cmd::browser::unread_since(label) == Some(cmd::browser::Unread::Leaving)
        && state
            .shell_runtime()
            .browser_workspaces
            .admits_a_name(label, pane)
            .is_ok()
    {
        let _ = tokio::time::timeout(
            cmd::browser::BROWSER_TURN_WAIT,
            cmd::browser::await_last_act(app, &state, label),
        )
        .await;
    }
    let notify_app = app.clone();
    let operation = match label {
        Some(label) => match state.shell_runtime().browser_workspaces.begin_agents(
            label,
            pane,
            verb,
            expected_revision,
        ) {
            Ok(operation) => operation.map(|operation| {
                operation.notifying(move |snapshot| {
                    let _ = notify_app.emit_to("main", "browser:workspace", snapshot);
                })
            }),
            Err(error) => return undone(door_refused(argv, &error)),
        },
        None => None,
    };
    *control = operation
        .as_ref()
        .and_then(crate::browser_workspace::Operation::step_control);
    #[cfg(target_os = "macos")]
    if operation.is_some()
        && let Some(label) = label
    {
        cmd::browser::keep_awake(app, label);
    }
    let actor_app = app.clone();
    let actor_operation = match state.shell_runtime().browser_workspaces.begin_actor_target(
        pane,
        verb,
        label.map(String::as_str),
    ) {
        Ok(operation) => operation.map(|operation| {
            operation.notifying(move |snapshot| {
                let _ = actor_app.emit_to("main", "browser:workspace", snapshot);
            })
        }),
        Err(error) => {
            if let Some(operation) = operation {
                operation.settle(crate::browser_workspace::Dispatch::NotSent);
            }
            return undone(door_refused(argv, &error));
        }
    };
    let mut dispatched = crate::browser_workspace::Dispatch::Uncertain;
    // A change on a work browser cut off before its answer, or answered with an
    // outcome it could not know, pauses that tab; the window's log says which.
    let log_root = state.local_data_root().to_path_buf();
    let mut pause_note = label.filter(|_| operation.is_some()).map(|label| {
        crate::browser_workspace::PauseNote::new(label, verb, move |line| {
            note_window_event(&log_root, line)
        })
    });
    // A look whose tab leaves its agent's hands while its page is still asked
    // — the person takes it, a pause or their stop holds it — is answered at
    // once with who holds the tab (t-67064); a change is waited for whole.
    let dispatching = async {
        use zerocode_core::agent_browser::{opened_browser_label, sets_off, waits_for_act};
        // The first look after an act, an agent's or its recording's, stands
        // until what the act set off has come. A goal walk waits in its own way.
        if waits_for_act(verb)
            && !computer_use::confirm::in_a_walk()
            && let Some(label) = label
        {
            cmd::browser::await_last_act(app, &state, label).await;
        }
        // The page may open one window for what its agent does there, and none
        // for what was not sent.
        let pressed = label.filter(|_| matches!(verb, "click" | "type" | "press" | "fill"));
        if let Some(label) = pressed {
            cmd::browser::note_press(label);
        }
        let sent_at = epoch_ms_now().unsigned_abs();
        let answer = computer_use::confirm::behind_unread(
            unseen.filter(|_| matches!(verb, "click" | "press")),
            dispatch_browser_command(app, argv, pane, expected_revision, &mut dispatched),
        )
        .await;
        if let Some(label) = pressed
            && dispatched == crate::browser_workspace::Dispatch::NotSent
        {
            cmd::browser::spend_press(label);
        }
        let acted_on = match verb {
            "open" => opened_browser_label(&answer.stdout),
            _ if sets_off(verb) && dispatched != crate::browser_workspace::Dispatch::NotSent => {
                label.map(String::as_str)
            }
            _ => None,
        };
        if let Some(label) = acted_on {
            // A `fill` writes in passes until it answers; any other act is
            // done as it is sent.
            let done_at = match verb {
                "fill" => epoch_ms_now().unsigned_abs(),
                _ => sent_at,
            };
            let unread = cmd::browser::Unread::after(verb, chained);
            cmd::browser::note_act(label, (sent_at, done_at), unread);
            if matches!(verb, "click" | "press") && computer_use::confirm::agents_own() {
                cmd::browser::await_new_tab(&state, label).await;
            }
        }
        answer
    };
    let (mut answer, answered) =
        match crate::browser_workspace::unless_taken(operation.as_ref(), dispatching).await {
            Ok(answer) => (answer, true),
            Err(error) => (door_refused(argv, &error), false),
        };
    if answer.exit_code == 0 {
        dispatched = crate::browser_workspace::Dispatch::Completed;
    }
    if dispatched != crate::browser_workspace::Dispatch::NotSent
        && zerocode_core::agent_browser::unknown_outcome_pauses(verb)
    {
        computer_use::confirm::went_out();
    }
    if let Some(note) = pause_note.as_mut() {
        note.answered(dispatched, answer.exit_code);
    }
    if let Some(operation) = operation {
        if answer.exit_code == 0 && zerocode_core::agent_browser::observes(verb) {
            if step_actor(app, pane).pane.as_deref() != pane {
                operation.finish(false);
                answer = browser_refused(
                    "zerocode-browser: workspace_actor_required: 관측을 요청한 에이전트 판이 더 이상 없습니다 — 이 창의 에이전트 판에서 다시 보세요\n",
                );
            } else {
                match operation.finish_observation() {
                    Ok(revision) => {
                        if let Err(error) = stamp_browser_observation(&mut answer, argv, revision) {
                            answer = browser_refused(format!("zerocode-browser: {error}\n"));
                        }
                    }
                    Err(error) => answer = door_refused(argv, &error),
                }
            }
        } else if let Some(revision) = operation.settle(dispatched) {
            // Only successful (`exit_code == 0`) changes carry a stdout revision
            // trailer; a completed partial-fill refusal reports on stderr and keeps its revision.
            if answer.exit_code == 0 {
                stamp_browser_change(&mut answer, revision);
            }
        } else if answered
            && dispatched == crate::browser_workspace::Dispatch::Uncertain
            && zerocode_core::agent_browser::observes(verb)
            && let Some(label) = label
            && let Some(next) = state.shell_runtime().browser_workspaces.after_failed_look(
                label,
                pane,
                page_loading(&state, label),
            )
        {
            // A look its page did not answer says what to do next (t-67064).
            say_next(&mut answer, &next);
        }
    }
    if let Some(operation) = actor_operation {
        operation.settle(dispatched);
    }
    // Not refused yet: the person is asked, and this command comes again. What
    // its page has to tell is told then.
    if computer_use::confirm::waits_for_person() {
        return answer;
    }
    let told = computer_use::confirm::agents_own() && OWN_LOOK.try_with(|()| ()).is_err();
    if let Some(label) = label.filter(|_| told) {
        if answer.exit_code == 0 && zerocode_core::agent_browser::observes(verb) {
            cmd::browser::shown(label);
        }
        if !answers_json(argv) && !one_object(&answer.stdout) {
            #[cfg(any(target_os = "macos", test))]
            if let Some(boxes) = cmd::browser::take_boxes(label) {
                tell_boxes(&mut answer, &boxes.said(label), verb);
            }
            let stands = |tab: &str| state.browser_records().contains_key(tab);
            name_new_tabs(&mut answer, &cmd::browser::take_new_tabs(label, stands));
        }
    }
    // A step of a walk or a recording whose page heard No, or was not left, did
    // not do what it is there for. What else a page said there waits for its
    // agent's next answer.
    #[cfg(any(target_os = "macos", test))]
    if let Some(label) = label
        && answer.exit_code == 0
        && !computer_use::confirm::agents_own()
        && cmd::browser::boxes_heard_no(label)
        && let Some(boxes) = cmd::browser::take_boxes(label)
    {
        answer = browser_refused(format!("zerocode-browser: {}", boxes.said(label)));
    }
    if answer.exit_code != 0 || !zerocode_core::agent_browser::sets_off(verb) {
        answer = undone(answer);
    }
    let unsent = answer.exit_code != 0 && dispatched == crate::browser_workspace::Dispatch::NotSent;
    // Refused with nothing sent, it stops its chain, and the read at the end is
    // never sent: the page is shown here. An answer asked for as JSON stays one.
    if chained.is_some()
        && unsent
        && !answers_json(argv)
        && let Some(label) = label
    {
        let read = ["read", label.as_str()].map(str::to_string);
        let read = tokio::time::timeout_at(
            began + cmd::browser::BROWSER_DOOR_BUDGET,
            Box::pin(answer_browser_command(app, &read, pane, None, &mut None)),
        )
        .await;
        return stopped_and_read(answer, read.ok());
    }
    answer
}

/// An answer, ended with the tabs its page has opened since the last one: a
/// page opens its links where it likes, and nothing else tells their labels.
pub(super) fn name_new_tabs(answer: &mut zerocode_hookd::TeamAnswer, tabs: &[String]) {
    for tab in tabs {
        end_with(
            answer,
            &format!("새 탭이 열렸습니다: {tab} — zerocode-browser read {tab}\n"),
        );
    }
}

/// An answer that tells the boxes its page raised: a look in front of what it
/// shows, which its agent may cut after the first lines (`read … | head`), an
/// act and a refusal behind their own words.
#[cfg(any(target_os = "macos", test))]
pub(super) fn tell_boxes(answer: &mut zerocode_hookd::TeamAnswer, said: &str, verb: &str) {
    if answer.exit_code == 0 && zerocode_core::agent_browser::observes(verb) {
        answer.stdout.insert_str(0, said);
    } else {
        end_with(answer, said);
    }
}

/// An answer, ended with `more`: only the revision it ends with stands behind.
pub(super) fn end_with(answer: &mut zerocode_hookd::TeamAnswer, more: &str) {
    use zerocode_core::agent_browser::WORKSPACE_REVISION_LINE;
    let said = match answer.exit_code {
        0 => &mut answer.stdout,
        _ => &mut answer.stderr,
    };
    let last = said.trim_end().rfind('\n').map_or(0, |end| end + 1);
    let at = if said[last..].starts_with(WORKSPACE_REVISION_LINE) {
        last
    } else {
        said.len()
    };
    said.insert_str(at, more);
}

/// Whether an answer is one JSON object, asked for as JSON or not.
pub(super) fn one_object(said: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(said).is_ok_and(|said| said.is_object())
}

/// A change's answer, ended with the revision the agent's next change may
/// name (t-67064) — a line after every page fence, as a look's answer ends,
/// or the root key of an answer that is one JSON object — so the agent goes
/// on without looking again.
pub(super) fn stamp_browser_change(answer: &mut zerocode_hookd::TeamAnswer, revision: u64) {
    use zerocode_core::agent_browser::{WORKSPACE_REVISION_KEY, WORKSPACE_REVISION_LINE};
    if let Ok(serde_json::Value::Object(mut object)) =
        serde_json::from_str::<serde_json::Value>(&answer.stdout)
    {
        object.insert(WORKSPACE_REVISION_KEY.into(), json!(revision));
        answer.stdout = format!("{}\n", serde_json::Value::Object(object));
        return;
    }
    if !answer.stdout.is_empty() && !answer.stdout.ends_with('\n') {
        answer.stdout.push('\n');
    }
    answer
        .stdout
        .push_str(&format!("{WORKSPACE_REVISION_LINE}{revision}\n"));
}

/// Add only the backend's checked read-completion revision. Page words stay
/// inside their existing fence; watch snapshots never pass this function.
pub(super) fn stamp_browser_observation(
    answer: &mut zerocode_hookd::TeamAnswer,
    argv: &[String],
    revision: u64,
) -> Result<(), String> {
    use zerocode_core::agent_browser::{WORKSPACE_REVISION_KEY, WORKSPACE_REVISION_LINE};
    if answers_json(argv) {
        let mut value: serde_json::Value = serde_json::from_str(&answer.stdout).map_err(|_| {
            "workspace_observation_invalid: 관측 JSON을 확인할 수 없습니다 — --json 없이 다시 보세요"
        })?;
        let object = value.as_object_mut().ok_or(
            "workspace_observation_invalid: 관측 JSON 객체가 필요합니다 — --json 없이 다시 보세요",
        )?;
        object.insert(WORKSPACE_REVISION_KEY.into(), json!(revision));
        answer.stdout = format!("{value}\n");
    } else {
        if !answer.stdout.ends_with('\n') {
            answer.stdout.push('\n');
        }
        answer
            .stdout
            .push_str(&format!("{WORKSPACE_REVISION_LINE}{revision}\n"));
    }
    Ok(())
}

struct PendingBrowserOpen {
    app: AppHandle,
    label: String,
    revision: u64,
    completed: bool,
}

impl Drop for PendingBrowserOpen {
    fn drop(&mut self) {
        if !self.completed {
            cmd::browser::cancel_workspace_open(
                &self.app,
                &self.app.state::<AppState>(),
                &self.label,
                self.revision,
            );
        }
    }
}

async fn dispatch_browser_command(
    app: &AppHandle,
    argv: &[String],
    pane: Option<&str>,
    expected_revision: Option<u64>,
    dispatched: &mut crate::browser_workspace::Dispatch,
) -> zerocode_hookd::TeamAnswer {
    let state = app.state::<AppState>();
    let verb = argv.first().map(String::as_str).unwrap_or_default();
    match (verb, argv.len()) {
        ("list", 1) => {
            let mut labels: Vec<String> = state.browser_panes().iter().cloned().collect();
            labels.sort();
            let mut lines = String::new();
            for label in labels {
                if browser_pane_of(app, &state, &label).is_err() {
                    continue;
                }
                // By the door that reads the person's stop, here and in `tabs`
                // (t-62872): while it stands a work browser is skipped, as
                // one its stop paused is.
                let operation = match state
                    .shell_runtime()
                    .browser_workspaces
                    .snapshot(&label)
                    .and_then(|snapshot| {
                        state.shell_runtime().browser_workspaces.begin_agents(
                            &label,
                            pane,
                            "list",
                            snapshot.map(|snapshot| snapshot.revision),
                        )
                    }) {
                    Ok(operation) => operation,
                    Err(_) => continue,
                };
                // The pane's recorded address, never the webview's answer: wry
                // unwraps a nil URL (a failed load) on the main thread and the
                // window dies with it (2026-09-07, three times).
                let url = state
                    .browser_urls()
                    .get(&label)
                    .map(|url| cmd::browser::scrub_url_credentials(url))
                    .unwrap_or_default();
                lines.push_str(&format!("{label}\t{url}\n"));
                if let Some(operation) = operation {
                    operation.finish(true);
                }
            }
            if lines.is_empty() {
                // The host's own hint, not a page's words: no fence.
                return browser_said(
                    "(열린 브라우저 판이 없습니다 — `zerocode-browser open <url>`)\n",
                );
            }
            page_said(EVERY_TAB, lines)
        }
        ("open", 2) => {
            // Validated HERE as well as in the window: the emit crosses a
            // trust boundary, and the window's own guard catching it later
            // would still have let an agent see a laxer door.
            let url = match browsable(&argv[1]) {
                Ok(parsed) => parsed.to_string(),
                Err(why) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {why}\n"));
                }
            };
            // The label is reserved BEFORE the window opens anything, so the
            // answer is the label itself (§2.2): the window claims the
            // reservation in `open_browser_pane`, and this side waits inside
            // the door's budget for the pane to appear in the mint. Lock
            // order born→reserved, the same as the claim.
            let label = reserve_label(&mut state.browser_born(), &mut state.browser_reserved());
            let creation = match state
                .shell_runtime()
                .browser_workspaces
                .register_agents(&label, pane)
            {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    state.browser_reserved().remove(&label);
                    return refused_unsent(dispatched, format!("zerocode-browser: {error}\n"));
                }
            };
            let mut pending = PendingBrowserOpen {
                app: app.clone(),
                label: label.clone(),
                revision: creation.revision,
                completed: false,
            };
            // The WINDOW opens it — the tab, the toolbar and the pane's seat
            // are the frontend's, and this is the same road a popup walks.
            // An emit that failed is a request that never left, and saying
            // success about it would strand the agent's next `tabs`.
            let asked = app.emit_to(
                "main",
                "browser:agent-open",
                BrowserPopup {
                    label: label.clone(),
                    url,
                    // Seated where it was asked for, not where the person is
                    // looking (live report 2026-09-03).
                    term: pane.and_then(hooks::term_of_pane_key),
                    revision: None,
                },
            );
            if let Err(error) = asked {
                state.browser_reserved().remove(&label);
                let _ = state.shell_runtime().browser_workspaces.remove(&label);
                return browser_refused(format!("zerocode-browser: {error}\n"));
            }
            let opened = cmd::browser::wait_until(
                cmd::browser::BROWSER_DOOR_BUDGET,
                cmd::browser::BROWSER_WAIT_POLL,
                || state.browser_panes().contains(&label),
            )
            .await;
            if !opened {
                cmd::browser::cancel_workspace_open(app, &state, &label, creation.revision);
                pending.completed = true;
                return browser_refused(
                    "zerocode-browser: workspace_open_timeout: 작업 브라우저를 열지 못했습니다 — zerocode-browser tabs로 남은 탭을 확인한 뒤 다시 여세요\n",
                );
            }
            pending.completed = true;
            #[cfg(target_os = "macos")]
            cmd::browser::keep_awake(app, &label);
            browser_said(cmd::browser::open_answer(&label, opened))
        }
        ("close", 2) => {
            let label = argv[1].clone();
            if !state.browser_panes().contains(&label) {
                return refused_unsent(dispatched, NOT_A_PANE);
            }
            let revision = match expected_revision
                .map_or_else(|| cmd::browser::close_revision(&state, &label), Ok)
            {
                Ok(revision) => revision,
                Err(error) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {error}\n"));
                }
            };
            // The WINDOW closes it, through the one `closeTab` every close
            // walks (hide→close→burn); this side watches the mint for the
            // label to leave, inside the budget.
            let asked = app.emit_to(
                "main",
                "browser:agent-close",
                BrowserAgentClose {
                    label: label.clone(),
                    revision: Some(revision),
                },
            );
            if let Err(error) = asked {
                return browser_refused(format!("zerocode-browser: {error}\n"));
            }
            let closed = cmd::browser::wait_until(
                cmd::browser::BROWSER_DOOR_BUDGET,
                cmd::browser::BROWSER_WAIT_POLL,
                || !state.browser_panes().contains(&label),
            )
            .await;
            if !closed {
                return browser_refused(
                    "zerocode-browser: workspace_close_timeout: 브라우저 닫기를 확인하지 못했습니다 — zerocode-browser tabs로 탭이 남았는지 확인하세요\n",
                );
            }
            browser_said(cmd::browser::close_answer(&label, closed))
        }
        ("viewport", 3) => {
            let viewport = match zerocode_core::agent_browser::parse_viewport(&argv[2]) {
                Ok(viewport) => viewport,
                Err(why) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {why}\n"));
                }
            };
            if !state.browser_panes().contains(&argv[1]) {
                return refused_unsent(dispatched, NOT_A_PANE);
            }
            // A size is the window's to apply — the pane is placed by the
            // window's own preset road (`viewportBox`), so the box the agent
            // asked for is the box the person would have picked.
            let asked = app.emit_to(
                "main",
                "browser:agent-viewport",
                BrowserAgentViewport {
                    label: argv[1].clone(),
                    viewport: viewport.window_word(),
                },
            );
            match asked {
                Ok(()) => browser_said(format!("뷰포트 {} {}\n", argv[1], viewport.said())),
                Err(error) => browser_refused(format!("zerocode-browser: {error}\n")),
            }
        }
        ("scroll", 3) => {
            let target = match zerocode_core::agent_browser::parse_scroll(&argv[2]) {
                Ok(target) => target,
                Err(why) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {why}\n"));
                }
            };
            match cmd::browser::automate_scroll(app, &state, &argv[1], &target).await {
                Ok((x, y)) => browser_said(format!("스크롤 x={x} y={y}\n")),
                Err(refusal) => executor_refused(dispatched, refusal),
            }
        }
        ("diagnose", _) => {
            let command = match zerocode_core::agent_browser::parse_diagnose(argv) {
                Ok(command) => command,
                Err(why) => return browser_refused(format!("zerocode-browser: {why}\n")),
            };
            match cmd::browser::automate_diagnose(app, &state, &command.label).await {
                Ok(facts) => {
                    let verdict = diagnosis(&facts);
                    // `--json` stays parseable and carries the fence's JSON
                    // key instead; the paragraph rides inside the fence.
                    if command.json {
                        browser_said(format!("{}\n", diagnose_json(&facts, &verdict)))
                    } else {
                        page_said(&command.label, diagnose_words(&facts, &verdict))
                    }
                }
                Err(why) => browser_refused(format!("zerocode-browser: {why}\n")),
            }
        }
        ("find", 3) => found_answer(
            cmd::browser::automate_find(app, &state, &argv[1], &argv[2], true, false).await,
            dispatched,
        ),
        ("find", 4) if argv[3] == zerocode_core::agent_browser::FIND_COUNT_FLAG => found_answer(
            cmd::browser::automate_count(app, &state, &argv[1], &argv[2]).await,
            dispatched,
        ),
        ("goto", 3) => {
            let url = match browsable(&argv[2]) {
                Ok(parsed) => parsed,
                Err(why) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {why}\n"));
                }
            };
            let check = match state
                .shell_runtime()
                .browser_workspaces
                .navigation_check(&argv[1], pane)
            {
                Ok(check) => check,
                Err(why) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {why}\n"));
                }
            };
            let pane = match browser_pane_of(app, &state, &argv[1]) {
                Ok(pane) => pane,
                Err(why) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {why}\n"));
                }
            };
            let sent = match cmd::browser::navigate_known(app, &pane, &argv[1], url, check) {
                Ok(sent) => sent.taken().await,
                Err(refusal) => Err(refusal),
            };
            match sent {
                Ok(()) => browser_said("가는 중\n"),
                Err(refusal) => executor_refused(dispatched, refusal),
            }
        }
        // `eval <label> <expr>`, or `eval <label> --value <expr>` — the shape
        // the shim sends for `--value-stdin`, so a script that fills a form
        // keeps the person's details off every argv (t-37883).
        ("eval", 3) | ("eval", 4) => {
            let expression = match &argv[2..] {
                [expression] => expression,
                [flag, expression] if flag == zerocode_core::agent_browser::TYPE_VALUE_FLAG => {
                    expression
                }
                _ => {
                    return refused_unsent(
                        dispatched,
                        "zerocode-browser: eval <label> <expr> 또는 eval <label> --value-stdin\n",
                    );
                }
            };
            match cmd::browser::automate_eval(app, &state, &argv[1], expression).await {
                Ok(value) => page_said(
                    &argv[1],
                    format!(
                        "{}\n",
                        serde_json::to_string_pretty(&value).unwrap_or_else(|_| "null".to_string())
                    ),
                ),
                Err(refusal) => executor_refused(dispatched, refusal),
            }
        }
        // `read <label> [css]` reads the page or a selector; `read <label>
        // --full` reads the page whole.
        ("read", 2) | ("read", 3) => {
            let read = match zerocode_core::agent_browser::parse_read(argv) {
                Ok(read) => read,
                Err(why) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {why}\n"));
                }
            };
            let answered = if read.full {
                cmd::browser::automate_read_with_cap(
                    app,
                    &state,
                    &read.label,
                    read.selector.as_deref(),
                    cmd::browser::BROWSER_READ_FULL_CAP,
                )
                .await
            } else {
                cmd::browser::automate_read(app, &state, &read.label, read.selector.as_deref())
                    .await
            }
            .inspect(|report| {
                computer_use::surface_execution::record_browser_read(&read.label, report);
            });
            match answered {
                Ok(report) => {
                    let (mut fields, mut aside) = (String::new(), String::new());
                    // A page read whole is the raw inbox's input (t-43992):
                    // handed over before its words are answered, written off
                    // this road.
                    if read.selector.is_none() {
                        cmd::second_brain::feed_read_page(app, pane, &report);
                        (fields, aside) =
                            cmd::browser::form::read_aside(app, &state, &read.label, &report.text)
                                .await;
                    }
                    page_said(&read.label, read_words(report, &fields) + &aside)
                }
                Err(refusal) => executor_refused(dispatched, refusal),
            }
        }
        // `click <label> <css>` presses the first element a selector names;
        // `click <label> --mark <n>` presses the control numbered n on the
        // pane's last `marks`, pinned so a moved or changed control is refused;
        // `click <label> --at <x>,<y>` presses a point of the pane's picture,
        // what no look numbers (t-70755: a canvas grid's cell);
        // `click <label> --text <words> [--near <words> | --nth <n>]` presses
        // the one element that shows these words, wherever the page keeps it;
        // `--settle-later` answers at once with the page the press changed, its
        // settle finished by the pane's next `marks` (t-9712) — a press that
        // left the legend as it was settles first, as a plain one does (t-9876).
        ("click", 3) | ("click", 4) | ("click", 5) | ("click", 6) => {
            use zerocode_core::agent_browser::ClickTarget;
            let pressed = match zerocode_core::agent_browser::parse_click(argv) {
                Ok(ClickTarget::Css(css)) => {
                    cmd::browser::automate_click(app, &state, &argv[1], &css).await
                }
                Ok(ClickTarget::Mark(mark)) => {
                    cmd::browser::automate_click_mark(app, &state, &argv[1], mark).await
                }
                Ok(ClickTarget::At(point)) => {
                    cmd::browser::automate_click_at(app, &state, &argv[1], point).await
                }
                Ok(ClickTarget::Named { words, near, nth }) => {
                    cmd::browser::automate_click_named(
                        app,
                        &state,
                        &argv[1],
                        &words,
                        near.as_deref(),
                        nth,
                    )
                    .await
                }
                Ok(ClickTarget::MarkSettleLater(mark)) => {
                    let later =
                        cmd::browser::automate_click_mark_later(app, &state, &argv[1], mark);
                    return match later.await {
                        Ok((report, look)) => {
                            let answer = cmd::browser::settle_later_json(&report, look.as_ref());
                            browser_said(format!("{answer}\n"))
                        }
                        Err(refusal) => executor_refused(dispatched, refusal),
                    };
                }
                Err(why) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {why}\n"));
                }
            };
            match pressed {
                Ok(report) => {
                    let sentence = cmd::browser::input_said(cmd::browser::CLICK_SAID, &report);
                    // A press in a form the agent had read says, below its own sentence and in
                    // the page's words inside the fence, what the form is now (t-41592).
                    match &report.after {
                        Some(after) => browser_said(format!(
                            "{sentence}\n{}",
                            zerocode_core::untrusted::fence(
                                &argv[1],
                                &zerocode_core::browser_form::press_lines(after),
                                usize::MAX
                            )
                        )),
                        None => browser_said(format!("{sentence}\n")),
                    }
                }
                Err(refusal) => executor_refused(dispatched, refusal),
            }
        }
        // `type <label> <css> <text>` types with its keys; `type <label> <css>
        // --value <text>` — the shape the shim sends for `--value-stdin` —
        // writes with the setter alone (review 8).
        ("type", 4) => {
            let (label, css, text) = (&argv[1], &argv[2], &argv[3]);
            let road = cmd::browser::TypeRoad::Keys;
            typed_answer(
                cmd::browser::automate_type(app, &state, label, css, text, road).await,
                dispatched,
            )
        }
        ("type", 5) if argv[3] == zerocode_core::agent_browser::TYPE_VALUE_FLAG => {
            let (label, css, text) = (&argv[1], &argv[2], &argv[4]);
            let road = cmd::browser::TypeRoad::Setter;
            typed_answer(
                cmd::browser::automate_type(app, &state, label, css, text, road).await,
                dispatched,
            )
        }
        ("wait", 3) | ("wait", 4) => {
            let timeout_ms = match argv.get(3) {
                Some(raw) => match raw.parse::<u64>() {
                    Ok(timeout) => Some(timeout),
                    Err(_) => {
                        return browser_refused(
                            "zerocode-browser: 대기 시간은 밀리초 정수여야 합니다\n",
                        );
                    }
                },
                None => None,
            };
            match cmd::browser::automate_wait(app, &state, &argv[1], &argv[2], timeout_ms).await {
                Ok(()) => browser_said("조건이 충족됐습니다\n"),
                Err(why) => browser_refused(format!("zerocode-browser: {why}\n")),
            }
        }
        // `press <label> <key> [css]` presses one key, in the desktop's own
        // names, into the element that has the focus — or into the one a
        // selector names, focused first (t-70755: a name box commits on Enter).
        ("press", 3) | ("press", 4) => {
            let press = match zerocode_core::agent_browser::parse_press(argv) {
                Ok(press) => press,
                Err(why) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {why}\n"));
                }
            };
            match cmd::browser::automate_press(app, &state, &argv[1], &press).await {
                Ok(report) => browser_said(format!(
                    "{}\n",
                    cmd::browser::input_said(cmd::browser::PRESSED_SAID, &report)
                )),
                Err(refusal) => executor_refused(dispatched, refusal),
            }
        }
        ("tabs", 1) => {
            // Every column is a record a hook wrote — the webview is never
            // asked (the URL crash of 2026-09-07). The state is the clock's
            // reading of the record, so a load past NAV_DEAD_AFTER_SECS says
            // `dead` here even before the timer that emits it has fired.
            let now = std::time::Instant::now();
            let mut labels: Vec<String> = state.browser_panes().iter().cloned().collect();
            labels.sort_by_key(|label| birth_number(label));
            let rows: Vec<TabRow> = labels
                .into_iter()
                .filter_map(|label| {
                    if browser_pane_of(app, &state, &label).is_err() {
                        return None;
                    }
                    // Who holds a work browser, the revision of this agent's
                    // own last look and the tab's own (t-67064), read by the
                    // door that reads the person's stop: another agent's tab,
                    // and every work browser while that stop stands, is left
                    // off.
                    let standing = state
                        .shell_runtime()
                        .browser_workspaces
                        .standing_agents(&label, pane)
                        .ok()?;
                    let operation = state
                        .shell_runtime()
                        .browser_workspaces
                        .snapshot(&label)
                        .and_then(|snapshot| {
                            state.shell_runtime().browser_workspaces.begin_agents(
                                &label,
                                pane,
                                "tabs",
                                snapshot.map(|snapshot| snapshot.revision),
                            )
                        });
                    // A tab out of the agent's hands — or busy with its own
                    // request — keeps its line and says who holds it, with
                    // none of its page's words.
                    let (operation, shown) = match operation {
                        Ok(operation) => (operation, true),
                        Err(_) if standing.is_some() => (None, false),
                        Err(_) => return None,
                    };
                    let record = state.browser_records().get(&label).cloned();
                    let url = state
                        .browser_urls()
                        .get(&label)
                        .filter(|_| shown)
                        .map(|url| cmd::browser::scrub_url_credentials(url))
                        .unwrap_or_default();
                    let row = TabRow {
                        label,
                        state: record
                            .as_ref()
                            .map_or(NavState::Loading, |record| record.nav.observed(now)),
                        title: record
                            .as_ref()
                            .filter(|_| shown)
                            .map(|record| record.title.clone())
                            .unwrap_or_default(),
                        url,
                        profile: record.as_ref().and_then(|record| record.profile.clone()),
                        reader: record.and_then(|record| record.reader),
                        standing,
                    };
                    if let Some(operation) = operation {
                        operation.finish(true);
                    }
                    Some(row)
                })
                .collect();
            if rows.is_empty() {
                // The host's own hint, not a page's words: no fence.
                return browser_said(tabs_lines(&rows));
            }
            page_said(EVERY_TAB, tabs_lines(&rows))
        }
        ("console", _) => {
            let command = match zerocode_core::agent_browser::parse_console(argv) {
                Ok(command) => command,
                Err(why) => return browser_refused(format!("zerocode-browser: {why}\n")),
            };
            let (label, since, level) = (&command.label, command.since, command.level.as_str());
            match cmd::browser::automate_console(app, &state, label, since, level).await {
                Ok(take) => page_said(
                    label,
                    cmd::browser::console_lines(&take, local_offset_secs()),
                ),
                Err(why) => browser_refused(format!("zerocode-browser: {why}\n")),
            }
        }
        ("network", _) => {
            let command = match zerocode_core::agent_browser::parse_network(argv) {
                Ok(command) => command,
                Err(why) => return browser_refused(format!("zerocode-browser: {why}\n")),
            };
            let (label, since, failed) = (&command.label, command.since, command.failed_only);
            match cmd::browser::automate_network(app, &state, label, since, failed).await {
                Ok(take) => page_said(label, cmd::browser::network_lines(&take)),
                Err(why) => browser_refused(format!("zerocode-browser: {why}\n")),
            }
        }
        ("marks", _) => {
            let command = match zerocode_core::agent_browser::parse_marks(argv) {
                Ok(command) => command,
                Err(why) => {
                    *dispatched = crate::browser_workspace::Dispatch::NotSent;
                    return door_refused(argv, &why);
                }
            };
            if command.ax {
                return match cmd::browser::automate_marks_ax(app, &state, &command.label).await {
                    Ok(ax) if command.json => browser_said(format!(
                        "{}\n",
                        json!({
                            "ok": true,
                            "label": command.label,
                            "axTree": ax.text,
                            "nodeCount": ax.node_count,
                            "truncated": ax.truncated,
                            zerocode_core::untrusted::JSON_FLAG: true,
                        })
                    )),
                    Ok(ax) => page_said(&command.label, ax.text),
                    Err(why) => door_refused(argv, &why),
                };
            }
            match cmd::browser::automate_marks(app, &state, &command.label).await {
                // The labels are the page's own words. The legend is fenced
                // like `read`; the `--json` answer carries the fence's flag
                // instead, because a program reads that one and marker lines
                // make it unparseable (`marks_json`).
                Ok(marks) if command.json => {
                    browser_said(format!("{}\n", cmd::browser::marks_json(&marks)))
                }
                Ok(marks) => page_said(&command.label, cmd::browser::marks_lines(&marks)),
                Err(why) => door_refused(argv, &why),
            }
        }
        // `fields <label> [--json]` reads every field a page draws; `fill
        // <label> <bundle>` — or `--value <bundle>`, the stdin road — writes a
        // bundle and reads each field back (t-37883). Both answers carry the
        // page's words: fenced, or flagged when a program reads the JSON.
        ("fields", _) => {
            let command = match zerocode_core::agent_browser::parse_fields(argv) {
                Ok(command) => command,
                Err(why) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {why}\n"));
                }
            };
            match cmd::browser::automate_fields(app, &state, &command.label).await {
                Ok(read) if command.json => browser_said(format!(
                    "{}\n",
                    zerocode_core::browser_form::fields_json(&read)
                )),
                Ok(read) => page_said(
                    &command.label,
                    zerocode_core::browser_form::fields_lines(&read),
                ),
                Err(why) => browser_refused(format!("zerocode-browser: {why}\n")),
            }
        }
        ("upload", _) => {
            let command = match zerocode_core::agent_browser::parse_upload(argv) {
                Ok(command) => command,
                Err(why) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {why}\n"));
                }
            };
            let label = command.label.clone();
            match cmd::browser::upload::automate_upload(app, &state, command).await {
                Ok(report) => page_said(&label, report.to_string()),
                Err(refusal) => executor_refused(dispatched, refusal),
            }
        }
        ("fill", _) => {
            let command = match zerocode_core::agent_browser::parse_fill(argv) {
                Ok(command) => command,
                Err(why) => {
                    return refused_unsent(dispatched, format!("zerocode-browser: {why}\n"));
                }
            };
            let label = command.label.clone();
            match cmd::browser::automate_fill(app, &state, &label, command.entries).await {
                Ok(report) => fill_answer(dispatched, &label, &report),
                Err(refusal) => executor_refused(dispatched, refusal),
            }
        }
        ("screenshot", _) => {
            let wants_json = argv.iter().any(|word| word == "--json");
            let command = match zerocode_core::agent_browser::parse_screenshot(argv) {
                Ok(command) => command,
                Err(why) => {
                    *dispatched = crate::browser_workspace::Dispatch::NotSent;
                    return browser_screenshot_refused(wants_json, &why);
                }
            };
            match cmd::fs::browser_snapshot_png(app, &state, &command.label).await {
                Ok(bytes) => {
                    // `--marks` lays the pane's last marks onto the picture
                    // before it is written; without a marks answer to draw,
                    // the flag is a clear refusal, not a bare screenshot.
                    let bytes = if command.marks {
                        match cmd::browser::overlay_last_marks(&command.label, &bytes) {
                            Ok(marked) => marked,
                            Err(why) => return browser_screenshot_refused(command.json, &why),
                        }
                    } else {
                        bytes
                    };
                    let byte_count = bytes.len();
                    match write_agent_screenshot("browser", &bytes, command.out.as_deref(), None) {
                        Ok(path) if command.json => browser_said(format!(
                            "{}\n",
                            json!({
                                "ok": true,
                                "result": { "path": path, "bytes": byte_count },
                            })
                        )),
                        Ok(path) => browser_said(format!("Screenshot: {path}\n")),
                        Err(why) => browser_screenshot_refused(command.json, &why),
                    }
                }
                Err(why) => browser_screenshot_refused(command.json, &why),
            }
        }
        _ => refused_unsent(
            dispatched,
            format!("{}\n", zerocode_core::agent_browser::usage()),
        ),
    }
}

pub(super) fn fill_answer(
    dispatched: &mut crate::browser_workspace::Dispatch,
    label: &str,
    report: &zerocode_core::browser_form::FillReport,
) -> zerocode_hookd::TeamAnswer {
    // All read-back fields leave a known outcome (`Completed`, even when some failed and
    // `page_refused` exits 1); `Gone`, `Replaced`, or `Unread` leaves the outcome unknown (`Uncertain`).
    let all_read_back = !report.results.iter().any(|result| {
        matches!(
            result.status,
            zerocode_core::browser_form::FillStatus::Gone
                | zerocode_core::browser_form::FillStatus::Replaced
                | zerocode_core::browser_form::FillStatus::Unread
        )
    });
    // Not one of its fields is on the page: nothing was written.
    let none_there = !report.settled
        && !report.results.is_empty()
        && report
            .results
            .iter()
            .all(|result| result.status == zerocode_core::browser_form::FillStatus::NotFound);
    if none_there {
        *dispatched = crate::browser_workspace::Dispatch::NotSent;
    } else if all_read_back {
        *dispatched = crate::browser_workspace::Dispatch::Completed;
    }
    let words = zerocode_core::browser_form::fill_lines(report);
    if report.all_took() {
        page_said(label, words)
    } else {
        page_refused(label, words)
    }
}

fn refused_unsent(
    dispatched: &mut crate::browser_workspace::Dispatch,
    stderr: impl Into<String>,
) -> zerocode_hookd::TeamAnswer {
    *dispatched = crate::browser_workspace::Dispatch::NotSent;
    browser_refused(stderr)
}

pub(super) fn executor_refused(
    dispatched: &mut crate::browser_workspace::Dispatch,
    refusal: cmd::browser::BrowserRefusal,
) -> zerocode_hookd::TeamAnswer {
    match refusal {
        cmd::browser::BrowserRefusal::Unsent(why) => {
            refused_unsent(dispatched, format!("zerocode-browser: {why}\n"))
        }
        cmd::browser::BrowserRefusal::Sent(why) => {
            browser_refused(format!("zerocode-browser: {why}\n"))
        }
    }
}

pub(super) fn browser_screenshot_refused(json: bool, message: &str) -> zerocode_hookd::TeamAnswer {
    if json {
        browser_refused(format!(
            "{}\n",
            json!({ "ok": false, "error": { "code": "screenshot_error", "message": message } })
        ))
    } else {
        browser_refused(format!("zerocode-browser: {message}\n"))
    }
}

/// Persist a bounded PNG and return an absolute path. The default destination
/// is private scratch space; an explicit destination uses normal CLI overwrite
/// semantics but is only touched after the capture itself has succeeded.
/// `cwd` is where the shell that asked stands, when its door said so
/// (`EMULATOR_CWD_VERBS`): a relative `requested` is taken from there, as a
/// person's would be. A door that does not say leaves a relative path to this
/// process's own folder, as it always did.
pub(super) fn write_agent_screenshot(
    surface: &str,
    bytes: &[u8],
    requested: Option<&str>,
    cwd: Option<&Path>,
) -> Result<String, String> {
    const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if !bytes.starts_with(PNG_SIGNATURE) {
        return Err("screenshot backend did not return a PNG".to_string());
    }
    if bytes.len() > AGENT_SCREENSHOT_MAX_BYTES {
        return Err(format!(
            "screenshot exceeds the {AGENT_SCREENSHOT_MAX_BYTES} byte limit"
        ));
    }
    let path = match requested {
        Some(path) if !path.is_empty() => match cwd {
            Some(cwd) if Path::new(path).is_relative() => cwd.join(path),
            _ => PathBuf::from(path),
        },
        Some(_) => return Err("--out needs a path".to_string()),
        None => {
            let directory = std::env::temp_dir().join("zerocode-screenshots");
            std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
                    .map_err(|error| error.to_string())?;
            }
            directory.join(format!("{surface}-{}.png", uuid::Uuid::new_v4()))
        }
    };
    std::fs::write(&path, bytes)
        .map_err(|error| format!("could not write screenshot to {}: {error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| error.to_string())?;
    }
    Ok(path
        .canonicalize()
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned())
}

/// Whether the checkout a worker's pane opens in is one the ledger cut for
/// that worker (t-124593 D1): a `New` placement's, when this split's cut
/// stood; an `Existing` one the ledger records as the worker's own
/// (`recorded_own`, `Worker::in_worktree`); never the leader's checkout.
fn cut_by_the_ledger(
    placement: &agent_teams::WorkerHostPlacement,
    cut_now: bool,
    recorded_own: bool,
) -> bool {
    match placement {
        agent_teams::WorkerHostPlacement::New(_) => cut_now,
        agent_teams::WorkerHostPlacement::Existing(_) => recorded_own,
        agent_teams::WorkerHostPlacement::Inherited => false,
    }
}

/// The words a summons adds so its CLI's first-run trust menu does not stand
/// in front of the briefing (t-124593): the row's one-launch flag
/// (`BlockedSignal::TrustFlag`), for a checkout the ledger cut for the worker
/// (`cut_by_the_ledger`), and nowhere else. A CLI whose trust is an artifact
/// gets the artifact instead (`agent_trust_presets`); a person's pane, the
/// leader's checkout and a folder the ledger did not cut keep the CLI's own
/// question.
fn trust_flag_words(
    caps: Option<zerocode_core::capabilities::AgentCapabilities>,
    in_a_ledger_cut: bool,
) -> Vec<String> {
    caps.filter(|_| in_a_ledger_cut)
        .and_then(|caps| caps.trust_flag())
        .map_or_else(Vec::new, |words| {
            words.iter().map(|word| (*word).to_string()).collect()
        })
}

// The source contracts read everything above the first test-only marker as
// the shipped code, and that marker must open `mod tests` (shipped_backend).
#[cfg(test)]
mod tests {
    use super::{
        briefing_recorded, briefing_turn_reported, briefing_work_reported, cut_by_the_ledger,
        trust_flag_words,
    };
    use zerocode_core::hook::HookState;

    /// A launch briefing as the window types it: its preamble, the same for
    /// every worker, then the task's own words.
    fn briefing(task: &str) -> String {
        format!(
            "You are a worker in this window's orchestration, carrying task {task}. When your work is done, run: zerocode-orc send --type worker_done --retry-request done-{task}. Now do this: read the auto-format test."
        )
    }

    /// The record Claude Code 2.1.311 wrote for w-78348's briefing (10-28
    /// 04:07:30), its words framed as a paste, after the session's own lines.
    fn claude_transcript(prompt: Option<&str>) -> tempfile::NamedTempFile {
        use std::io::Write as _;
        let mut file = tempfile::NamedTempFile::new().expect("a transcript");
        let mut lines = vec![
            serde_json::json!({"type": "custom-title", "customTitle": "zc-run-w-1"}),
            serde_json::json!({"type": "permission-mode", "permissionMode": "bypassPermissions"}),
        ];
        if let Some(prompt) = prompt {
            lines.push(serde_json::json!({
                "type": "user",
                "promptId": "p-1",
                "message": {
                    "role": "user",
                    "content": format!("\n\n<pasted_content id=\"e859\">\n{prompt}\n</pasted_content id=\"e859\">\n"),
                },
                "origin": {"kind": "human"},
                "promptSource": "typed",
            }));
            lines.push(serde_json::json!({
                "type": "assistant",
                "message": {"role": "assistant", "content": [{"type": "text", "text": "읽는 중"}]},
            }));
            // w-78348's file held five of these after its briefing: a tool's
            // result rides the user role and is not a prompt.
            lines.push(serde_json::json!({
                "type": "user",
                "promptId": "p-1",
                "message": {
                    "role": "user",
                    "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "fn auto_format_times_out() {}"}],
                },
            }));
        }
        for line in lines {
            writeln!(file, "{line}").expect("a transcript line");
        }
        file
    }

    #[test]
    fn a_briefing_its_provider_recorded_was_taken() {
        let mine = briefing("t-2");
        let taken = claude_transcript(Some(&mine));
        assert!(briefing_recorded(taken.path(), &mine));
    }

    #[test]
    fn a_transcript_without_the_briefing_took_nothing() {
        let mine = briefing("t-2");
        let untouched = claude_transcript(None);
        assert!(!briefing_recorded(untouched.path(), &mine));
        let other = claude_transcript(Some("summarise the diff for me"));
        assert!(!briefing_recorded(other.path(), &mine));
        let missing = untouched.path().with_extension("gone");
        assert!(!briefing_recorded(&missing, &mine));
    }

    /// Another launch's briefing shares this one's preamble and ends the
    /// same way; only its task differs, past where a card cuts a prompt.
    /// A transcript that took that briefing took nothing of this one
    /// (t-78356 review P2).
    #[test]
    fn another_tasks_briefing_in_the_transcript_is_not_this_one() {
        let mine = briefing("t-2");
        let theirs = claude_transcript(Some(&briefing("t-1")));
        assert!(!briefing_recorded(theirs.path(), &mine));
    }

    /// A pane's row after `reports` — (state, session boundary, ms) — folded
    /// as the hook loop folds them (`pane_runtime.rs` `note_pane_state`):
    /// (state, session boundary, turn started at, state started at).
    fn pane_after(reports: &[(HookState, bool, i64)]) -> (HookState, bool, Option<i64>, i64) {
        let mut row: Option<(HookState, bool, Option<i64>, i64)> = None;
        for &(state, boundary, now) in reports {
            let state_started_at = zerocode_core::hook::state_clock(
                row.map(|(held, _, _, since)| (held, since)),
                state,
                now,
            );
            let turn_started_at = zerocode_core::notify::turn_started_after(
                row.map(|(held, _, turn, _)| (held, turn)),
                state,
                now,
            );
            row = Some((
                state,
                zerocode_core::hook::done_provenance(state, boundary),
                turn_started_at,
                state_started_at,
            ));
        }
        row.expect("a report")
    }

    fn turn_reported(reports: &[(HookState, bool, i64)]) -> bool {
        let (state, boundary, turn, since) = pane_after(reports);
        briefing_turn_reported(state, boundary, turn, since)
    }

    /// At the receipt's deadline a rest counts only when it ended a turn the
    /// hooks saw run. A `Notification` that says the agent parked at its
    /// prompt reads as `Done`, and a briefing left unsent in its composer
    /// parks there too (t-78356 review P3).
    #[test]
    fn a_parked_notice_is_no_turn_taken_at_the_receipts_deadline() {
        let started = (HookState::Done, true, 10);
        let parked = (HookState::Done, false, 70);
        assert!(!turn_reported(&[started]));
        assert!(!turn_reported(&[started, parked]));
        assert!(!turn_reported(&[(HookState::Idle, false, 10), parked]));
        assert!(!turn_reported(&[parked]));
        let work = (HookState::Working, false, 20);
        assert!(turn_reported(&[started, work]));
        assert!(turn_reported(&[
            started,
            (HookState::NeedsAttention, false, 20)
        ]));
        let finished = (HookState::Done, false, 30);
        assert!(turn_reported(&[started, work, finished]));
        assert!(turn_reported(&[started, work, finished, parked]));
    }

    #[test]
    fn a_worker_briefing_accepts_a_real_turn_but_not_a_session_boundary() {
        assert!(!briefing_work_reported(HookState::Done, true));
        assert!(!briefing_work_reported(HookState::Idle, false));
        for state in [
            HookState::Working,
            HookState::NeedsAttention,
            HookState::Done,
        ] {
            assert!(briefing_work_reported(state, false), "{state:?}");
        }
    }

    /// devin is told to skip its trust menu only in the checkout the split
    /// itself cut; an agent whose trust is an artifact, or any other tree,
    /// gets no words (t-124593).
    #[test]
    fn a_trust_flag_rides_only_a_summons_into_the_checkout_the_ledger_cut() {
        let devin = zerocode_core::agent_capabilities("devin");
        assert_eq!(
            trust_flag_words(devin, true),
            ["--respect-workspace-trust", "false"]
        );
        assert!(trust_flag_words(devin, false).is_empty());
        for artifact in ["claude", "codex", "zo", "antigravity"] {
            assert!(
                trust_flag_words(zerocode_core::agent_capabilities(artifact), true).is_empty(),
                "{artifact} got a trust flag beside its artifact"
            );
        }
        assert!(trust_flag_words(None, true).is_empty());

        // And the split says it before the spawn, in the cut's own terms —
        // read in the shipped half only, where this test's own words are not.
        let shipped = include_str!("agent_tools_runtime.rs")
            .split_once("#[cfg(test)]")
            .expect("the file has a test half")
            .0;
        let split = shipped
            .split_once("cut_by_the_ledger(&placed, isolated.is_some(), recorded_own)")
            .expect("the split tells the CLI its trust flag")
            .1;
        assert!(
            split.contains("PtyLane::spawn("),
            "the trust flag is added after the pane is spawned"
        );
    }

    /// The trust flag's checkout (t-124593 D1): the one this split cut, or
    /// one the ledger records as the worker's own — an inherited attempt's, a
    /// quota wall's handover, a reseat's, a restored pane's — and never the
    /// leader's checkout or a folder the ledger did not cut.
    #[test]
    fn a_checkout_is_the_ledgers_cut_when_this_split_cut_it_or_the_ledger_records_it() {
        use crate::agent_teams::WorkerHostPlacement::{Existing, Inherited, New};
        let new = New("t-1-example".into());
        let existing = Existing("/w/example".into());
        assert!(cut_by_the_ledger(&new, true, false));
        assert!(
            !cut_by_the_ledger(&new, false, true),
            "a cut that did not stand"
        );
        assert!(cut_by_the_ledger(&existing, false, true));
        assert!(
            !cut_by_the_ledger(&existing, false, false),
            "a tree the ledger did not cut"
        );
        assert!(
            !cut_by_the_ledger(&Inherited, true, true),
            "the leader's own checkout"
        );
    }

    /// The trust flag reaches a CLI's argv down one road — the worker's
    /// split, for a checkout the ledger cut — and no other launch (t-124593
    /// D1, the review's I3): a person's pane, a board's reopen, a restart's
    /// nudge or a resume that added it fails here. Every shipped source of
    /// the window is read, its line comments set aside.
    #[test]
    fn the_trust_flag_rides_no_launch_road_but_the_workers_split() {
        fn rust_files(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("a source folder").flatten() {
                let path = entry.path();
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default();
                // A test-only file (`tests.rs`, `*_tests.rs`) ships nothing.
                let test_only = name == "tests.rs" || name.ends_with("_tests.rs");
                if path.is_dir() {
                    rust_files(&path, found);
                } else if path.extension().is_some_and(|ext| ext == "rs") && !test_only {
                    found.push(path);
                }
            }
        }
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        files.sort();
        let mut roads = Vec::new();
        for path in files {
            let text = std::fs::read_to_string(&path).expect("a source");
            let shipped = text
                .split_once("#[cfg(test)]")
                .map_or(text.as_str(), |(head, _)| head);
            let code: String = shipped
                .lines()
                .map(|line| line.split_once("//").map_or(line, |(code, _)| code))
                .collect::<Vec<_>>()
                .join("\n");
            let name = path
                .strip_prefix(&src)
                .unwrap_or(&path)
                .display()
                .to_string();
            for spelled in [
                ".trust_flag()",
                "trust_flag_words(",
                "--respect-workspace-trust",
            ] {
                let count = code.matches(spelled).count();
                if count > 0 {
                    roads.push(format!("{name}: {spelled} × {count}"));
                }
            }
        }
        assert_eq!(
            roads,
            [
                "agent_tools_runtime.rs: .trust_flag() × 1",
                "agent_tools_runtime.rs: trust_flag_words( × 2",
            ],
            "the trust flag found a launch road of its own"
        );
    }

    #[test]
    fn worker_open_shim_dir_rides_no_launch_road_but_the_workers_split() {
        fn rust_files(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("a source folder").flatten() {
                let path = entry.path();
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default();
                let test_only = name == "tests.rs" || name.ends_with("_tests.rs");
                if path.is_dir() {
                    rust_files(&path, found);
                } else if path.extension().is_some_and(|ext| ext == "rs") && !test_only {
                    found.push(path);
                }
            }
        }
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        files.sort();
        let mut roads = Vec::new();
        for path in files {
            let text = std::fs::read_to_string(&path).expect("a source");
            let shipped = text
                .split_once("#[cfg(test)]")
                .map_or(text.as_str(), |(head, _)| head);
            let code: String = shipped
                .lines()
                .map(|line| line.split_once("//").map_or(line, |(code, _)| code))
                .collect::<Vec<_>>()
                .join("\n");
            let name = path
                .strip_prefix(&src)
                .unwrap_or(&path)
                .display()
                .to_string();
            for spelled in ["worker_open_shim_dir(", "worker_shim_dir("] {
                let count = code.matches(spelled).count();
                if count > 0 {
                    roads.push(format!("{name}: {spelled} × {count}"));
                }
            }
        }
        assert_eq!(
            roads,
            [
                "agent_tools_runtime.rs: worker_open_shim_dir( × 1",
                "hooks.rs: worker_open_shim_dir( × 1",
                "hooks.rs: worker_shim_dir( × 2",
            ],
            "the worker-only open shim dir reached a launch road outside the worker split"
        );
    }

    #[test]
    fn waiting_behind_sequence_lock_reduces_remaining_deadline() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let gate = super::computer_use::sequence::SequenceGate::default();
            let hold_cmd = zerocode_core::computer_use::ComputerCommand {
                method: zerocode_core::computer_use::ComputerMethod::Batch,
                params: serde_json::json!({}),
                json: true,
            };
            let wait_cmd = zerocode_core::computer_use::ComputerCommand {
                method: zerocode_core::computer_use::ComputerMethod::Click,
                params: serde_json::json!({"app": "Notes", "x": 10, "y": 10}),
                json: true,
            };
            let names: std::collections::BTreeSet<String> = ["notes".into()].into_iter().collect();

            let holder = gate.enter(&hold_cmd, &names).await.expect("holder lease");
            let received_at = std::time::Instant::now();
            let waiter = tokio::spawn({
                let gate = gate.clone();
                let names = names.clone();
                async move {
                    let _lease = gate.enter(&wait_cmd, &names).await.expect("waiter lease");
                    super::remaining_deadline_ms(5_000, Some(received_at))
                }
            });

            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
            drop(holder);

            let left = waiter.await.expect("waiter task");
            assert!(
                left <= 4_960,
                "remaining deadline must subtract sequence wait time, got {left} ms"
            );
        });
    }

    #[test]
    fn unclocked_local_request_keeps_full_budget_after_sequence_wait() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let gate = super::computer_use::sequence::SequenceGate::default();
            let hold_cmd = zerocode_core::computer_use::ComputerCommand {
                method: zerocode_core::computer_use::ComputerMethod::Batch,
                params: serde_json::json!({}),
                json: true,
            };
            let wait_cmd = zerocode_core::computer_use::ComputerCommand {
                method: zerocode_core::computer_use::ComputerMethod::Click,
                params: serde_json::json!({"app": "Notes", "x": 10, "y": 10}),
                json: true,
            };
            let names: std::collections::BTreeSet<String> = ["notes".into()].into_iter().collect();

            let holder = gate.enter(&hold_cmd, &names).await.expect("holder lease");
            let (reply, caller) = tokio::sync::oneshot::channel();
            let observed_left = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            let expired_records = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let waiter = tokio::spawn({
                let gate = gate.clone();
                let names = names.clone();
                let observed_left = std::sync::Arc::clone(&observed_left);
                let expired_records = std::sync::Arc::clone(&expired_records);
                async move {
                    let lease = gate.enter(&wait_cmd, &names).await.expect("waiter lease");
                    assert_eq!(super::remaining_deadline_ms(30, None), 30);
                    assert!(!super::computer_request_expired(30, None));
                    super::run_guarded_single_step(
                        lease,
                        reply,
                        true,
                        30,
                        None,
                        super::computer_use::sequence::Delay::default(),
                        move |_| {
                            expired_records.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        },
                        move || {
                            let left = super::computer_use::remaining_request_ms().unwrap_or(0);
                            observed_left.store(left, std::sync::atomic::Ordering::SeqCst);
                            super::computer_said("ran-local-flow")
                        },
                    )
                    .await;
                }
            });

            // Hold longer than the 30ms verb budget; an unclocked local Flow
            // request must not expire during lock wait and must start with its
            // full budget once execution begins.
            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
            drop(holder);
            waiter.await.expect("waiter task");
            let answer = caller.await.expect("local flow reply");
            assert_eq!(answer.exit_code, 0);
            assert_eq!(answer.stdout, "ran-local-flow");
            assert_eq!(expired_records.load(std::sync::atomic::Ordering::SeqCst), 0);
            assert!(
                observed_left.load(std::sync::atomic::Ordering::SeqCst) > 0,
                "local request must receive a fresh budget once execution starts"
            );
        });
    }

    #[test]
    fn closed_reply_after_sequence_wait_skips_desktop_step() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let gate = super::computer_use::sequence::SequenceGate::default();
            let hold_cmd = zerocode_core::computer_use::ComputerCommand {
                method: zerocode_core::computer_use::ComputerMethod::Batch,
                params: serde_json::json!({}),
                json: true,
            };
            let wait_cmd = zerocode_core::computer_use::ComputerCommand {
                method: zerocode_core::computer_use::ComputerMethod::Click,
                params: serde_json::json!({"app": "Notes", "x": 10, "y": 10}),
                json: true,
            };
            let names: std::collections::BTreeSet<String> = ["notes".into()].into_iter().collect();

            let holder = gate.enter(&hold_cmd, &names).await.expect("holder lease");
            let (reply, caller) = tokio::sync::oneshot::channel();
            let received_at = std::time::Instant::now();
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let expired_records = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let waiter = tokio::spawn({
                let gate = gate.clone();
                let names = names.clone();
                let calls = std::sync::Arc::clone(&calls);
                let expired_records = std::sync::Arc::clone(&expired_records);
                async move {
                    let lease = gate.enter(&wait_cmd, &names).await.expect("waiter lease");
                    super::run_guarded_single_step(
                        lease,
                        reply,
                        true,
                        5_000,
                        Some(received_at),
                        super::computer_use::sequence::Delay::default(),
                        move |_| {
                            expired_records.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        },
                        move || {
                            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            super::computer_said("ran")
                        },
                    )
                    .await;
                }
            });

            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            drop(caller);
            drop(holder);
            waiter.await.expect("waiter task");
            assert_eq!(
                calls.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "a request whose caller closed while waiting must never invoke desktop_step"
            );
            assert_eq!(
                expired_records.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "a closed caller must abort silently without recording an expiry refusal"
            );
        });
    }

    #[test]
    fn expired_deadline_after_sequence_wait_sends_structured_timeout_without_running_step() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let gate = super::computer_use::sequence::SequenceGate::default();
            let hold_cmd = zerocode_core::computer_use::ComputerCommand {
                method: zerocode_core::computer_use::ComputerMethod::Batch,
                params: serde_json::json!({}),
                json: true,
            };
            let wait_cmd = zerocode_core::computer_use::ComputerCommand {
                method: zerocode_core::computer_use::ComputerMethod::Click,
                params: serde_json::json!({"app": "Notes", "x": 10, "y": 10}),
                json: true,
            };
            let names: std::collections::BTreeSet<String> = ["notes".into()].into_iter().collect();

            let holder = gate.enter(&hold_cmd, &names).await.expect("holder lease");
            let (reply, caller) = tokio::sync::oneshot::channel();
            let received_at = std::time::Instant::now();
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let expired_records = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let waiter = tokio::spawn({
                let gate = gate.clone();
                let names = names.clone();
                let calls = std::sync::Arc::clone(&calls);
                let expired_records = std::sync::Arc::clone(&expired_records);
                async move {
                    let lease = gate.enter(&wait_cmd, &names).await.expect("waiter lease");
                    super::run_guarded_single_step(
                        lease,
                        reply,
                        true,
                        30,
                        Some(received_at),
                        super::computer_use::sequence::Delay::default(),
                        move |_| {
                            expired_records.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        },
                        move || {
                            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            super::computer_said("ran")
                        },
                    )
                    .await;
                }
            });

            tokio::time::sleep(std::time::Duration::from_millis(55)).await;
            drop(holder);
            waiter.await.expect("waiter task");
            assert_eq!(
                calls.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "a request whose arrival deadline elapsed during wait must not invoke desktop_step"
            );
            assert_eq!(
                expired_records.load(std::sync::atomic::Ordering::SeqCst),
                1,
                "expired request must record its refusal through the evidence callback"
            );
            let answer = caller
                .await
                .expect("waiting caller must receive structured timeout");
            assert_ne!(answer.exit_code, 0);
            let parsed: serde_json::Value =
                serde_json::from_str(&answer.stderr).expect("json timeout envelope");
            assert_eq!(
                parsed
                    .pointer("/error/code")
                    .and_then(serde_json::Value::as_str),
                Some(zerocode_core::computer_use_protocol::error_code::ACTION_TIMEOUT)
            );
            assert_eq!(
                parsed
                    .pointer("/error/delivery")
                    .and_then(serde_json::Value::as_str),
                Some("not_delivered")
            );
        });
    }

    #[test]
    fn closing_caller_during_sequence_wait_cancels_enter_immediately() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let gate = super::computer_use::sequence::SequenceGate::default();
            let hold_cmd = zerocode_core::computer_use::ComputerCommand {
                method: zerocode_core::computer_use::ComputerMethod::Batch,
                params: serde_json::json!({}),
                json: true,
            };
            let wait_cmd = zerocode_core::computer_use::ComputerCommand {
                method: zerocode_core::computer_use::ComputerMethod::Click,
                params: serde_json::json!({"app": "Notes", "x": 10, "y": 10}),
                json: true,
            };
            let names: std::collections::BTreeSet<String> = ["notes".into()].into_iter().collect();

            let _holder = gate.enter(&hold_cmd, &names).await.expect("holder lease");
            let (mut reply, caller) = tokio::sync::oneshot::channel::<zerocode_hookd::TeamAnswer>();
            let started = std::time::Instant::now();
            let waiter = tokio::spawn({
                let gate = gate.clone();
                let names = names.clone();
                async move {
                    tokio::select! {
                        biased;
                        () = reply.closed() => "cancelled",
                        _ = gate.enter_within(&wait_cmd, &names, std::time::Duration::from_secs(30)) => "entered",
                    }
                }
            });

            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            drop(caller);
            let outcome = tokio::time::timeout(std::time::Duration::from_millis(500), waiter)
                .await
                .expect("waiter must exit promptly when caller closes")
                .expect("waiter join");
            assert_eq!(outcome, "cancelled");
            assert!(
                started.elapsed() < std::time::Duration::from_secs(1),
                "sequence wait must cancel immediately instead of waiting for TURN_WAIT"
            );
        });
    }

    #[test]
    fn request_scope_clamps_wait_budget_and_reports_caller_disconnect() {
        let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let check_alive = std::sync::Arc::clone(&alive);
        let started = std::time::Instant::now();
        let _scope = super::computer_use::enter_request_scope(started, 80, move || {
            check_alive.load(std::sync::atomic::Ordering::Acquire)
        });
        assert!(!super::computer_use::caller_disconnected());
        let left = super::computer_use::remaining_request_ms().expect("budget");
        assert!(left <= 80);

        alive.store(false, std::sync::atomic::Ordering::Release);
        assert!(super::computer_use::caller_disconnected());
    }

    #[test]
    fn set_value_reserves_the_native_control_wait_in_milliseconds() {
        use zerocode_core::computer_use::{ComputerMethod, hold_of};
        let control = hold_of(ComputerMethod::SetValue).unwrap();
        let native = include_str!(
            "../native/computer-use-macos/Sources/ZeroCodeComputerUseMacOSCore/ActionDelivery.swift"
        )
        .replace('_', "");
        for (name, ms) in [
            ("defaultWaitMs", control.absent_ms),
            ("longestWaitMs", control.max_ms),
        ] {
            assert!(
                native.contains(&format!("var {name}: Int {{ {ms} }}")),
                "{name}"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_marked_set_value_sends_the_earlier_control_or_request_deadline() {
        use super::computer_use::{confirm::Asking, enter_request_scope, remaining_request_ms};
        use serde_json::json;
        use zerocode_core::computer_use::{ComputerCommand, ComputerMethod, hold_of};

        let control = hold_of(ComputerMethod::SetValue).unwrap();
        let long = control.max_ms * 2;
        let short = control.max_ms / 2;
        for (timeout, request, bound) in [
            (None, long, control.absent_ms),
            (Some(375), long, 375),
            (Some(long), long, control.max_ms),
            (Some(long), short, short),
            (Some(0), short, short),
        ] {
            let mut command = ComputerCommand {
                method: ComputerMethod::SetValue,
                params: json!({"mark": 1, "look": "fixture", "value": "x"}),
                json: true,
            };
            if let Some(ms) = timeout {
                command.params["timeoutMs"] = ms.into();
            }
            let resolved = super::command_for_mark(
                &command,
                json!({"app": "Fixture", "elementIndex": 1, "plainInputOnly": true, "value": "x"}),
            );
            let _scope = enter_request_scope(std::time::Instant::now(), request, || true);
            let before = crate::computer_use::host_uptime_ns().unwrap() / 1_000_000;
            let sent = super::call_with_confirmation_asker(
                &resolved,
                Asking::Person,
                &mut |method, params| {
                    assert_eq!(method, "setValue");
                    Ok(params)
                },
                &mut |_, _, _| panic!("set-value does not ask for a press"),
            )
            .unwrap();
            let after = crate::computer_use::host_uptime_ns().unwrap() / 1_000_000;
            assert_eq!(sent["plainInputOnly"], true);
            assert_eq!(sent["timeoutMs"], command.params["timeoutMs"]);
            let deadline = sent["setValueDeadlineUptimeMs"].as_u64().unwrap();
            let least = before + remaining_request_ms().unwrap().min(bound);
            assert!((least..=after + bound).contains(&deadline), "{sent}");
        }
    }

    #[test]
    fn confirm_wait_exits_promptly_when_caller_disconnects_and_late_approval_sends_no_input() {
        let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let check_alive = std::sync::Arc::clone(&alive);
        let _scope = super::computer_use::enter_request_scope(
            std::time::Instant::now(),
            30_000,
            move || check_alive.load(std::sync::atomic::Ordering::Acquire),
        );
        let (_tx, rx) = std::sync::mpsc::channel::<super::computer_use::confirm::Reply>();
        let dropper = std::sync::Arc::clone(&alive);
        let handle = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            dropper.store(false, std::sync::atomic::Ordering::Release);
        });
        let started = std::time::Instant::now();
        let handed =
            super::computer_use::confirm::wait_handed(&rx, std::time::Duration::from_secs(120));
        handle.join().expect("dropper thread");
        assert_eq!(
            handed.decision,
            super::computer_use::confirm::Decision::TimedOut,
            "confirm wait must abort when caller disconnects"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "confirm wait must wake promptly instead of waiting 120s"
        );

        // Even if an asker returns Allowed right as the caller disconnected,
        // call_with_the_persons_last_step must refuse before sending input.
        let cmd = zerocode_core::computer_use::ComputerCommand {
            method: zerocode_core::computer_use::ComputerMethod::Click,
            params: serde_json::json!({"x": 10, "y": 10, "confirming": "destructive", "label": "Delete"}),
            json: true,
        };
        let mut calls = 0usize;
        let err = super::call_with_confirmation_asker(
            &cmd,
            super::computer_use::confirm::Asking::Person,
            &mut |_, _| {
                calls += 1;
                Ok(serde_json::json!({}))
            },
            &mut |_, _, _| super::computer_use::confirm::Decision::Allowed,
        )
        .expect_err("disconnected caller must block input even after Allowed");
        assert_eq!(calls, 0, "must not invoke helper after caller disconnected");
        assert_eq!(
            err.code,
            zerocode_core::computer_use_protocol::error_code::ACTION_TIMEOUT
        );
    }

    #[test]
    fn card_code_entry_aborts_before_browser_and_emulator_input_when_request_ended() {
        use zerocode_core::computer_use_protocol::{NOT_DELIVERED, error_code};
        use zerocode_core::handoff_code::{EnterInto, OneTimeCode};

        struct CountingTyper {
            browser_calls: usize,
            emulator_calls: usize,
        }
        impl super::computer_use::enter::Typer for CountingTyper {
            fn computer(
                &mut self,
                _: &zerocode_core::computer_use::ComputerCommand,
            ) -> Result<serde_json::Value, super::computer_use::ComputerUseError> {
                unreachable!("computer path not exercised here")
            }
            fn browser(
                &mut self,
                _: &[String],
                _: Option<u64>,
            ) -> Result<(), super::computer_use::ComputerUseError> {
                self.browser_calls += 1;
                Ok(())
            }
            fn emulator(
                &mut self,
                _: &[String],
            ) -> Result<(), super::computer_use::ComputerUseError> {
                self.emulator_calls += 1;
                Ok(())
            }
        }

        let browser_into = EnterInto::from_words(&[
            "browser".into(),
            "type".into(),
            "tab-1".into(),
            "#otp".into(),
        ])
        .expect("browser into");
        let emulator_into = EnterInto::from_words(&[
            "emulator".into(),
            "text".into(),
            "--platform".into(),
            "android".into(),
            "--device".into(),
            "Pixel_9".into(),
        ])
        .expect("emulator into");

        let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let alive_for_scope = std::sync::Arc::clone(&alive);
        let _scope =
            super::computer_use::enter_request_scope(std::time::Instant::now(), 5_000, move || {
                alive_for_scope.load(std::sync::atomic::Ordering::SeqCst)
            });

        let mut typer = CountingTyper {
            browser_calls: 0,
            emulator_calls: 0,
        };
        let browser_err = super::computer_use::enter::enter(
            "verification code",
            OneTimeCode::parse("123456").expect("code"),
            &browser_into,
            &mut typer,
        )
        .expect_err("disconnected caller must drop code before browser input");
        assert_eq!(typer.browser_calls, 0);
        assert_eq!(browser_err.code, error_code::ACTION_TIMEOUT);
        assert_eq!(browser_err.delivery.as_deref(), Some(NOT_DELIVERED));

        let emulator_err = super::computer_use::enter::enter(
            "verification code",
            OneTimeCode::parse("654321").expect("code"),
            &emulator_into,
            &mut typer,
        )
        .expect_err("disconnected caller must drop code before emulator input");
        assert_eq!(typer.emulator_calls, 0);
        assert_eq!(emulator_err.code, error_code::ACTION_TIMEOUT);
        assert_eq!(emulator_err.delivery.as_deref(), Some(NOT_DELIVERED));

        // Live caller continues to deliver both browser and emulator codes.
        alive.store(true, std::sync::atomic::Ordering::SeqCst);
        super::computer_use::enter::enter(
            "verification code",
            OneTimeCode::parse("123456").expect("code"),
            &browser_into,
            &mut typer,
        )
        .expect("live caller should deliver browser code");
        super::computer_use::enter::enter(
            "verification code",
            OneTimeCode::parse("654321").expect("code"),
            &emulator_into,
            &mut typer,
        )
        .expect("live caller should deliver emulator code");
        assert_eq!(typer.browser_calls, 1);
        assert_eq!(typer.emulator_calls, 1);
    }

    #[test]
    fn emulator_code_entry_disconnect_during_device_lookup_skips_input_and_returns_not_delivered() {
        use zerocode_core::computer_use::EmulatorMethod;
        use zerocode_core::computer_use_protocol::{NOT_DELIVERED, error_code};

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");

        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel::<()>();
        let reply_slot = std::sync::Arc::new(std::sync::Mutex::new(Some(reply_tx)));
        let check_slot = std::sync::Arc::clone(&reply_slot);
        let _guard =
            super::computer_use::enter_request_scope(std::time::Instant::now(), 5_000, move || {
                check_slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .is_some_and(|tx| !tx.is_closed())
            });
        let scope = super::computer_use::capture_request_scope();

        let send_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let send_calls_inner = std::sync::Arc::clone(&send_calls);
        let err = rt
            .block_on(super::computer_use::with_code_entry_scope(
                scope,
                super::android_text_after_serial(
                    move || async move {
                        // Close caller response channel while device lookup is in flight,
                        // then finish lookup cleanly.
                        drop(reply_rx);
                        Ok("emulator-5554".to_string())
                    },
                    move |_serial| async move {
                        send_calls_inner.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Ok(())
                    },
                ),
            ))
            .expect_err("closing caller during lookup must abort before ADB input");
        assert_eq!(send_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(err.code, error_code::ACTION_TIMEOUT);
        assert_eq!(err.delivery.as_deref(), Some(NOT_DELIVERED));

        // Ensure emulator_answer -> input_answered preserves action_timeout + not_delivered.
        let team_answer = super::emulator_answer(EmulatorMethod::Text, true, Err(err));
        let surfaced = super::input_answered(&team_answer)
            .expect_err("input_answered must preserve ended-before-input refusal");
        assert_eq!(surfaced.code, error_code::ACTION_TIMEOUT);
        assert_eq!(surfaced.delivery.as_deref(), Some(NOT_DELIVERED));

        // While the caller remains connected, device lookup proceeds to send input once.
        let (live_tx, _live_rx) = tokio::sync::oneshot::channel::<()>();
        let live_slot = std::sync::Arc::new(std::sync::Mutex::new(Some(live_tx)));
        let live_check = std::sync::Arc::clone(&live_slot);
        let _live_guard =
            super::computer_use::enter_request_scope(std::time::Instant::now(), 5_000, move || {
                live_check
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .is_some_and(|tx| !tx.is_closed())
            });
        let live_scope = super::computer_use::capture_request_scope();
        let sent_serial = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
        let sent_serial_inner = std::sync::Arc::clone(&sent_serial);
        let live_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let live_calls_inner = std::sync::Arc::clone(&live_calls);
        rt.block_on(super::computer_use::with_code_entry_scope(
            live_scope,
            super::android_text_after_serial(
                || async { Ok("emulator-5554".to_string()) },
                move |serial| async move {
                    live_calls_inner.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    *sent_serial_inner
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(serial);
                    Ok(())
                },
            ),
        ))
        .expect("live caller should deliver emulator code");
        assert_eq!(live_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            sent_serial
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_deref(),
            Some("emulator-5554")
        );
    }
}

#[cfg(test)]
#[path = "computer_use/key_combinations_tests.rs"]
mod key_combinations_tests;
