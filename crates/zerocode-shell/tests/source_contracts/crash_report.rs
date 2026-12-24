use std::path::Path;

#[test]
fn crash_report_has_bounded_memory_and_a_boot_door() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for name in [
        "crash.rs",
        "crumbs.rs",
        "hang_watchdog.rs",
        "hang_sample.rs",
    ] {
        assert!(src.join(name).is_file(), "missing {name}");
        for registry in [
            src.join("main_unit_tests.rs"),
            src.join("../tests/source_contracts/support.rs"),
        ] {
            assert!(
                std::fs::read_to_string(registry).unwrap().contains(name),
                "unregistered {name}"
            );
        }
    }
    let session = std::fs::read_to_string(src.join("cmd/session.rs")).unwrap();
    assert!(session.contains("last_crash:"));
    let crumbs = std::fs::read_to_string(src.join("crumbs.rs")).unwrap();
    let shipped = crumbs.split("#[cfg(test)]").next().unwrap();
    assert!(!shipped.contains("Mutex"));
    assert!(!shipped.contains("std::fs"));
    assert!(!shipped.contains("unsafe"));
}

#[test]
fn crash_report_preserves_the_boot_pin_and_uses_existing_panic_and_resume_roads() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let session = std::fs::read_to_string(src.join("cmd/session.rs")).unwrap();
    assert!(session.contains("onboarding: stored_onboarding(state.config_root()),\n        last_crash: crash::consume(state.local_data_root()),"));
    let runtime = std::fs::read_to_string(src.join("system_runtime.rs")).unwrap();
    // The panic hook writes the report through `crash::record` and names the
    // kind itself — on one line or, since the origin travels too (t-3014),
    // across rustfmt's several.
    let hook = super::support::block_after(&runtime, "pub(super) fn record_panic(");
    assert!(
        hook.contains("crash::record(")
            && hook.contains("crash::Kind::Panic")
            && hook.contains("crash::Origin {"),
        "the panic hook no longer writes the report through crash::record"
    );
    let main = std::fs::read_to_string(src.join("main.rs")).unwrap();
    assert!(main.contains("hang_watchdog::Monitor::new()"));
    assert!(main.contains("watchdog.resumed()"));
    let watchdog = std::fs::read_to_string(src.join("hang_watchdog.rs")).unwrap();
    assert!(watchdog.contains("run_on_main_thread"));
    assert!(!watchdog.contains("thread::spawn"));
    // t-6388: every beat carries what the observer itself went through — the
    // nap's real wall length from the resume loop, and whether any screen was
    // awake. A beat built from the asked-for cadence instead would let the
    // stopped time of a lid-closed DarkWake back in as a hung main thread.
    assert!(
        main.contains("watchdog.tick(&resume_app, wall_delta)"),
        "the resume loop no longer hands the watchdog its nap's real length"
    );
    let beat = super::support::block_after(&watchdog, "let beat = Beat {");
    assert!(
        beat.contains("nap: u64::try_from(nap.as_millis())")
            && beat.contains("seen: screens_awake()"),
        "the watchdog's beat no longer carries its own nap and the screens:\n{beat}"
    );
    // t-110411: the beat also carries whether the main thread waits where the
    // person holds it — in a menu's own event loop — and the main run loop is
    // asked for that only on a beat that finds the ping unanswered. No unit
    // test passes through `tick()`, so a beat built with `held: false` would
    // file every menu held open as a hang again and nothing else would say so.
    assert!(
        beat.contains("held: main_loop.as_ref().is_some_and(MainLoop::holds)"),
        "the watchdog's beat no longer carries whether the main thread is held:\n{beat}"
    );
    // t-113326: the beat says whether the window is on its way out, and the
    // way out says so at the moment a road out is named — where the main
    // thread begins to wait on purpose. No unit test passes through `tick()`
    // or a real exit, so both ends are held here.
    assert!(
        beat.contains("leaving: LEAVING.load(Relaxed)"),
        "the watchdog's beat no longer carries whether the window is on its way out:\n{beat}"
    );
    let exit = std::fs::read_to_string(src.join("exit_runtime.rs")).unwrap();
    assert!(
        super::support::block_after(&exit, "pub(crate) fn begin(road: ExitRoad) -> ExitRoad {")
            .contains("crate::hang_watchdog::on_the_way_out();"),
        "naming a road out no longer tells the hang watch the window is on its way out"
    );
    assert!(
        watchdog.contains(
            "let unanswered = self.watch.pending.is_some() && self.answer.peek().is_none();"
        ) && watchdog.contains("let main_loop = unanswered.then(main_loop_now).flatten();"),
        "the watchdog no longer asks the main run loop only of a ping left unanswered"
    );
    // t-112301: what the watch finds of a hold reaches the log from `tick()`
    // alone, and no unit test passes through `tick()`. Each of its three
    // lines is held to the field of the tick it is written from.
    for (found, line) in [
        (
            "if let Some(ms) = tick.held {",
            "\"main queue held: {ms}ms main_scope={scope}\"",
        ),
        (
            "if let Some(ms) = tick.held_ended {",
            "\"main queue held ended: {ms}ms\"",
        ),
        (
            "if let Some(Voided { ms, why }) = tick.held_voided {",
            "\"main queue held withdrawn: {ms}ms {why}\"",
        ),
    ] {
        assert!(
            super::support::block_after(&watchdog, found).contains(line),
            "the watchdog no longer writes `{line}` from `{found}`"
        );
    }
    // Where no run loop is asked, a hang says nothing of one. Nothing on a
    // Mac runs the other platforms' side, so its text is held here.
    assert!(
        watchdog.contains(
            "#[cfg(not(target_os = \"macos\"))]\nfn main_loop_now() -> Option<MainLoop> {\n    None\n}"
        ),
        "the watchdog says something of a run loop where it asks none"
    );
    let crash = std::fs::read_to_string(src.join("crash.rs")).unwrap();
    assert_eq!(crash.matches("pub(crate) struct Limits").count(), 1);
    let environment = super::support::block_after(&crash, "fn environment()");
    for key in ["token", "cookie", "email", "env::vars", "home_dir"] {
        assert!(!environment.contains(key));
    }
    assert!(crash.contains("durable_file::replace_bytes"));
}

