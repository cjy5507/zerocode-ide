//! §2.2 of `docs/design/quota-aware-summoning-and-handover.md`: the quota
//! wall is judged by TWO witnesses, asked beside the stall probe's evidence
//! and outside the team table, and the ledger takes neither alone.

use std::path::Path;

fn shell_source(name: &str) -> String {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    std::fs::read_to_string(src.join(name)).unwrap_or_else(|why| panic!("{name}: {why}"))
}

fn core_source(name: &str) -> String {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../zerocode-core/src");
    std::fs::read_to_string(src.join(name)).unwrap_or_else(|why| panic!("{name}: {why}"))
}

/// The wall witness rides the stall sweep: asked only of a pane the stall
/// probe found quiet, after the team table is given back, through the pure
/// two-witness function, and written down through the actor beside the
/// quiet sweep it replaces for that pane. The stall probe's four pieces of
/// evidence — hook `Working`, PTY `last_output_at`, `QUIET_GRACE_MS`, the
/// never-output fallback — stand as they were.
#[test]
fn the_wall_witness_is_asked_beside_the_stall_probe_and_outside_the_team_table() {
    let orchestration = shell_source("orchestration.rs");
    let sweep = super::support::block_after(&orchestration, "fn notify_stalled_workers(");
    let table_given_back = sweep
        .find("drop(teams);")
        .expect("the sweep gives the team table back");
    let stall_probe = sweep
        .find("host.quiet_since(")
        .expect("the stall probe is still asked");
    // Formatting-stable: rustfmt may break `host` and the method apart.
    let wall_probe = sweep
        .find(".quota_wall_marker(one.term, &one.agent)")
        .expect("the wall witness is asked of the host");
    assert!(
        table_given_back < stall_probe && table_given_back < wall_probe,
        "a host probe runs under the team table:\n{sweep}"
    );
    assert!(
        wall_probe > stall_probe,
        "the wall is asked of a pane the stall probe has not found quiet"
    );
    for needed in [
        "zerocode_core::orchestration::quota_wall_witness(",
        // The cache road, for the login the PANE runs as (t-7538): a pane
        // launched as A keeps A's login after the default moves to B, and is
        // judged by that login's own reading (astra R6).
        "usage_headroom_of_account(",
        "one.pane.as_ref(),",
        "held.actor.quota_walls(",
        "held.actor.quiet_sweep(",
        "walled_already",
        // A wall silences its attempt while it stands, and no longer; the
        // wait rung asks the gauge from the reset on and judges the lift with
        // both witnesses before the silence is anything else (t-6427).
        "zerocode_core::orchestration::wall_phase(run, worker, &dispatch.id, now_ms)",
        "zerocode_core::orchestration::read_lift(",
        "held.actor.quota_lifts(",
        "host.ask_usage(gauge);",
    ] {
        assert!(
            sweep.contains(needed),
            "the sweep lost `{needed}`:\n{sweep}"
        );
    }
    assert!(
        !sweep.contains("end_attempt(") && !sweep.contains("worker-stop"),
        "the witness settles something"
    );

    let tools = shell_source("agent_tools_runtime.rs");
    let stall = super::support::block_after(
        &tools,
        "fn quiet_since(&self, term: TermId, worker_started_ms: i64, now_ms: i64) -> Option<i64> {",
    );
    for evidence in [
        "HookState::Working",
        "last_output_epoch_ms()",
        "quiet_since_output(",
        "worker_started_ms",
    ] {
        assert!(
            stall.contains(evidence),
            "the stall probe lost `{evidence}`:\n{stall}"
        );
    }
    let quiet = super::support::block_after(&tools, "fn quiet_since_output(");
    assert!(quiet.contains("QUIET_GRACE_MS") && quiet.contains("worker_started_ms"));
    // The retirement fence is one helper both witnesses are read under — the
    // wall's and the classifier decline's (t-6747).
    let fence = super::support::block_after(&tools, "fn with_quiet_screen(");
    for evidence in [
        "pane_states()",
        "lock_pty(&held)",
        "quiet_since_output(",
        "observe(&screen, since_ms)",
    ] {
        assert!(
            fence.contains(evidence),
            "the retirement fence lost {evidence}"
        );
    }
    let fenced = super::support::block_after(&tools, "fn with_quota_wall_observation(");
    for evidence in [
        "self.with_quiet_screen(",
        "quota_wall::marker_for(",
        "commit(marker)",
    ] {
        assert!(
            fenced.contains(evidence),
            "the wall's fenced reading lost {evidence}"
        );
    }
    let declined = super::support::block_after(&tools, "fn with_classifier_decline_observation(");
    for evidence in [
        "self.with_quiet_screen(",
        "quota_wall::decline_reading_for(",
        "commit(reading, since_ms)",
    ] {
        assert!(
            declined.contains(evidence),
            "the decline's fenced reading lost {evidence}"
        );
    }
    let marker = super::support::block_after(&tools, "fn quota_wall_marker(");
    let table_first = marker
        .find("quota_wall::has_rule(")
        .expect("the real host asks the marker table");
    let grid_copied = marker
        .find("self.capture(")
        .expect("the real host reads the screen");
    assert!(
        table_first < grid_copied,
        "the grid is copied before the table is asked:\n{marker}"
    );
    assert!(
        marker.contains("quota_wall::marker_for(") && marker.contains("transcript_path"),
        "the real host does not read the transcript's tail:\n{marker}"
    );

    let table = shell_source("quota_wall.rs");
    assert_eq!(
        table
            .matches("const STALL_MARKERS: &[StallMarkerRule] = &[")
            .count(),
        1,
        "the marker table is one table"
    );
    for agent in ["\"codex\"", "\"claude\"", "\"zo\""] {
        assert!(table.contains(agent), "the marker table lost {agent}");
    }

    let core = core_source("orchestration.rs");
    let witness = super::support::block_after(&core, "pub fn quota_wall_witness(");
    for needed in [
        "let marker = marker?;",
        "let headroom = headroom?;",
        "read_gauge(headroom, now_ms)",
        // At the wall AND fresh, through the one sentence every road that
        // acts on a spent gauge reads (t-4839).
        "!reading.wall_to_act_on()",
        "headroom.updated_at_ms > now_ms",
    ] {
        assert!(
            witness.contains(needed),
            "the two-witness rule lost `{needed}`:\n{witness}"
        );
    }
    // That sentence, and the two readers that would otherwise each keep their
    // own copy of it: the summons refusal, and the set a summon judgment is
    // closed over. 2026-09-19 is what two copies cost — a gauge too old to
    // refuse on was a wall in the options alone, so the agent the window went
    // on to summon was missing from the choice and the row read as a
    // disagreement.
    let sentence = super::support::block_after(&core, "fn wall_to_act_on(&self) -> bool {");
    assert!(
        sentence.contains("self.at_wall && !self.stale"),
        "the one wall sentence stopped asking for a fresh number:\n{sentence}"
    );
    let rooms = super::support::block_after(&core, "fn installed_rooms(");
    assert!(
        rooms.contains("read_gauge(held, now_ms).wall_to_act_on()"),
        "the options pass judges a wall of its own again:\n{rooms}"
    );
    let verdict = super::support::block_after(&core, "pub fn quota_verdict(");
    assert!(
        verdict.contains("if reading.at_wall && !reading.wall_to_act_on() {")
            && verdict.contains("if reading.wall_to_act_on() {"),
        "the refusal road stopped reading the one sentence:\n{verdict}"
    );
    let gauge = super::support::block_after(&core, "fn read_gauge(");
    for needed in [
        "QUOTA_POLICY.wall_percent",
        "QUOTA_POLICY.snapshot_max_age_ms",
    ] {
        assert!(
            gauge.contains(needed),
            "the shared quota gauge lost {needed}"
        );
    }
    // How long a wall stands is one reading of its own row against one table
    // (t-6427): its reset and the slack when that reset is waitable, the
    // longest wait from its witness otherwise.
    let wall = super::support::block_after(&core, "pub fn newest_wall(");
    assert!(
        wall.contains("MessageKind::QuotaWalled")
            && wall.contains("wall_window(observed_at_ms, resets_at_ms)"),
        "the wall's own reading lost its row or its window:\n{wall}"
    );
    let window = super::support::block_after(&core, "fn wall_window(");
    for needed in [
        "QUOTA_WAIT_POLICY.slack_ms",
        "QUOTA_WAIT_POLICY.max_wait_ms",
    ] {
        assert!(
            window.contains(needed),
            "the wall's window lost `{needed}`:\n{window}"
        );
    }
    // The write, and the notice it decides where its `quota_walls_due`
    // question reads it too (t-81273).
    let news = super::support::block_after(&core, "pub fn workers_quota_walled(").to_string()
        + super::support::block_after(&core, "fn quota_wall_notice(");
    assert!(
        news.contains("MessageKind::QuotaWalled")
            && news.contains("worker.taken_over")
            && news
                .contains("newest_wall(run, &dispatch.id).is_some_and(|wall| wall.stands(now_ms))"),
        "the notice road lost its kind, its takeover rule or its one wall per window:\n{news}"
    );
    assert!(
        !news.contains("end_attempt(") && !news.contains("TaskStatus::"),
        "the notice settles something:\n{news}"
    );
}

