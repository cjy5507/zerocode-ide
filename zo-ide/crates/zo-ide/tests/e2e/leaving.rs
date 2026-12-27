//! A conversation is left after its turn was stopped. The end hooks run when
//! the person leaves it by their own word. They do not run where somebody waits
//! a set time for zo, as the window does when it closes a tab: the stop of the
//! turn holds them back there.

use super::*;
use nix::sys::signal::Signal;
use serde_json::json;

const PLAIN: [&str; 3] = ["--plain", "--permission-mode", "danger-full-access"];
/// What stands before the cursor of a `--plain` session at its prompt.
const PLAIN_PROMPT: &str = "❯ ";
const ROWS: u16 = 40;

/// A `SessionEnd` hook that writes what it is told into the file this names, a
/// line each time it runs.
fn end_hook(layout: &Layout) -> PathBuf {
    let told = layout.root.path().join("end-hook-told");
    let hook = format!("{{ cat; echo; }} >> '{}'", told.display());
    layout.with_hooks(&json!({ "SessionEnd": [hook] }));
    told
}

/// The reasons the end hooks were given, in order. None when no hook ran.
fn reasons(told: &std::path::Path) -> Vec<String> {
    fs::read_to_string(told)
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let payload: serde_json::Value = serde_json::from_str(line).expect("a payload a line");
            payload["reason"].as_str().expect("a reason").to_string()
        })
        .collect()
}

/// A conversation at its prompt. Its turn runs a command that ends only with
/// the turn.
async fn opened(layout: &Layout, args: &[&str], env: &[(&str, &str)]) -> (ScriptedAnthropicService, PtyRun) {
    let hold = layout.root.path().join("hold");
    fs::create_dir(&hold).expect("make the held command's folder");
    let service = ScriptedAnthropicService::held_tool(&hold, "unused\n")
        .await
        .expect("start held-tool script");
    let mut run = pty_with_env(layout, service.base_url(), args, env);
    run.wait_for(if args == PLAIN { PLAIN_PROMPT } else { READY }, TEST_TIMEOUT);
    (service, run)
}

/// Begins the turn. Its command runs when this returns.
fn begin(layout: &Layout, run: &mut PtyRun) {
    run.send(b"Run the held command\r").expect("send prompt");
    wait_for_path(&layout.root.path().join("hold").join("started"), TEST_TIMEOUT);
}

/// Stops the turn with Esc. The turn is over when this returns.
fn stop(run: &mut PtyRun) {
    run.send(b"\x1b").expect("press Esc");
    run.wait_for_history_row(strings::TURN_STOPPED_IN, TEST_TIMEOUT);
}

fn signal(run: &PtyRun, signal: Signal) {
    let zo = nix::unistd::Pid::from_raw(i32::try_from(run.pid()).expect("pid fits"));
    nix::sys::signal::kill(zo, signal).expect("signal zo");
}

/// Presses `keys` until zo has left. Right after its start zo takes no key that
/// would end it, and at the end of a turn it drops the Ctrl-C meant for the turn.
fn leave_with(run: &mut PtyRun, keys: &[u8]) -> Option<i32> {
    let deadline = Instant::now() + TEST_TIMEOUT;
    loop {
        let _ = run.send(keys);
        let code = run.exit_code(Duration::from_millis(250));
        if code.is_some() || Instant::now() >= deadline {
            return code;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_end_hooks_run_when_the_person_leaves_after_a_stopped_turn() {
    for (how, keys) in [("/exit", &b"/exit\r"[..]), ("Ctrl-D", b"\x04"), ("Ctrl-C twice", b"\x03\x03")] {
        let layout = Layout::new();
        let told = end_hook(&layout);
        let (_service, mut run) = opened(&layout, &interactive_args(), &[]).await;
        begin(&layout, &mut run);
        stop(&mut run);
        assert_eq!(leave_with(&mut run, keys), Some(0), "{how}");
        assert_eq!(reasons(&told), ["exit"], "{how}");
    }
}

/// `/exit` said during a turn waits for its end, and Esc ends it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_end_hooks_run_when_the_person_stops_the_turn_they_leave_after() {
    let layout = Layout::new();
    let told = end_hook(&layout);
    let (_service, mut run) = opened(&layout, &interactive_args(), &[]).await;
    begin(&layout, &mut run);
    run.send(b"/exit\r").expect("leave after the turn");
    run.send(b"\x1b").expect("press Esc");
    assert_eq!(run.exit_code(TEST_TIMEOUT), Some(0));
    assert_eq!(reasons(&told), ["exit"]);
}

/// A new conversation ends the one before it, and so does a copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_end_hooks_run_when_another_conversation_follows_a_stopped_turn() {
    for (command, reason) in [("/new", "new"), ("/clear", "clear"), ("/fork", "exit")] {
        let layout = Layout::new();
        let told = end_hook(&layout);
        let (_service, mut run) = opened(&layout, &interactive_args(), &[]).await;
        begin(&layout, &mut run);
        stop(&mut run);
        run.send(format!("{command}\r").as_bytes()).expect("open another conversation");
        wait_for_path(&told, TEST_TIMEOUT);
        assert_eq!(leave_with(&mut run, b"/exit\r"), Some(0), "{command}");
        assert_eq!(reasons(&told), [reason, "exit"], "{command}");
    }
}

/// The window ends zo by force two seconds after it closed the tab. No hook of a
/// stopped turn's conversation holds zo until then, not even after `/exit`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tab_closed_after_a_stopped_turn_does_not_wait_for_the_end_hooks() {
    for said_exit in [false, true] {
        // The last one is the terminal going away without a signal.
        for sent in [Some(Signal::SIGHUP), Some(Signal::SIGTERM), None] {
            let how = format!("{sent:?}, after /exit: {said_exit}");
            let layout = Layout::new();
            let told = end_hook(&layout);
            let (_service, mut run) = opened(&layout, &interactive_args(), &[]).await;
            begin(&layout, &mut run);
            if said_exit {
                run.send(b"/exit").expect("type it");
                run.wait_for_screen("/exit", usize::from(ROWS), TEST_TIMEOUT);
                run.send(b"\r").expect("say it");
                run.wait_until(0, TEST_TIMEOUT, |bytes| {
                    settled_screen(bytes, ROWS).visible().iter().all(|row| !row.contains("/exit"))
                });
            } else {
                stop(&mut run);
            }
            let code = if let Some(sent) = sent {
                signal(&run, sent);
                run.exit_code(TEST_TIMEOUT)
            } else {
                run.hang_up(TEST_TIMEOUT)
            };
            assert_eq!(code, Some(0), "{how}");
            assert!(!told.exists(), "{how}: {:?}", reasons(&told));
        }
    }
}