#[test]
fn every_plain_sync_tauri_command_has_a_scoped_breadcrumb() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut count = 0;
    for directory in [&src, &src.join("cmd")] {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|ext| ext != "rs")
                || path
                    .file_name()
                    .is_some_and(|name| name == "main_unit_tests.rs")
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let shipped = text.split("#[cfg(test)]").next().unwrap();
            for rest in shipped.split("\n#[tauri::command]\n").skip(1) {
                let signature = rest.split('{').next().unwrap();
                if signature.contains("async fn") {
                    continue;
                }
                let body = rest.split_once('{').unwrap().1;
                assert!(
                    body.trim_start()
                        .starts_with("let _crumb = crate::crumbs::Command::enter("),
                    "unmeasured sync command in {}",
                    path.display()
                );
                count += 1;
            }
        }
    }
    assert!(count > 0);
}

/// t-3014 §2.4 — the crash that becomes a task walks the ledger's one
/// door: `task-create` argv presented from a seated leader, the way the
/// standing-order beat presents `worker-start`. No second ledger API grows
/// beside it, the body is built from the report's named fields alone, the
/// boot site arms the sweep AFTER the sheet's incident is consumed, and the
/// sweep rides the beat that already exists.
#[test]
fn the_crash_task_walks_the_task_create_argv_road_and_no_second_ledger_api_exists() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let read = |name: &str| std::fs::read_to_string(src.join(name)).unwrap();
    let orchestration = read("orchestration.rs");
    let road = super::support::block_after(&orchestration, "pub(crate) fn file_crash_task(");
    for needed in [
        "crash::pending_triage(",
        "file_task_through_seat(host, overrides, &pending.argv, now_ms)",
        "crash::note_triaged(",
    ] {
        assert!(road.contains(needed), "the crash task road lost `{needed}`");
    }
    // The seat road itself (one function, shared with the QA road): the
    // newest seated coordinator this window can sign for, the argv door. Who
    // can be presented is one helper's answer — the same one the gate's stop
    // asks (t-26583) — and it presents the pane's own capability.
    let seat = super::support::block_after(&orchestration, "pub(crate) fn file_task_through_seat(");
    for needed in ["presentable_seat(", "run(\n"] {
        assert!(seat.contains(needed), "the seat road lost `{needed}`");
    }
    let presentable = super::support::block_after(&orchestration, "fn presentable_seat(");
    assert!(
        presentable.contains("crate::agent_teams::current_pane_capability("),
        "the seat helper stopped presenting the pane's own capability"
    );
    assert!(
        !road.contains("create_task(") && !road.contains("actor.plan("),
        "the crash task reaches the ledger without the argv road"
    );
    let seat = super::support::block_after(&orchestration, "pub(crate) fn file_task_through_seat(");
    assert!(
        seat.contains("presentable_seat(") && seat.contains("run(\n"),
        "the shared filing road must present the seat through the argv door"
    );
    assert!(!seat.contains("create_task(") && !seat.contains("actor.plan("));
    let crash = read("crash.rs");
    let argv = super::support::block_after(&crash, "pub(crate) fn task_argv(");
    for word in ["\"task-create\"", "\"--retry-request\"", "\"--spec\""] {
        assert!(argv.contains(word), "the crash task argv lost {word}");
    }
    let body = super::support::block_after(&crash, "fn task_body(");
    for forbidden in [
        "env::var",
        "std::fs",
        "window-errors",
        "log_tail",
        "read_to_string",
        "open_plain_file",
    ] {
        assert!(
            !body.contains(forbidden),
            "the task body reads `{forbidden}` instead of the report's named fields"
        );
    }
    // No second ledger API: the shipped shell never calls core's create_task.
    for (name, text) in super::support::BACKEND_PARTS {
        let shipped = text.split("#[cfg(test)]").next().unwrap();
        assert!(
            !shipped.contains(".create_task("),
            "{name} reaches the ledger without the argv road"
        );
    }
    let session = read("cmd/session.rs");
    let consumed = session
        .find("last_crash: crash::consume(state.local_data_root()),")
        .expect("the boot door");
    let armed = session
        .find("crash_triage::arm(")
        .expect("the boot site no longer arms the crash triage");
    assert!(
        consumed < armed,
        "the sweep is armed before the incident is consumed"
    );
    let triage = read("crash_triage.rs");
    for needed in [
        "orchestration::file_crash_task(",
        "\"crash:triaged\"",
        "tell(app, &ROAD, &said, line.as_deref())",
    ] {
        assert!(triage.contains(needed), "crash_triage.rs lost `{needed}`");
    }
    // The line and the event are said by the three seat roads' one teller.
    let seat_roads = read("seat_triage.rs");
    let tell = super::support::block_after(&seat_roads, "pub(crate) fn tell(");
    for needed in ["crate::note_window_event(", "emit_to(", "road.event"] {
        assert!(tell.contains(needed), "seat_triage::tell lost `{needed}`");
    }
    let tools = read("agent_tools_runtime.rs");
    let beat = super::support::block_after(&tools, "pub(super) fn beat_standing_orders(");
    assert!(
        beat.contains("crash_triage::sweep("),
        "the crash triage no longer rides the standing-order beat"
    );
}