/// The handover walk (§2.3) is three argv steps through the ONE door, in the
/// order `--retry-of` forces — ① the WIP commit, ② `worker-stop`, ③
/// `worker-start --retry-of … --inherit-checkout` — each named to the ledger
/// as it happens, reserved before the first and settled after the last;
/// it rides the beat that already exists, outside every lock, and no second
/// ledger API grows beside the verbs.
#[test]
fn the_handover_walk_is_three_argv_steps_through_the_one_door_in_order() {
    let orchestration = shell_source("orchestration.rs");
    let walk = super::support::block_after(&orchestration, "pub(crate) fn walk_handover(");
    let at = |needle: &str| {
        walk.find(needle)
            .unwrap_or_else(|| panic!("the handover walk lost `{needle}`:\n{walk}"))
    };
    let reserved = at("actor.handover_begin(");
    let committed = at("door.wip_commit(");
    // The recap is read while the walled pane still stands: ② closes it, and
    // with it the window's record of which transcript was the worker's.
    let recapped = at(".predecessor_tail(plan)");
    // ② and ③ are built by the two builders a person's press on a quota-wall
    // chip builds them with too (t-39771): one spelling of each verb.
    let stopped = at("handover_stop_argv(");
    let started = at("handover_start_argv(");
    // The LAST settle: the first is the `failed` closure, defined before the
    // steps so a refused step can settle without repeating itself.
    let settled = walk
        .rfind("actor.handover_settle(")
        .expect("the handover walk lost its settle");
    assert!(
        reserved < committed
            && committed < recapped
            && recapped < stopped
            && stopped < started
            && started < settled,
        "the steps are out of order:\n{walk}"
    );
    for needed in [
        "plan.cause.reason()",
        "handover_paragraph(plan,",
        "actor.handover_step(",
        "HANDOVER_STEPS",
    ] {
        assert!(walk.contains(needed), "the handover walk lost `{needed}`");
    }
    let stop = super::support::block_after(&orchestration, "pub(crate) fn handover_stop_argv(");
    for needed in [
        "\"worker-stop\".to_string()",
        "\"--reason\".to_string()",
        "reason.to_string()",
        "\"--retry-request\".to_string()",
        "format!(\"handover-{dispatch}-stop\")",
    ] {
        assert!(
            stop.contains(needed),
            "the stop's argv lost `{needed}`:\n{stop}"
        );
    }
    let start = super::support::block_after(&orchestration, "pub(crate) fn handover_start_argv(");
    for needed in [
        "\"worker-start\".to_string()",
        "\"--retry-of\".to_string()",
        "\"--inherit-checkout\".to_string()",
        "\"--retry-request\".to_string()",
        "format!(\"handover-{dispatch}-start\")",
    ] {
        assert!(
            start.contains(needed),
            "the start's argv lost `{needed}`:\n{start}"
        );
    }
    for forbidden in [
        ".end_attempt(",
        ".prepare_worker_start(",
        ".start_worker(",
        "actor.plan(",
        ".post(",
    ] {
        assert!(
            !walk.contains(forbidden),
            "the handover walk reaches the ledger without the argv road: `{forbidden}`"
        );
    }
    let door = super::support::block_after(&orchestration, "impl HandoverDoor for LiveDoor<'_> {");
    assert!(
        door.contains("crate::quota_wall::wip_commit(") && door.contains("run_from_seat(\n"),
        "the production door lost git or the one road:\n{door}"
    );
    let beat = super::support::block_after(&orchestration, "fn walk_handovers(");
    assert!(
        beat.contains("zerocode_core::orchestration::next_handover")
            && beat.contains("current_pane_capability(&plan.team, &plan.pane)")
            && beat.contains("drop(rows);"),
        "the beat's half plans from a snapshot and presents the seat:\n{beat}"
    );
    let dropped = beat.find("drop(rows);").expect("the snapshot is let go");
    let walked = beat.find("walk_handover(").expect("the walk");
    assert!(dropped < walked, "the walk holds the snapshot");
    let tick = super::support::block_after(&orchestration, "pub(crate) fn tick(");
    let stalled = tick
        .find("notify_stalled_workers(host, now_ms);")
        .expect("the stall sweep");
    let handed = tick
        .find("walk_handovers(host, overrides, now_ms);")
        .expect("the walk rides the beat");
    assert!(
        stalled < handed,
        "the walk runs before the wall is witnessed"
    );
    let core = core_source("orchestration.rs");
    // The stop's reason is the cause's own word, one per cause (t-6747).
    let reasons =
        super::support::block_after(&core, "pub const fn reason(&self) -> &'static str {");
    assert!(
        reasons.contains("Self::QuotaWall { .. } => \"quota-wall\"")
            && reasons.contains("Self::ClassifierDecline { .. } => \"classifier-decline\""),
        "a handover's stop lost its cause's word:\n{reasons}"
    );
    // What every handover keeps — the beat's walk and a person's press on a
    // quota-wall chip alike (t-39771) — in the one rule both read.
    let eligible = super::support::block_after(&core, "fn handover_eligible<");
    for needed in [
        "dispatch.is_open()",
        "worker.taken_over",
        "handover_consumes_attempt",
        "QUOTA_POLICY.handover_max",
    ] {
        assert!(
            eligible.contains(needed),
            "the eligibility rule lost `{needed}`:\n{eligible}"
        );
    }
    let plan = super::support::block_after(&core, "fn handover_candidate<");
    for needed in [
        "handover_eligible(run, dispatch_id)?",
        // The ladder's earlier rungs hold it (t-6427) — the wait rung is a
        // wall's own, so a classifier decline skips it (t-6747).
        "news == MessageKind::QuotaWalled",
        "ladder_holds(run, worker, dispatch_id, QuotaWallRung::Handover, now_ms)",
        "effective_handover_order(run, worker, news)",
    ] {
        assert!(
            plan.contains(needed),
            "the candidate rule lost `{needed}`:\n{plan}"
        );
    }
    let restart = super::support::block_after(&core, "pub fn window_restarted(");
    assert!(
        restart.contains("HANDOVER_INTERRUPTED") && restart.contains("deliver_receipt("),
        "a restart no longer reports a half-walked handover:\n{restart}"
    );
    // One ladder, walked from its own table, and one table of closed words.
    assert_eq!(
        core.matches("pub const QUOTA_WALL_LADDER: [QuotaWallRung; 2] =")
            .count(),
        1,
        "the ladder is one table"
    );
    let holds = super::support::block_after(&core, "fn ladder_holds(");
    assert!(
        holds.contains("QUOTA_WALL_LADDER") && holds.contains(".take_while("),
        "the hold stopped reading the ladder's order:\n{holds}"
    );
    let named =
        super::support::block_after(&core, "pub fn named(value: &str) -> Result<Self, String> {");
    assert!(
        named.contains("QuotaWallRung::word") && named.contains("named_alternative(piece)"),
        "--on-quota-wall stopped reading the one table of words:\n{named}"
    );
}