/// The window waits thirty seconds for the copy it asked for, and hears of it
/// only after the end hooks of the conversation left.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_copy_the_window_asks_for_after_a_stopped_turn_does_not_wait_for_the_end_hooks() {
    let layout = Layout::new();
    let told = end_hook(&layout);
    let address = layout.root.path().join("control.addr");
    let address_text = address.to_string_lossy().into_owned();
    let env = [("ZO_EVENTS_ADDR_FILE", address_text.as_str()), ("ZO_SERVE_TOKEN", HELPER_STOP_TOKEN)];
    let (_service, mut run) = opened(&layout, &interactive_args(), &env).await;
    let mut client = connect_to_addr_file(&address, HELPER_STOP_TOKEN).await;
    let info = client.call(method::INFO, json!({})).await.expect("the conversation's id");
    let id = info["id"].as_str().expect("an id").to_string();
    let (frames, watcher) = watch_frames(&address, &id).await;
    begin(&layout, &mut run);
    stop(&mut run);
    wait_for_turn_ends(&frames, 1).await;

    let saved = wait_for_transcript(&layout, "Run the held command", TEST_TIMEOUT);
    let saved = core_types::Session::load_from_path(saved).expect("the saved conversation");
    let prompt = saved.messages.iter().position(core_types::session::ConversationMessage::is_user_prompt);
    let at = saved.first_message_index() + u32::try_from(prompt.expect("its prompt")).expect("a short conversation");
    let preview = conversation_controls::control(&mut client, &id, json!({ "kind": "preview", "message_index": at })).await;
    let fork = json!({ "kind": "fork", "message_index": at, "revision": preview["value"]["revision"] });
    let copy = conversation_controls::control(&mut client, &id, fork).await;
    assert_eq!(copy["value"]["kind"], "forked", "{preview} {copy}");
    assert!(!told.exists(), "{:?}", reasons(&told));

    watcher.abort();
    let _ = run.finish();
    assert_eq!(reasons(&told), ["exit"], "the end of the copy itself");
}

/// A `--plain` session at its prompt after Ctrl-C stopped its turn.
async fn stopped_plain_turn(layout: &Layout) -> (ScriptedAnthropicService, PtyRun) {
    let (service, mut run) = opened(layout, &PLAIN, &[]).await;
    begin(layout, &mut run);
    let at = run.output_len();
    signal(&run, Signal::SIGINT);
    run.wait_for_after(PLAIN_PROMPT, at, TEST_TIMEOUT);
    (service, run)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_end_hooks_run_when_the_person_leaves_a_plain_session_after_a_stopped_turn() {
    for how in ["/exit", "Ctrl-C twice"] {
        let layout = Layout::new();
        let told = end_hook(&layout);
        let (_service, mut run) = stopped_plain_turn(&layout).await;
        if how == "/exit" {
            run.send(b"/exit\r").expect("leave");
        } else {
            let at = run.output_len();
            signal(&run, Signal::SIGINT);
            run.wait_for_after("Ctrl-C 한 번 더 누르면 종료합니다", at, TEST_TIMEOUT);
            signal(&run, Signal::SIGINT);
        }
        assert_eq!(run.exit_code(TEST_TIMEOUT), Some(0), "{how}");
        assert_eq!(reasons(&told), ["exit"], "{how}");
    }
}

/// Ctrl-D is among them: it reaches a `--plain` session as the end of its input,
/// and so does a terminal that went away.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_plain_session_ended_after_a_stopped_turn_does_not_wait_for_the_end_hooks() {
    for how in ["SIGTERM", "Ctrl-D", "a closed terminal"] {
        let layout = Layout::new();
        let told = end_hook(&layout);
        let (_service, mut run) = stopped_plain_turn(&layout).await;
        match how {
            "SIGTERM" => {
                signal(&run, Signal::SIGTERM);
                assert_eq!(run.exit_code(TEST_TIMEOUT), Some(3), "{how}");
            }
            "Ctrl-D" => {
                run.send(b"\x04").expect("end the input");
                assert_eq!(run.exit_code(TEST_TIMEOUT), Some(0), "{how}");
            }
            _ => assert!(run.hang_up(TEST_TIMEOUT).is_some(), "zo goes on without its terminal"),
        }
        assert!(!told.exists(), "{how}: {:?}", reasons(&told));
    }
}