/// The sheet's line is one element, spoken through t() in five catalogs,
/// filled by the `crash:triaged` event, and carries no native title attribute.
#[test]
fn the_crash_sheet_names_the_filed_task_through_the_catalog() {
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui");
    let html = std::fs::read_to_string(ui.join("index.html")).unwrap();
    let sheet = html
        .split("id=\"crash-sheet\"")
        .nth(1)
        .and_then(|rest| rest.split("</section>").next())
        .expect("the crash sheet");
    assert!(sheet.contains("id=\"crash-filed\""));
    assert!(
        !sheet.contains(" title="),
        "a native title attribute on the crash sheet"
    );
    let shell = std::fs::read_to_string(ui.join("shell.js")).unwrap();
    assert!(shell.contains("listen(\"crash:triaged\""));
    assert!(shell.contains("t(\"crash.filed\""));
    let catalog = super::support::I18N_CATALOGS;
    assert_eq!(
        catalog.matches("\"crash.filed\":").count(),
        5,
        "crash.filed is not in all five catalogs"
    );
}

#[test]
fn board_ledger_reads_do_not_wait_for_the_authority_on_the_main_thread() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let board = std::fs::read_to_string(src.join("cmd/board.rs")).unwrap();
    let command = super::support::block_after(&board, "pub(crate) fn ledger_agents(");
    assert!(
        command.contains("board_ledger_snapshot()"),
        "ledger_agents still waits for actor.view on the main thread"
    );
    let pane = super::support::block_after(&board, "pub(crate) fn pane_agents(");
    assert!(pane.contains("ledger_states_by_term()"));
    // The sidebar's coordinator seats ride every ledger beat beside `ledger_agents` (t-45938).
    let seats = super::support::block_after(&board, "pub(crate) fn coordinator_seats(");
    assert!(
        seats.contains("board_ledger_snapshot()"),
        "coordinator_seats still waits for actor.view on the main thread"
    );
    let orchestration = std::fs::read_to_string(src.join("orchestration.rs")).unwrap();
    let states =
        super::support::block_after(&orchestration, "pub(crate) fn ledger_states_by_term()");
    assert!(states.contains("board_ledger_snapshot()"));
    let snapshot =
        super::support::block_after(&orchestration, "pub(crate) fn board_ledger_snapshot()");
    for forbidden in [
        "actor.view",
        "cached_ledger(",
        "with_ledger_seats",
        "WorkflowStore",
        "std::fs",
    ] {
        assert!(!snapshot.contains(forbidden));
    }
    for body in [command, pane, seats] {
        for forbidden in [
            "with_ledger_seats",
            "WorkflowStore",
            "actor.view",
            "cached_ledger(",
        ] {
            assert!(
                !body.contains(forbidden),
                "main-thread ledger read: {forbidden}"
            );
        }
    }
    let runtime = std::fs::read_to_string(src.join("agent_tools_runtime.rs")).unwrap();
    let beat = super::support::block_after(&runtime, "pub(super) fn beat_standing_orders(");
    assert!(beat.contains("StandingBeat::enter()"));
    assert!(beat.find("StandingBeat::enter()").unwrap() < beat.find("spawn_blocking").unwrap());
    assert!(beat.contains("refresh_board_ledger()"));
}