/// The guide teaches the two new flags and the two new kinds of news, in
/// the words the ledger uses — a coordinator reads this before it reads
/// `help`.
#[test]
fn the_orchestration_guide_teaches_the_handover_order_and_its_flags() {
    let skill = super::support::ORCHESTRATION_GUIDE;
    for needed in [
        "--inherit-checkout",
        "handover-policy --on-quota-wall <agent[:model[:effort]]>",
        "--wip-commit",
        "handover-policy --off",
        "`quota_walled`",
        "`handover` receipt",
        "worker-stop --reason quota-wall",
        "wip(handover):",
        "steps:",
        "at most\ntwice",
        "`interrupted`",
        "TWO witnesses",
        // The ladder (t-6427): the closed word, its order and its receipts.
        "closed word `wait`",
        "`wait,<agent[:model[:effort]]>`",
        "`run-show.handover.ladder`",
        "`rung: \"handover\"`",
        "`reason: \"quota_lifted\"`",
        "Nothing is typed for you.",
    ] {
        assert!(
            skill.contains(needed),
            "the orchestration guide no longer teaches `{needed}`"
        );
    }
}

/// t-4537: a worker whose own transcript ends on a transient API error is
/// typed at once under a declared order. The stall-cause table is still one
/// table and its transient rows read no screen; the probe rides the stall
/// sweep after the wall's own witness and outside the team table; the
/// continuation is licensed by the SAME composer reading the mail pointer
/// uses, planned by the one pure rule, reserved before the words, typed
/// through the pointer's guarded door, and settled only on the provider's
/// prompt report within the window's one submit budget.
#[test]
fn the_transient_error_continuation_rides_the_stall_sweep_through_the_pointers_doors() {
    let table = shell_source("quota_wall.rs");
    let rows = super::support::block_after(&table, "const STALL_MARKERS: &[StallMarkerRule] = &[");
    for needed in [
        "cause: StallCause::TransientApiError",
        "errors: &[\"server_error\"]",
        "info: \"server_overloaded\"",
        "message_starts: Some(\"stream disconnected before completion\")",
    ] {
        assert!(rows.contains(needed), "the table lost `{needed}`:\n{rows}");
    }
    let transient_rows = rows
        .split("StallMarkerRule {")
        .filter(|row| row.contains("StallCause::TransientApiError"))
        .collect::<Vec<_>>();
    assert_eq!(
        transient_rows.len(),
        2,
        "one transient row per measured CLI"
    );
    for row in transient_rows {
        assert!(
            row.contains("screen: &[],"),
            "a transient row reads a screen line, which cannot say which turn it ends:\n{row}"
        );
    }

    let orchestration = shell_source("orchestration.rs");
    let sweep = super::support::block_after(&orchestration, "fn notify_stalled_workers(");
    let table_given_back = sweep
        .find("drop(teams);")
        .expect("the team table is let go");
    let wall = sweep
        .find(".quota_wall_marker(one.term, &one.agent)")
        .expect("the wall is asked");
    let transient = sweep
        .find("crate::quota_wall::transient_error_for(")
        .expect("the transient cause is asked");
    let walls_written = sweep
        .find("held.actor.quota_walls(")
        .expect("walls are written");
    let resumed = sweep
        .find("resume_stalled_workers(host,")
        .expect("the continuation rides the sweep");
    assert!(
        table_given_back < wall && wall < transient && walls_written < resumed,
        "the transient probe is out of order:\n{sweep}"
    );
    assert!(
        sweep.contains("one.resume_declared"),
        "a transcript is read for an undeclared run"
    );

    let resume = super::support::block_after(&orchestration, "fn resume_stalled_workers(");
    let at = |needle: &str| {
        resume
            .find(needle)
            .unwrap_or_else(|| panic!("the continuation lost `{needle}`:\n{resume}"))
    };
    let licensed = at("composer_at_rest(host, one.term, heard)");
    let planned = at("resume_plan(run, &one.worker, &marker, now_ms)");
    let reserved = at("actor.resume_begin(plan, now_ms)");
    let typed = at("host.point(one.term, RESUME_LINE, true)");
    assert!(
        licensed < planned && planned < reserved && reserved < typed,
        "the continuation types before it is licensed, planned or reserved:\n{resume}"
    );
    assert!(resume.contains("Some(Err(NotResumed::InFlight)) => continue"));
    for forbidden in [".send(", ".paste(", "type_prompt_at_term("] {
        assert!(
            !resume.contains(forbidden),
            "the continuation types around the pointer's guarded door: `{forbidden}`"
        );
    }
    let pointer = super::support::block_after(&orchestration, "fn point_at_waiting_mail(");
    assert!(
        pointer.contains("composer_at_rest(host, term, heard)"),
        "the pointer and the continuation read the composer apart"
    );
    let outcome = super::support::block_after(&orchestration, "fn resume_outcome(");
    for needed in [
        "if one.prompt_seen",
        "zerocode_pty::ready::SUBMIT_ACK_TIMEOUT",
        "DeliveryOutcome::Refused(why)",
    ] {
        assert!(
            outcome.contains(needed),
            "the settlement lost `{needed}`:\n{outcome}"
        );
    }
    let tick = super::support::block_after(&orchestration, "pub(crate) fn tick(");
    let settled = tick
        .find("settle_resumes(now_ms);")
        .expect("settled on the beat");
    let swept = tick
        .find("notify_stalled_workers(host, now_ms);")
        .expect("the stall sweep");
    assert!(settled < swept, "the sweep plans before the rows settle");

    let panes = shell_source("pane_runtime.rs");
    let prompt = super::support::block_after(&panes, "if report.prompt.is_some() {");
    assert!(
        prompt.contains("orchestration::pane_prompt_submitted(report.term);"),
        "the provider's prompt report no longer reaches a typed continuation:\n{prompt}"
    );

    let core = core_source("orchestration.rs");
    let plan = super::support::block_after(&core, "pub fn resume_plan(");
    for needed in [
        "Some(OnTransientError::Resume)",
        "worker.taken_over",
        "awaiting_reply(run, &worker.id)",
        "newest_wall(run, &dispatch.id).is_some_and(|wall| wall.stands(now_ms))",
        "Err(NotResumed::InFlight)",
        "RESUME_POLICY.attempts_max",
        "resume_may_have_typed(body)",
        "RESUME_POLICY.retry_after_ms",
    ] {
        assert!(
            plan.contains(needed),
            "the resume rule lost `{needed}`:\n{plan}"
        );
    }
    let begin = super::support::block_after(&core, "pub fn resume_begin(");
    assert!(
        begin.contains("resume_plan(run, &plan.worker, &plan.marker, now_ms)")
            && !begin.contains("deliver_receipt("),
        "the reservation plans apart from the beat, or delivers an unsettled row:\n{begin}"
    );
    let restart = super::support::block_after(&core, "pub fn window_restarted(");
    assert!(
        restart.contains("MessageKind::Resumed => RESUME_TYPING"),
        "a restart no longer reports a continuation it interrupted"
    );
}

