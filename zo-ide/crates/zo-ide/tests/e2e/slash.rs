//! `/context` typed into the shipped `zo` (adversarial review A, Z12,
//! 2026-10-28). The runtime already counted what fills the window and where
//! each compaction tier sits (`ConversationRuntime::context_breakdown_report`),
//! but `/context` answered "is not in zo". Both front ends answer it now,
//! from the session, without asking the model. And `/plan` · `/permissions`:
//! the mode they set holds for the tools, not only for the footer.

use super::*;

/// The report's rows, by the words `context_breakdown_report` writes.
const BREAKDOWN_ROWS: [&str; 7] = [
    "Window",
    "In use",
    "System prompt",
    "Messages",
    "Ladder",
    "Auto compact",
    "Headroom",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_context_in_the_tui_shows_what_fills_the_window() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused").await.expect("start text script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);

    run.send(b"/context\r").expect("send /context");
    run.wait_for_history_row("Auto compact", Duration::from_secs(20));
    let mut screen = Screen::new(40);
    screen.feed(&run.snapshot_output());
    let rows = screen.transcript();
    for row in BREAKDOWN_ROWS {
        assert!(rows.iter().any(|line| line.contains(row)), "/context lacks {row}: {rows:#?}");
    }
    assert!(!rows.iter().any(|line| line.contains(strings::UNRECOGNIZED_COMMAND)), "{rows:#?}");
    assert!(service.request_bodies().await.is_empty(), "/context asked the model");
    let _ = run.finish();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_context_in_the_pipe_prints_what_fills_the_window() {
    let layout = Layout::new();
    let service = ScriptedAnthropicService::text("unused").await.expect("start text script");
    let output = run_pipe(
        &layout.cwd,
        &layout.home,
        &layout.sessions,
        &layout.state,
        service.base_url(),
        &["--plain", "--permission-mode", "danger-full-access"],
        b"/context\n",
    )
    .expect("run zo in pipe mode");
    assert!(output.status.success(), "pipe exited with {:?}", output.status);

    let stdout = String::from_utf8_lossy(&output.stdout);
    for row in BREAKDOWN_ROWS {
        assert!(stdout.contains(row), "/context lacks {row}:\n{stdout}");
    }
    assert!(service.request_bodies().await.is_empty(), "/context asked the model");
    // The sample a hand-in quotes: `cargo test ... -- --nocapture` prints it.
    println!("{stdout}");
}

/// A skill typed while a turn runs is opened once, when its turn comes. It was
/// opened as it was typed, and again as the queue handed it on: the model read
/// the skill twice, the second time with all of the first as its `ARGUMENTS`.
/// The effort it names opens its turn, and a picture pasted into the line goes
/// with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_a_skill_typed_mid_turn_reaches_the_model_once() {
    let layout = Layout::new();
    let skill = layout.cwd.join(".zo").join("skills").join("dual-brain");
    fs::create_dir_all(&skill).expect("the skill folder");
    fs::write(skill.join("SKILL.md"), "---\ndescription: two reviewers\neffort: low\n---\nReview it twice.\n")
        .expect("the skill");
    let hold = layout.root.path().join("hold");
    fs::create_dir(&hold).expect("make the held command's folder");
    let service = ScriptedAnthropicService::held_tool(&hold, "Answered.\n").await.expect("start held-tool script");
    let args = ["--model", "claude-opus-5-5", "--effort", "max", "--permission-mode", "danger-full-access"];
    let mut run = pty(&layout, service.base_url(), &args);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Run the held command\r").expect("send prompt");
    wait_for_path(&hold.join("started"), TEST_TIMEOUT);
    let picture = layout.root.path().join("diagram.png");
    image::RgbImage::new(1, 1).save(&picture).expect("a picture");
    run.send(format!("/dual-brain the parser \x1b[200~{}\x1b[201~", picture.display()).as_bytes())
        .expect("type the skill mid-turn");
    run.wait_for("[Image #1]", TEST_TIMEOUT);
    run.send(b"\r").expect("send the skill");
    run.wait_for("Queued follow-up inputs", TEST_TIMEOUT);
    fs::write(hold.join("release"), "").expect("let the held command end");
    // The held call, the answer that ends its turn, then the skill's turn.
    wait_for_request_count(&service, 3).await;
    wait_until_quiet(&run, Duration::from_millis(500), TEST_TIMEOUT);
    let capture = run.finish();

    let request: serde_json::Value =
        serde_json::from_str(&service.request_bodies().await[2]).expect("a request is JSON");
    let sent = request["messages"].as_array().expect("the messages sent");
    assert_eq!(sent.last().expect("the change of effort")["output_config"]["effort"], "low", "{request}");
    let turn = sent.iter().rfind(|message| message["role"] == "user").expect("the skill's turn").to_string();
    for once in [
        "Base directory for this skill: ",
        "Review it twice.",
        "ARGUMENTS: the parser [Image #1]",
        r#""type":"image""#,
    ] {
        assert_eq!(turn.matches(once).count(), 1, "{once:?} in {turn}");
    }
    let shown = history_rows_raw(&capture)
        .iter()
        .filter(|row| find_bytes(row, b"/dual-brain the parser").is_some())
        .count();
    assert_eq!(shown, 1, "the line typed is one row, shown when its turn starts");
}