/// t-67102: a plain sync command runs on the main thread, and a settings read
/// there waits on the repository's one lock, which every settings commit holds
/// through its fsync — `board_inbox` (then `waiting_on_me`) stood 20 255 ms behind one on
/// 2026-10-21 while a build saturated the disk. Such a command reads the
/// snapshot every load and every commit leave in memory.
#[test]
fn no_plain_sync_tauri_command_reads_the_settings_repository() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut count = 0;
    for directory in [&src, &src.join("cmd")] {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|ext| ext != "rs")
                || path
                    .file_name()
                    .is_some_and(|name| name == "main_unit_tests.rs")
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let shipped = text.split("#[cfg(test)]").next().unwrap();
            for rest in shipped.split("\n#[tauri::command]\n").skip(1) {
                if rest.split('{').next().unwrap().contains("async fn") {
                    continue;
                }
                let command = super::support::block_after(rest, "fn ");
                for road in [
                    "load_settings",
                    "read_json",
                    "write_json",
                    "mutate_json",
                    "mutate_settings",
                ] {
                    assert!(
                        !command.contains(road),
                        "a main-thread command in {} reads the settings repository \
                         (`{road}`):\n{command}",
                        path.display()
                    );
                }
                count += 1;
            }
        }
    }
    assert!(count > 0);
    let waiting = std::fs::read_to_string(src.join("cmd/waiting.rs")).unwrap();
    let finish = super::support::block_after(&waiting, "fn finish_mode(");
    assert!(
        finish.contains("remembered_settings(") && !finish.contains("load_settings"),
        "the waiting list reads the finish setting from the disk again"
    );
    let runtime = std::fs::read_to_string(src.join("settings_runtime.rs")).unwrap();
    // `load_settings` hands its read to `load_settings_asking` (t-70039), which
    // is where the disk is read.
    for door in [
        "pub(super) fn load_settings_asking(",
        "pub(super) fn load_settings_resilient(",
        "pub(super) fn mutate_settings(",
    ] {
        assert!(
            super::support::block_after(&runtime, door).contains("remember("),
            "`{door}` no longer leaves its snapshot for the main thread"
        );
    }
}