/// The guide teaches the transient-error order in the words the ledger
/// uses, beside the wall's.
#[test]
fn the_orchestration_guide_teaches_the_transient_error_order() {
    let skill = super::support::ORCHESTRATION_GUIDE;
    for needed in [
        "handover-policy --on-transient-error resume",
        "`resumed` receipt",
        "`submitted`",
        "`not_submitted`",
        "`ceilingReached`",
        "`interrupted`",
        "at most three",
        "went_quiet",
    ] {
        assert!(
            skill.contains(needed),
            "the orchestration guide no longer teaches `{needed}`"
        );
    }
}

/// The guide teaches the classifier decline's ladder in the words the
/// ledger uses (t-6747): its news and its row, the order a coordinator
/// declares, the stop's own reason, and what never to do about a decline.
#[test]
fn the_orchestration_guide_teaches_the_classifier_decline_order() {
    let skill = super::support::ORCHESTRATION_GUIDE;
    for needed in [
        "`classifier_declined`",
        "`model_deviated`",
        "handover-policy --on-classifier-decline",
        "--reason classifier-decline`",
        "TWO witnesses",
        "15 times in 15",
        "nobody is handed the declined",
        "never paste a picture of the",
        "`smart.classifierFallback`",
        // t-7153: a pinned worker's CLI never switches by itself, a screen
        // alone is diagnostic news, the walk ends the worker only on the
        // decline it was planned for, and silence is not a yes.
        "summoned with `--model` is pinned",
        "`screenOnly: true`",
        "only on the decline it was planned",
        "is NOT a yes",
        // t-7153 round 3: a notice is a record's, and a switch is the
        // attempt's it was made in.
        "arrives once per record",
        "for the attempt it was",
    ] {
        assert!(
            skill.contains(needed),
            "the orchestration guide no longer teaches `{needed}`"
        );
    }
}