/// `/plan off` does what the plan card promises (t-95970 C3). In plan mode
/// (read-only) the model submits a plan; the card says `/plan off to
/// approve`. Before this the TUI's own command list had no `/plan`, so the
/// line answered "is not in zo" and plan mode stayed on. Now `/plan off`
/// leaves plan mode for workspace-write — Shift+Tab's step from read-only —
/// and `/plan on` goes back; neither reaches the model.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_plan_off_approves_the_plan_the_card_shows() {
    const ROWS: u16 = 40;
    let layout = Layout::new();
    let service = ScriptedAnthropicService::tool_calls(
        &[("ExitPlanModeV2", serde_json::json!({"plan": "1. Read the module\n2. Change one line"}))],
        "Plan submitted for approval.",
    )
    .await
    .expect("start plan script");
    let mut run = pty(&layout, service.base_url(), &["--permission-mode", "read-only"]);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"Plan the change\r").expect("send prompt");
    run.wait_for("to approve", TEST_TIMEOUT);
    run.wait_for_history_row("Plan submitted for approval.", TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let footer_row_one = |run: &PtyRun| {
        let visible = settled_screen(&run.snapshot_output(), ROWS).visible();
        let border = visible
            .iter()
            .rposition(|row| {
                let row = row.trim();
                row.starts_with('╰') && row.ends_with('╯')
            })
            .expect("the composer border is on screen");
        visible.get(border + 1).cloned().expect("footer row one is below the composer")
    };
    assert!(footer_row_one(&run).contains("Plan mode"), "read-only shows plan mode");

    let at = run.output_len();
    run.send(b"/plan off\r").expect("send /plan off");
    run.wait_until(at, TEST_TIMEOUT, |bytes| {
        let text = String::from_utf8_lossy(bytes);
        text.contains(strings::UNRECOGNIZED_COMMAND) || text.contains("Plan mode off")
    });
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let after = String::from_utf8_lossy(&run.snapshot_output()[at..]).to_string();
    assert!(!after.contains(strings::UNRECOGNIZED_COMMAND), "/plan off is not a zo command: {}", after.replace('\u{1b}', "\\e"));
    assert!(!footer_row_one(&run).contains("Plan mode"), "plan mode stayed on: {}", footer_row_one(&run));

    let at = run.output_len();
    run.send(b"/status\r").expect("send /status");
    run.wait_for_after("Permissions", at, TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    let mut screen = Screen::new(usize::from(ROWS));
    screen.feed(&run.snapshot_output());
    let rows = screen.transcript();
    let permissions = rows.iter().rev().find(|row| row.contains("Permissions")).expect("the status card's permissions row");
    assert!(permissions.contains("workspace-write"), "write access is back: {permissions}");

    let at = run.output_len();
    run.send(b"/plan on\r").expect("send /plan on");
    run.wait_for_after("Plan mode on", at, TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);
    assert!(footer_row_one(&run).contains("Plan mode"), "/plan on goes back to plan mode");
    let _ = run.finish();
    assert_eq!(service.request_bodies().await.len(), 2, "only the plan turn reached the model");
}

/// The two writes the permission scenes script: one outside the session's
/// folder, one in it.
fn writes_out_and_in(layout: &Layout) -> (PathBuf, PathBuf, [(&'static str, serde_json::Value); 2]) {
    let outside = layout.root.path().join("outside.txt");
    let inside = layout.cwd.join("inside.txt");
    let calls = [&outside, &inside]
        .map(|path| ("write_file", serde_json::json!({"path": path, "content": "written\n"})));
    (outside, inside, calls)
}

/// `/permissions workspace-write` typed between turns holds for the file tools
/// too. They read a cell of their own that kept the mode the session was
/// opened with, so a session opened with full access went on writing outside
/// its folder, unasked, under a footer that said it would not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_permissions_narrowed_between_turns_keep_writes_in_the_folder() {
    let layout = Layout::new();
    let (outside, inside, calls) = writes_out_and_in(&layout);
    let service = ScriptedAnthropicService::tool_calls(&calls, "both writes were tried")
        .await
        .expect("start write script");
    let mut run = pty(&layout, service.base_url(), &interactive_args());
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"/permissions workspace-write\r").expect("send /permissions");
    run.wait_for_history_row("permissions → workspace-write", TEST_TIMEOUT);
    wait_until_quiet(&run, Duration::from_millis(250), TEST_TIMEOUT);

    run.send(b"Write both files\r").expect("send prompt");
    run.wait_for_history_row("both writes were tried", TEST_TIMEOUT);
    let _ = run.finish();
    assert!(inside.exists(), "a write in the folder runs");
    assert!(!outside.exists(), "a workspace-write session wrote outside its folder");
}

/// Shift+Tab during a turn reaches that turn after `/model` too. The switch
/// builds a new session with a new cell, and the screen kept writing the old
/// one: it said "file access now" and the turn's tools went on refusing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_permissions_widened_during_a_turn_reach_it_after_a_model_switch() {
    let layout = Layout::new();
    let (outside, inside, calls) = writes_out_and_in(&layout);
    let first_reply = std::sync::Arc::new(tokio::sync::Notify::new());
    let service = ScriptedAnthropicService::spawn_tool_calls(
        &calls,
        "both writes were tried",
        false,
        Some(std::sync::Arc::clone(&first_reply)),
    )
    .await
    .expect("start write script");
    let mut run = pty(&layout, service.base_url(), &["--permission-mode", "workspace-write"]);
    run.wait_for(READY, TEST_TIMEOUT);
    run.send(b"/model haiku\r").expect("send /model");
    wait_until_quiet(&run, Duration::from_millis(300), TEST_TIMEOUT);

    run.send(b"Write both files\r").expect("send prompt");
    let deadline = Instant::now() + TEST_TIMEOUT;
    while service.request_bodies().await.is_empty() {
        assert!(Instant::now() < deadline, "the turn never asked the model");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let at = run.output_len();
    run.send(b"\x1b[Z").expect("shift+tab");
    run.wait_for_after("file access now", at, TEST_TIMEOUT);
    first_reply.notify_one();
    run.wait_for_history_row("both writes were tried", TEST_TIMEOUT);
    let _ = run.finish();
    assert!(inside.exists(), "a write in the folder runs");
    assert!(outside.exists(), "the screen said the file access was open and the turn's tools refused");
}