/// t-67102: the hang line names the disk work the main thread stands in, so
/// the next stall is read off the log instead of traced from a command name.
#[test]
fn hang_evidence_names_the_disk_work_the_main_thread_stands_in() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let watchdog = std::fs::read_to_string(src.join("hang_watchdog.rs")).unwrap();
    assert!(watchdog.contains("crate::crumbs::main_io()"));
    assert!(watchdog.contains("\"hang io: {io}\""));
    // And how loaded the Mac was: a stack alone cannot say whether the window
    // or the machine stood.
    assert!(watchdog.contains("crate::chromium_browser::machine()"));
    assert!(watchdog.contains("\"hang machine: {machine}\""));
    let runtime = std::fs::read_to_string(src.join("settings_runtime.rs")).unwrap();
    for door in [
        "pub(super) fn load_settings_asking(",
        "pub(super) fn legacy_migration_completed(",
        "pub(super) fn mutate_settings(",
    ] {
        assert!(
            super::support::block_after(&runtime, door).contains("crumbs::MainIo::enter("),
            "`{door}` no longer names its disk work to the hang watchdog"
        );
    }
}

#[test]
fn hang_evidence_names_the_observed_main_scope_and_samples_that_thread() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let watchdog = std::fs::read_to_string(src.join("hang_watchdog.rs")).unwrap();
    assert!(watchdog.contains("crate::crumbs::main_scope()"));
    assert!(watchdog.contains("if answered.is_none()"));
    assert!(watchdog.contains("sample_main_thread("));
    // The sample's frames are crumbs of one kind, which the watchdog names by the
    // sampler's own constant: the crash task leaves that kind out of its `crumbs:`
    // because the frames are its `frames:` already (t-20972).
    assert!(watchdog.contains("crate::hang_sample::SAMPLE_CRUMB"));
    let sampler = std::fs::read_to_string(src.join("hang_sample.rs")).unwrap();
    assert!(sampler.contains("const SAMPLE_CRUMB: &str = \"main_sample_after_detection\";"));
    // While the main thread is stopped nothing may take a lock it could be
    // holding, or the watch waits for a thread that waits to be resumed.
    let stopped = sampler
        .split_once("thread_suspend(thread.port)")
        .and_then(|(_, after)| after.split_once("thread_resume(thread.port)"))
        .expect("the stop and the release of the looked-at thread")
        .0;
    for locks in [
        "format!", "Vec", "vec!", "String", ".push(", "dladdr", "record(", "lock(", "unwrap(",
        "expect(",
    ] {
        assert!(
            !stopped.contains(locks),
            "`{locks}` can wait on the thread that is stopped"
        );
    }
    assert!(!sampler.contains("thread::spawn"));
    assert!(!watchdog.contains("Backtrace::"));
    assert!(!watchdog.contains("thread::spawn"));
    let main = std::fs::read_to_string(src.join("main.rs")).unwrap();
    assert!(main.contains("crumbs::MainScope::enter(hang_watchdog::event_name(&event))"));
    assert!(main.contains("crumbs::register_main_thread()"));
}

#[test]
fn graph_overlay_does_not_reenter_the_authority_from_the_main_thread() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let orchestration = std::fs::read_to_string(src.join("orchestration.rs")).unwrap();
    let overlay =
        super::support::block_after(&orchestration, "pub(crate) fn graph_overlay_snapshot()");
    assert!(
        overlay.contains("board_ledger_snapshot()"),
        "board_snapshot still waits for the authority after ledger_agents returns"
    );
    assert!(!overlay.contains("with_ledger_seats("));
}