/// The mail pointer's hold at a pane standing at its wall (t-6560): the
/// pane's own record is read in ONE place, where the pass would type a fresh
/// line — after the running-turn road, after a held wall's own deadline — so
/// a held pane costs no read a beat, and the window it holds for is the one
/// wall table's. The real host reads the transcript's bounded tail, and the
/// table is asked before the file is opened.
///
/// A held wall's deadline gives way early to one thing (t-123972): the
/// number of the login the pane runs as, under the wall after its record —
/// asked of the gauge's cache, never of the transcript, and judged by the
/// one core reading. A pane pointed past its wall early that meets the same
/// wall again is held for its window; that memory sits beside the marks a
/// turn's start strikes out, and goes with the terminal.
#[test]
fn the_pointer_reads_a_panes_wall_once_where_it_would_type_a_fresh_line() {
    let orchestration = shell_source("orchestration.rs");
    let pass = super::support::block_after(&orchestration, "fn point_at_waiting_mail(");
    let at = |needle: &str| {
        pass.find(needle)
            .unwrap_or_else(|| panic!("the pointer pass lost `{needle}`:\n{pass}"))
    };
    let running = at("matches!(heard, Some(PaneTurn::Running { .. }))");
    let deadline = at("Some(Standing::Walled { until_ms, seen, .. })\n");
    let asked = at(".pane_wall(term, &agent)");
    assert!(
        running < deadline && deadline < asked,
        "the wall is read before the running road or a held wall's deadline:\n{pass}"
    );
    assert_eq!(
        pass.matches(".pane_wall(").count(),
        1,
        "the pass reads a pane's wall in more than one place"
    );
    assert!(
        pass.contains(".filter(|wall| wall.stands(now_ms))"),
        "the hold stopped asking whether the wall still stands"
    );
    // The held arm gives way to the gauge's number and to nothing else.
    let held = &pass[deadline..asked];
    let held = &held[..held.find("=>").expect("the held arm")];
    assert!(
        held.contains("if now_ms < until_ms")
            && held.contains("wall_lowered_by(host, &held.usage, term, seen, now_ms).is_none()"),
        "the held wall's deadline gives way to something other than the pane's own number:\n{held}"
    );
    assert!(
        pass.contains("let seen = early_lift_watch(term, &wall);")
            && pass.contains("walls_lowered_early()"),
        "the early lift is not remembered for the wall it lifted"
    );
    let lowered = super::support::block_after(&orchestration, "fn wall_lowered_by(");
    for needed in [
        "host.pane_login(term)?",
        "usage_headroom_of_account(usage, &agent, None, Some(&login))?",
        "zerocode_core::orchestration::wall_came_down(",
    ] {
        assert!(
            lowered.contains(needed),
            "the early lift lost `{needed}`:\n{lowered}"
        );
    }
    assert!(
        !lowered.contains("pane_wall(") && !lowered.contains("tail_lines("),
        "the gauge's question reads the pane's transcript:\n{lowered}"
    );
    let gone =
        super::support::block_after(&orchestration, "pub(crate) fn terminal_gone_with_archive(");
    assert!(
        gone.contains("walls_lowered_early()"),
        "a closed terminal leaves its early lift behind for the next pane of its number"
    );

    let tools = shell_source("agent_tools_runtime.rs");
    let host = super::support::block_after(
        &tools,
        "fn pane_wall(&self, term: TermId, agent: &str) -> Option<crate::quota_wall::PaneWall> {",
    );
    assert!(
        host.contains("transcript_path") && host.contains("quota_wall::pane_wall_for("),
        "the real host does not read the pane's own transcript:\n{host}"
    );
    let table = shell_source("quota_wall.rs");
    let road = super::support::block_after(&table, "pub(crate) fn pane_wall_for(");
    let table_first = road
        .find("reads_pane_walls(agent)")
        .expect("the road asks the marker table");
    let file_read = road
        .find("tail_lines(")
        .expect("the road reads the transcript's tail");
    assert!(
        table_first < file_read,
        "the transcript is opened before the table is asked:\n{road}"
    );
    let reader = super::support::block_after(&table, "pub(crate) fn pane_wall_in(");
    assert!(
        reader.contains("zerocode_core::orchestration::wall_stands_until("),
        "the hold's window left the one wall table:\n{reader}"
    );

    let core = core_source("orchestration.rs");
    let window = super::support::block_after(&core, "pub fn wall_stands_until(");
    assert!(
        window.contains("wall_window(observed_at_ms, resets_at_ms)"),
        "the pane's wall no longer reads the ledger row's window:\n{window}"
    );
}

/// Every Rust source under `dir` a build ships — test files and `tests/`
/// folders left out — as `(path, text)`, the path with `/` separators.
fn shipped_rust_sources(dir: &Path, into: &mut Vec<(String, String)>) {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|why| panic!("{}: {why}", dir.display()));
    for entry in entries {
        let path = entry.expect("a directory entry").path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        if path.is_dir() {
            if name != "tests" && name != "target" {
                shipped_rust_sources(&path, into);
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|why| panic!("{}: {why}", path.display()));
            into.push((path.to_string_lossy().replace('\\', "/"), text));
        }
    }
}

/// t-39771, the coordinator's conditions on a person's press at a quota wall
/// (m-39799). ① The marker a press stands on is the window's press's alone:
/// its source, its builder and its key are named in the core's definition and
/// in the press's own file, and in no other shipped source — no verb the CLI
/// plans, no beat, no hook and no worker endpoint can build one — and the two
/// commands that press are the main window's, called by the renderer only
/// after the person's yes. ③ A press hands over with the walk's own two verbs
/// from the builders the walk uses, and a retry is licensed, planned and
/// reserved before it types through the pointer's door; both stand in the
/// account switch's line without waiting inside it.
#[test]
fn a_persons_press_at_a_wall_is_the_main_windows_alone_and_walks_the_beats_verbs() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut sources = Vec::new();
    shipped_rust_sources(&crates, &mut sources);
    assert!(
        sources.len() > 100,
        "the walk read {} sources — it is not reading the workspace",
        sources.len()
    );
    let allowed = [
        "zerocode-core/src/orchestration.rs",
        "zerocode-shell/src/orchestration/wall_press.rs",
    ];
    let mut named = 0;
    for (path, text) in &sources {
        let code = super::support::strip_rust_comments(text);
        for name in ["PERSON_MARKER_SOURCE", "person_wall_marker", "\"person:"] {
            if !code.contains(name) {
                continue;
            }
            named += 1;
            assert!(
                allowed.iter().any(|one| path.ends_with(one)),
                "`{name}` is named in {path}: a person's marker is built by the window's press alone"
            );
        }
    }
    assert!(
        named >= 4,
        "the marker's names are gone from the core and the press"
    );
    let core = core_source("orchestration.rs");
    let planner = super::support::block_after(&core, "fn plan_inner(");
    for forbidden in [
        "TransientErrorMarker",
        "resume_begin(",
        "PERSON_MARKER_SOURCE",
    ] {
        assert!(
            !planner.contains(forbidden),
            "a verb the CLI plans reaches `{forbidden}`:\n{planner}"
        );
    }
    let built = super::support::block_after(&core, "fn person_marker_at(");
    assert!(
        built.contains("source: PERSON_MARKER_SOURCE.to_string()")
            && built.contains("person_wall_key(dispatch_id, &wall.wall)"),
        "the marker's key no longer names its attempt and its wall:\n{built}"
    );
    let plan = super::support::block_after(&core, "pub fn resume_plan(");
    assert!(
        plan.contains("person_wall_key(&dispatch.id, &wall.wall) != marker.key"),
        "a press is honoured for a wall the attempt does not stand at now:\n{plan}"
    );

    let orchestration = shell_source("orchestration.rs");
    let tick = super::support::block_after(&orchestration, "pub(crate) fn tick(");
    assert!(
        !tick.contains("wall_press") && !tick.contains("quota_wall_retry"),
        "the beat reaches a person's press:\n{tick}"
    );
    for (path, text) in &sources {
        if text.contains("wall_press::") {
            assert!(
                path.ends_with("zerocode-shell/src/cmd/board.rs"),
                "a person's press is reached from {path}, not from the window's two commands"
            );
        }
    }
    let board = shell_source("cmd/board.rs");
    for door in [
        "pub(crate) async fn quota_wall_retry(",
        "pub(crate) async fn quota_wall_handover(",
    ] {
        let body = super::support::block_after(&board, door);
        let main_only = body
            .find("crate::from_the_main_webview(&webview)?")
            .unwrap_or_else(|| panic!("`{door}` is open beyond the main window:\n{body}"));
        let pressed = body.find("wall_press::").expect("the press");
        assert!(
            main_only < pressed && body.contains("spawn_blocking"),
            "`{door}` presses before it proves the main window, or on the main thread:\n{body}"
        );
    }

    let press = shell_source("orchestration/wall_press.rs");
    let retry = super::support::block_after(&press, "pub(crate) fn retry(");
    let at = |needle: &str| {
        retry
            .find(needle)
            .unwrap_or_else(|| panic!("the retry lost `{needle}`:\n{retry}"))
    };
    let chip = at("standing_chip(run_id, worker_id, now_ms)?");
    let licensed = at("composer_at_rest(host, term, heard)");
    let planned = at("resume_plan(walled, worker_id, &marker, now_ms)");
    let lined = at("crate::account_switch::unless_switching(");
    let reserved = at(".resume_begin(plan.clone(), now_ms)");
    let typed = at("host.point(term, WALL_RETRY_LINE, true)");
    assert!(
        chip < licensed
            && licensed < planned
            && planned < lined
            && lined < reserved
            && reserved < typed,
        "the retry types before it is read again, licensed, planned or reserved:\n{retry}"
    );
    for forbidden in [".send(", ".paste(", "type_prompt_at_term("] {
        assert!(
            !retry.contains(forbidden),
            "the retry types around the pointer's guarded door: `{forbidden}`"
        );
    }
    let hand = super::support::block_after(&press, "pub(crate) fn hand_over(");
    let at = |needle: &str| {
        hand.find(needle)
            .unwrap_or_else(|| panic!("the handover lost `{needle}`:\n{hand}"))
    };
    let chip = at("standing_chip(run_id, worker_id, now_ms)?");
    let quiet = at("host.quiet_since(term, worker.started_ms, now_ms)");
    let recapped = at(".predecessor_tail(&plan)");
    let lined = at("crate::account_switch::unless_switching(");
    let stopped = at("handover_stop_argv(&plan.worker, plan.cause.reason(), &plan.dispatch)");
    let started = at("handover_start_argv(&plan.to, &plan.task, &plan.dispatch, brief)");
    assert!(
        chip < quiet
            && quiet < recapped
            && recapped < lined
            && lined < stopped
            && stopped < started,
        "the handover acts before it reads the chip and the pane again:\n{hand}"
    );
    assert!(
        !hand.contains("wip_commit: true") && !hand.contains(".handover_begin("),
        "a press commits the worker's tree, or reserves the standing order's receipt:\n{hand}"
    );
    let switch = shell_source("account_switch.rs");
    let line = super::support::block_after(&switch, "pub(crate) fn unless_switching<");
    assert!(
        line.contains("hold_unless_busy(&SWITCH_LINE)") && !line.contains(".lock()"),
        "a press waits inside an account switch:\n{line}"
    );

    let window = super::support::window_source();
    let pressing = super::support::block_after(window, "async function pressQuotaWall(");
    let asked = pressing
        .find("await askConfirm(")
        .expect("the press asks the person first");
    let answered = pressing
        .find("if (said !== true) return;")
        .expect("a press without a yes does nothing");
    let invoked = pressing
        .find("invoke(")
        .expect("the press reaches the window");
    assert!(
        asked < answered && answered < invoked,
        "the renderer presses before the person said yes:\n{pressing}"
    );
    for command in ["\"quota_wall_retry\"", "\"quota_wall_handover\""] {
        assert_eq!(
            window.matches(command).count(),
            1,
            "{command} is invoked from more than the one press"
        );
        assert!(pressing.contains(command), "the press lost {command}");
    }
}

/// The serde code of one variant line of a `rename_all = "snake_case"` enum:
/// `    WallLifted { worker: String },` reads `wall_lifted`. Fields, doc
/// comments and attributes sit deeper or start with a mark, and read nothing.
fn variant_code(line: &str) -> Option<String> {
    let name: String = line
        .strip_prefix("    ")?
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect();
    if !name.starts_with(|first: char| first.is_ascii_uppercase()) {
        return None;
    }
    let mut code = String::new();
    for (at, letter) in name.chars().enumerate() {
        if letter.is_ascii_uppercase() {
            if at > 0 {
                code.push('_');
            }
            code.push(letter.to_ascii_lowercase());
        } else {
            code.push(letter);
        }
    }
    Some(code)
}

/// The catalog keys and Korean fallbacks one row of a window table asks for:
/// every `t("key", "korean"` in it.
fn asked_words(row: &str) -> Vec<(&str, &str)> {
    row.match_indices("t(\"")
        .filter_map(|(at, _)| {
            let rest = &row[at + 3..];
            let (key, rest) = rest.split_once('"')?;
            let rest = rest.strip_prefix(", \"")?;
            let (korean, _) = rest.split_once('"')?;
            Some((key, korean))
        })
        .collect()
}

/// t-47935: every reason a press at a quota wall can meet reaches the person
/// in their own language. A reason is a code, never a sentence: the ledger's
/// (`WallRefusal`, read off its rows) and the window's own (`WindowRefusal`,
/// the press), each serialized as `code` by its variant's name in snake case.
/// The board turns a code into words through ONE table, and this reads the
/// codes out of the two enums, so a reason learned tomorrow is a red here and
/// not an English sentence — or a raw code — on somebody's screen. Every row
/// asks a catalog key with its Korean at the call site, and the other four
/// languages carry that key. The board shows a refusal only through that
/// table, the strip's and the press's alike.
#[test]
fn every_reason_a_press_at_a_wall_can_meet_has_words_in_all_five_languages() {
    let core = core_source("orchestration.rs");
    let press = shell_source("orchestration/wall_press.rs");
    let mut codes: Vec<String> = Vec::new();
    for (source, opened) in [
        (&core, "pub enum WallRefusal {"),
        (&press, "pub(crate) enum WindowRefusal {"),
    ] {
        let at = source
            .find(opened)
            .unwrap_or_else(|| panic!("`{opened}` is gone — a refusal is a sentence again"));
        let derived = source[..at]
            .rsplit_once("#[derive(")
            .map_or("", |(_, tail)| tail);
        assert!(
            derived.contains("#[serde(tag = \"code\", rename_all = \"snake_case\")]"),
            "`{opened}` no longer serializes its variant as `code` in snake case:\n{derived}"
        );
        let block = super::support::block_after(source, opened);
        let read: Vec<String> = block.lines().filter_map(variant_code).collect();
        assert!(
            read.len() >= 10,
            "only {} codes were read out of `{opened}` — the scan broke:\n{block}",
            read.len()
        );
        codes.extend(read);
    }

    let window = super::support::window_source();
    let table = super::support::block_after(window, "const QUOTA_WALL_REFUSALS = {");
    let mut rows: Vec<(String, String)> = Vec::new();
    for line in table.lines().skip(1) {
        let opens = line
            .strip_prefix("  ")
            .filter(|rest| rest.starts_with(|first: char| first.is_ascii_lowercase()))
            .and_then(|rest| rest.split_once(": (said) =>"));
        match (opens, rows.last_mut()) {
            (Some((code, _)), _) => rows.push((code.to_string(), line.to_string())),
            (None, Some((_, row))) => {
                row.push('\n');
                row.push_str(line);
            }
            (None, None) => {}
        }
    }
    fn catalog<'a>(window: &'a str, language: &str) -> &'a str {
        super::support::catalog_block(window, language)
    }
    let mut wordless: Vec<String> = Vec::new();
    for code in &codes {
        let Some((_, row)) = rows.iter().find(|(named, _)| named == code) else {
            wordless.push(format!("{code}: no row in QUOTA_WALL_REFUSALS"));
            continue;
        };
        let asked = asked_words(row);
        if asked.is_empty() {
            wordless.push(format!("{code}: the row asks no catalog key"));
        }
        for (key, korean) in asked {
            if korean.trim().is_empty() {
                wordless.push(format!("{code}: `{key}` has no Korean at its call site"));
            }
            for language in ["en", "ja", "zh", "es"] {
                if !catalog(window, language).contains(&format!("\"{key}\":")) {
                    wordless.push(format!(
                        "{code}: `{key}` is not in the `{language}` catalog"
                    ));
                }
            }
        }
    }
    for (code, _) in &rows {
        if !codes.contains(code) {
            wordless.push(format!("{code}: a row for a code no enum names"));
        }
    }
    assert!(
        wordless.is_empty(),
        "a refusal would reach the screen as a sentence or a raw code:\n  {}",
        wordless.join("\n  ")
    );

    let words = super::support::block_after(window, "function quotaWallRefusalWords(");
    assert!(
        words.contains("Object.prototype.hasOwnProperty.call(QUOTA_WALL_REFUSALS, ")
            && words.contains("t(\"quotaWall.why.unknown\", "),
        "a code the table does not know is not said as unknown:\n{words}"
    );
    let strip = super::support::block_after(window, "function paintDeskWall(");
    for needed in [
        "quotaWallRefusalWords(chip.retry_refusal)",
        "quotaWallRefusalWords(chip.hand_over_refusal)",
    ] {
        assert!(
            strip.contains(needed),
            "the strip lost `{needed}`:\n{strip}"
        );
    }
    let pressing = super::support::block_after(window, "async function pressQuotaWall(");
    assert!(
        pressing.contains("quotaWallRefusalWords(error)") && !pressing.contains("String(error)"),
        "a refused press shows what came back as it came:\n{pressing}"
    );
}

/// zo's source, from the workspace beside this one — read, never changed.
fn zo_source(path: &str) -> String {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zo-ide/crates");
    std::fs::read_to_string(src.join(path)).unwrap_or_else(|why| panic!("{path}: {why}"))
}

/// The text of the Rust string literal that follows `declared` in `source`,
/// as the compiler reads it: a `\` before a line break drops the break and
/// the leading space after it, and `\"` is a quote.
fn literal_after(source: &str, declared: &str) -> String {
    let start = source
        .find(declared)
        .unwrap_or_else(|| panic!("`{declared}` is gone"));
    let rest = &source[start + declared.len()..];
    let open = rest.find('"').expect("the literal opens") + 1;
    let mut text = String::new();
    let mut chars = rest[open..].chars().peekable();
    while let Some(one) = chars.next() {
        match one {
            '"' => return text,
            '\\' => match chars.next() {
                Some('\n') => {
                    while chars.peek().is_some_and(|next| next.is_whitespace()) {
                        chars.next();
                    }
                }
                Some(escaped) => text.push(escaped),
                None => break,
            },
            other => text.push(other),
        }
    }
    panic!("`{declared}`'s literal never closes")
}

/// t-57445: the window's zo decline row holds the mail pointer on how zo's two
/// recorded decline notices BEGIN, copied into `ZO_DECLINE_NOTICES` because the
/// window links no zo crate. A notice zo rewords would leave the row reading
/// nothing and the pointer retyping into a declined pane again — so the two
/// beginnings are held against zo's own constants, read from its source.
#[test]
fn the_zo_decline_row_starts_where_zos_own_recorded_notices_start() {
    let table = shell_source("quota_wall.rs");
    let opens = "const ZO_DECLINE_NOTICES: &[&str] = &[";
    let notices = &table[table.find(opens).expect("the zo decline row's notices")..];
    let notices = &notices[..notices.find("\n];").expect("the notices close")];
    let starts: Vec<&str> = notices
        .lines()
        .filter_map(|line| line.trim().strip_prefix('"')?.strip_suffix("\","))
        .collect();
    let surfaced = literal_after(
        &zo_source("runtime/src/conversation/fallback.rs"),
        "const REFUSAL_SURFACED_NOTICE: &str =",
    );
    let standing = literal_after(
        &zo_source("core-types/src/retry_signal.rs"),
        "pub const REFUSAL_STANDING_NOTICE: &str =",
    );
    assert_eq!(starts.len(), 2, "the row lost a notice:\n{notices}");
    for (start, notice, name) in [
        (starts[0], &surfaced, "REFUSAL_SURFACED_NOTICE"),
        (starts[1], &standing, "REFUSAL_STANDING_NOTICE"),
    ] {
        assert!(
            !start.is_empty() && notice.starts_with(start),
            "zo's {name} no longer begins with the row's words `{start}`:\n{notice}"
        );
    }
}

/// t-69010: the zo row of what a declared `--on-transient-error resume` types
/// on reads two of zo's own words in a failed turn's error. Both are held
/// against zo's source, read only: the stalled-stream error type, and the
/// sentence its retries end with.
#[test]
fn the_zo_transient_turn_errors_are_words_zo_still_writes() {
    let table = shell_source("quota_wall.rs");
    let errors = zo_source("api/src/error.rs");
    assert!(
        table.contains(
            "const ZO_TRANSIENT_TURN_ERRORS: &[&str] = &[\"stream_startup_no_progress\", \"api failed after \"];"
        ),
        "the zo transient row changed its words"
    );
    assert!(
        errors.contains("error_type: Some(\"stream_startup_no_progress\".to_string())"),
        "zo no longer names a stalled stream `stream_startup_no_progress`"
    );
    assert!(
        errors.contains("\"api failed after {attempts} attempts: {last_error}\""),
        "zo no longer ends its retries with `api failed after N attempts: …`"
    );
    // And the three it says about an Antigravity account that is refused, as
    // the core reads them (`turn_was_refused`).
    let ledger = core_source("orchestration.rs");
    let said = zo_source("api/src/providers/antigravity.rs");
    for word in [
        "TOS_VIOLATION",
        "requires sign-in",
        "Check the selected account and model",
    ] {
        assert!(
            said.contains(word) && ledger.contains(&format!("\"{word}\",")),
            "zo and the ledger no longer share `{word}`"
        );
    }
    // And the two it says about a login that is gone or was never there.
    for (word, sentence) in [
        ("auth error", "\"auth error: {message}\""),
        ("credentials", "\"missing {provider} credentials"),
    ] {
        assert!(
            errors.contains(sentence) && ledger.contains(&format!("\"{word}\",")),
            "zo and the ledger no longer share `{word}`"
        );
    }
    // A pane that holds an older key is no refusal: a new worker holds the
    // new one, so zo's sentence for it carries none of the ledger's words.
    assert!(errors.contains("Restart zo with the saved connection's key."));
}

/// t-69010: 「다시 띄우기」 is a person's press like the wall's two — one
/// window command, main window only, off the main thread; the road reads the
/// pane and the ledger again, plans on the press's own marker, reserves the
/// receipt and only then types through the pointer's guarded door; and the
/// renderer asks the person before it calls the command, from one place.
#[test]
fn the_failed_turn_press_asks_first_and_walks_the_retrys_guarded_road() {
    let board = shell_source("cmd/board.rs");
    let door = super::support::block_after(&board, "pub(crate) async fn turn_failed_retry(");
    let main_only = door
        .find("crate::from_the_main_webview(&webview)?")
        .expect("the press proves the main window");
    let pressed = door
        .find("wall_press::retry_failed_turn(")
        .expect("the press");
    assert!(
        main_only < pressed && door.contains("spawn_blocking"),
        "the failed-turn press is open beyond the main window or runs on its thread:\n{door}"
    );

    let press = shell_source("orchestration/wall_press.rs");
    let road = super::support::block_after(&press, "pub(crate) fn retry_failed_turn(");
    let at = |needle: &str| {
        road.find(needle)
            .unwrap_or_else(|| panic!("the failed-turn press lost `{needle}`:\n{road}"))
    };
    let licensed = at("composer_at_rest(host, term, heard)");
    let marked = at("person_turn_marker_at(dispatch, letter)");
    let planned = at("resume_plan(failed, worker_id, &marker, now_ms)");
    let lined = at("crate::account_switch::unless_switching(");
    let reserved = at(".resume_begin(plan.clone(), now_ms)");
    let typed = at("host.point(term, RESUME_LINE, true)");
    assert!(
        licensed < marked
            && marked < planned
            && planned < lined
            && lined < reserved
            && reserved < typed,
        "the failed-turn press types before it is licensed, planned or reserved:\n{road}"
    );
    for forbidden in [".send(", ".paste(", "type_prompt_at_term("] {
        assert!(
            !road.contains(forbidden),
            "the failed-turn press types around the pointer's guarded door: `{forbidden}`"
        );
    }

    let window = super::support::window_source();
    let pressing = super::support::block_after(window, "async function pressTurnFailed(");
    let asked = pressing
        .find("await askConfirm(")
        .expect("the press asks first");
    let answered = pressing
        .find("if (said !== true) return;")
        .expect("a press without a yes does nothing");
    let invoked = pressing
        .find("invoke(\"turn_failed_retry\"")
        .expect("the command");
    // The press names the failure the confirm showed (the review R2, P2-10).
    assert!(
        pressing.contains("dispatch: failed.dispatch, letter: failed.letter"),
        "the press does not name the failure the person was shown:\n{pressing}"
    );
    assert!(
        asked < answered && answered < invoked,
        "the renderer presses before the person said yes:\n{pressing}"
    );
    assert_eq!(
        window.matches("\"turn_failed_retry\"").count(),
        1,
        "turn_failed_retry is invoked from more than the one press"
    );
}
