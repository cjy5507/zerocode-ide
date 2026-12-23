//! The supervisor is the only place ZeroCode runs `zo` or trusts a port, so
//! these tests drive two doubles:
//!
//! - a **fake `zo`** that records the arguments and environment it was called
//!   with, proving the spawn path without needing `zo` installed;
//! - a **mock session server** that speaks the real line-delimited JSON-RPC,
//!   so "is this a session server?" and "does it take our token?" are answered
//!   by the protocol rather than by a TCP connect succeeding.

#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use zerocode_core::PtySpec;
use zerocode_lane::{
    LaneError, LaneSupervisor, LocalPty, PtyHandle, PtySpawner, PtyTransport, PtyTransportError,
    ServeProbe, TOKEN_ENV, discover_pane_channel, pane_channel_file,
};
use zerocode_pty::{Pumped, Terminal, ZO_EVENTS_ADDR_FILE_ENV, ZO_EXECUTABLE, ZoBinary};

const TOKEN: &str = "supervisor-test-secret";

/// The one way a test here takes a port nobody listens on or is given
/// (t-74864).
#[path = "../../../tools/test-support/quiet_ports.rs"]
mod quiet_ports;
use quiet_ports::QuietPort;

/// A hand-started interactive Zo publishes the private channel that belongs to
/// its process under the app's runtime directory. The process id is discovery;
/// the two complete lines are the address and the credential needed to use it.
#[test]
fn a_pid_address_file_discovers_one_private_zo_channel() {
    let runtime = tempfile::tempdir().expect("runtime dir");
    let pid = 42_424;
    let path = pane_channel_file(runtime.path(), pid);
    fs::write(&path, format!("127.0.0.1:49152\n{TOKEN}\n")).expect("fake address file");

    let found = discover_pane_channel(runtime.path(), pid)
        .expect("read address file")
        .expect("published channel");

    assert_eq!(
        (found.addr.as_str(), found.token.as_deref()),
        ("127.0.0.1:49152", Some(TOKEN))
    );
}

// ------------------------------------------------------------------- doubles

/// How long a test waits for an event that is not coming at all. A slow
/// machine delays an event; it does not cancel it. So this bounds a hang, never
/// a speed, and no test passes or fails by being under it.
const NO_EVENT_COMES: Duration = Duration::from_secs(120);

/// A `zo` that appends `"<args>|<token>"` to `marker` and echoes its arguments.
/// The marker path is baked into the script so parallel tests never share state.
fn fake_zo(dir: &Path, marker: &Path) -> ZoBinary {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(ZO_EXECUTABLE);
    fs::write(
        &path,
        format!(
            "#!/bin/sh\nprintf '%s|%s\\n' \"$*\" \"${TOKEN_ENV}\" >> '{}'\n\
             if [ -n \"${ZO_EVENTS_ADDR_FILE_ENV}\" ]; then printf '127.0.0.1:49152\\n%s\\n' \"${TOKEN_ENV}\" > \"${ZO_EVENTS_ADDR_FILE_ENV}\"; fi\n\
             printf 'fake-zo ran: %s pane=%s cwd=%s' \"$*\" \"$ZEROCODE_PANE_KEY\" \"$PWD\"\n",
            marker.display()
        ),
    )
    .expect("write fake zo");
    let mut perms = fs::metadata(&path).expect("metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).expect("chmod");
    ZoBinary { path }
}

/// A listener that speaks the session protocol.
struct MockServe {
    addr: String,
    received: Arc<Mutex<Vec<String>>>,
}

fn mock_serve(required_token: Option<&str>) -> MockServe {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr").to_string();
    let required = required_token.map(str::to_string);
    let received = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&received);

    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let required = required.clone();
            let seen = Arc::clone(&seen);
            thread::spawn(move || serve_connection(stream, required.as_deref(), &seen));
        }
    });

    MockServe { addr, received }
}

fn serve_connection(
    stream: TcpStream,
    required_token: Option<&str>,
    seen: &Arc<Mutex<Vec<String>>>,
) {
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut writer = stream;
    for line in BufReader::new(read_half).lines() {
        let Ok(line) = line else { break };
        seen.lock().expect("received lock").push(line.clone());

        let Ok(request) = serde_json::from_str::<serde_json::Value>(&line) else {
            break;
        };
        let id = request["id"].as_u64().unwrap_or(0);
        let presented = request.get("token").and_then(serde_json::Value::as_str);
        let reply = if required_token.is_some() && presented != required_token {
            serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "error": { "code": -32002, "message": "unauthorized" }
            })
        } else {
            match request["method"].as_str().unwrap_or_default() {
                "session.list" => serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": { "sessions": ["session-7"] }
                }),
                other => serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32601, "message": format!("unknown: {other}") }
                }),
            }
        };
        let mut out = reply.to_string();
        out.push('\n');
        if writer.write_all(out.as_bytes()).is_err() {
            break;
        }
        let _ = writer.flush();
    }
}

/// A listener that is *not* a session server: it accepts, records whatever it
/// is told, and never answers.
fn foreign_listener() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr").to_string();
    let received = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&received);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let seen = Arc::clone(&seen);
            thread::spawn(move || {
                for line in BufReader::new(stream).lines() {
                    let Ok(line) = line else { break };
                    seen.lock().expect("received lock").push(line);
                }
            });
        }
    });
    (addr, received)
}

fn marker_lines(marker: &Path) -> Vec<String> {
    fs::read_to_string(marker)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn supervisor_for(zo: ZoBinary, addr: &str) -> LaneSupervisor {
    LaneSupervisor::new(zo, addr, Some(TOKEN.to_string())).expect("loopback supervisor")
}

// ------------------------------------------------------------------- identity

/// The **first** exchange carries no token; only a listener that answers it as
/// a session server is then shown the secret. If these two were swapped the
/// secret would go to whatever held the port.
#[test]
fn a_probe_identifies_the_server_before_it_presents_the_token() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("calls.log");
    let zo = fake_zo(dir.path(), &marker);
    let server = mock_serve(Some(TOKEN));

    let supervisor = supervisor_for(zo, &server.addr);
    assert_eq!(supervisor.probe(), ServeProbe::Ready);

    let seen = server.received.lock().expect("received lock").clone();
    assert!(seen.len() >= 2, "expected two exchanges, saw {seen:?}");
    assert!(
        !seen[0].contains(TOKEN),
        "the identifying exchange must carry no token: {}",
        seen[0]
    );
    assert!(
        seen[1].contains(TOKEN),
        "the second exchange must present the token: {}",
        seen[1]
    );
}

/// The security case: any process can hold a loopback port. Answering a TCP
/// connect is not identity, and treating whatever squatted there as a session
/// server would hand a stranger the shared secret.
#[test]
fn a_plain_listener_is_never_mistaken_for_a_session_server() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("calls.log");
    let zo = fake_zo(dir.path(), &marker);
    let (addr, _received) = foreign_listener();

    let supervisor = supervisor_for(zo, &addr);
    assert_eq!(supervisor.probe(), ServeProbe::NotSessionServer);
}

/// The secret must not be the thing that *discovers* identity. The first
/// exchange carries no token, so a squatter learns nothing it could replay.
#[test]
fn the_token_is_never_sent_to_a_listener_that_has_not_identified_itself() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("calls.log");
    let zo = fake_zo(dir.path(), &marker);
    let (addr, received) = foreign_listener();

    let supervisor = supervisor_for(zo, &addr);
    assert_eq!(supervisor.probe(), ServeProbe::NotSessionServer);

    let lines = received.lock().expect("received lock").clone();
    assert!(!lines.is_empty(), "the probe should have said something");
    for line in &lines {
        assert!(
            !line.contains(TOKEN),
            "the token leaked to an unidentified listener: {line}"
        );
    }
}

/// A real session server that does not share our secret is a *different*
/// answer from a squatter.
#[test]
fn a_session_server_with_a_different_token_is_reported_as_unauthorized() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("calls.log");
    let zo = fake_zo(dir.path(), &marker);
    let server = mock_serve(Some("someone-elses-secret"));

    let supervisor = supervisor_for(zo, &server.addr);
    assert_eq!(supervisor.probe(), ServeProbe::Unauthorized);
}

/// A session server can run any command in the project, so it does not get to
/// listen anywhere but loopback — and there is deliberately no override.
#[test]
fn a_non_loopback_bind_address_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("calls.log");
    let zo = fake_zo(dir.path(), &marker);

    let error = LaneSupervisor::new(zo, "93.184.216.34:8787", Some(TOKEN.to_string()))
        .expect_err("a routable address must be refused");
    assert!(
        matches!(error, LaneError::NotLoopback { .. }),
        "unexpected error: {error}"
    );
}

/// Nothing on the port is its own answer, apart from a squatter and from a
/// server with another secret.
#[test]
fn a_port_nobody_listens_on_is_reported_as_not_listening() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("calls.log");
    let silent = QuietPort::silent();
    let supervisor = supervisor_for(fake_zo(dir.path(), &marker), &silent.addr().to_string());

    assert_eq!(supervisor.probe(), ServeProbe::NotListening);
}

// --------------------------------------------------------------------- spawn

/// A local IDE pane receives an address-file path and the token explicitly,
/// reports its kernel-selected port there, and the supervisor returns that
/// address without probing the session server.
#[test]
fn opening_a_pane_uses_its_private_events_channel() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("calls.log");
    let addr_file = dir.path().join("pane.addr");
    let worktree = dir.path().join("wt-events");
    fs::create_dir_all(&worktree).expect("worktree");
    let silent = QuietPort::silent();
    let supervisor = supervisor_for(fake_zo(dir.path(), &marker), &silent.addr().to_string());

    let opened = supervisor
        .open_pane(
            Box::new(LocalPty),
            &worktree,
            Some("session-42"),
            &addr_file,
            &[("ZEROCODE_PANE_KEY".to_string(), "tab-1/leaf-3".to_string())],
            &[
                "--permission-mode".to_string(),
                "danger-full-access".to_string(),
                "--resume".to_string(),
                "stale-session".to_string(),
                "--events-bind=127.0.0.1:9".to_string(),
                "--cwd".to_string(),
                "--model".to_string(),
                "fast".to_string(),
                // The tool limits a resume gives a conversation back
                // (t-112277) are the launch's to say, not the pane's: they
                // reach zo as given.
                "--allowed-tools".to_string(),
                "read_file,grep_search".to_string(),
                "--no-spawn".to_string(),
            ],
            10,
            80,
            // A ceiling, not a measurement: the fake zo is a shell script,
            // and under a release gate's load its spawn has taken longer than
            // two seconds (lane a8e6b0d1, 2026-09-17, load 9). The exit test
            // below gives the same ten.
            Duration::from_secs(10),
        )
        .expect("open pane");

    assert_eq!(opened.addr, "127.0.0.1:49152");
    assert!(!addr_file.exists(), "the one-shot address file leaked");
    assert_eq!(
        marker_lines(&marker),
        vec![format!(
            "--events-bind 127.0.0.1:0 --cwd {} --resume session-42 --permission-mode danger-full-access --model fast --allowed-tools read_file,grep_search --no-spawn|{TOKEN}",
            worktree.display()
        )]
    );
}

/// A pane whose process ends before it publishes is a refusal NOW, in the
/// process's own words — not the whole patience of silence and then a timeout
/// with no reason in it. 2026-09-13: a `zo --resume` refused by the session's
/// writer lease exited within a second, the window waited 20 s, and the
/// refusal it logged said only that no channel had appeared.
///
/// "Now" is proved by counting, not by timing: the pane answers "still running"
/// until its `EXITS_ON_POLL`th question, and the supervisor must come back on
/// that very question. One that looked at its process only once the patience
/// was spent would ask once, be told "running", and give up with the other
/// refusal.
#[test]
fn a_pane_that_exits_before_publishing_is_refused_at_once_with_its_last_words() {
    let dir = tempfile::tempdir().expect("tempdir");
    let addr_file = dir.path().join("pane.addr");
    let worktree = dir.path().join("wt-refused");
    fs::create_dir_all(&worktree).expect("worktree");
    let silent = QuietPort::silent();
    let supervisor = supervisor_for(
        ZoBinary {
            path: dir.path().join(ZO_EXECUTABLE),
        },
        &silent.addr().to_string(),
    );
    let polls = Arc::new(AtomicU32::new(0));

    let error = supervisor
        .open_pane(
            Box::new(EndingPaneSpawner {
                polls: Arc::clone(&polls),
            }),
            &worktree,
            Some("session-held"),
            &addr_file,
            &[],
            &[],
            10,
            80,
            // The ceiling for the polls below, which take a few sleeps of the
            // supervisor's own. The refusal is reached long before it; a
            // supervisor that waits for it has failed the count.
            Duration::from_secs(10),
        )
        .err()
        .expect("a pane whose process ended cannot be open");

    match error {
        LaneError::PaneExited { code, said } => {
            assert_eq!(code, EXIT_CODE);
            assert!(
                said.contains(LAST_WORDS),
                "the refusal must carry the process's last line: {said:?}"
            );
        }
        other => panic!("expected PaneExited, got {other}"),
    }
    assert_eq!(
        polls.load(Ordering::SeqCst),
        EXITS_ON_POLL,
        "the supervisor must come back on the question that learned of the exit"
    );
    assert!(!addr_file.exists(), "the one-shot address file leaked");
}

/// The same refusal from a real child on a real pty: the exit code and the
/// last line come off the terminal the shell wrote them to. The child's start
/// is the machine's to decide, so this claims what is reported, not how soon.
#[test]
fn a_real_pane_process_that_refuses_is_reported_with_its_code_and_last_words() {
    let dir = tempfile::tempdir().expect("tempdir");
    let addr_file = dir.path().join("pane.addr");
    let worktree = dir.path().join("wt-refused");
    fs::create_dir_all(&worktree).expect("worktree");
    let silent = QuietPort::silent();
    let supervisor = supervisor_for(refusing_zo(dir.path()), &silent.addr().to_string());

    let error = supervisor
        .open_pane(
            Box::new(LocalPty),
            &worktree,
            Some("session-held"),
            &addr_file,
            &[],
            &[],
            10,
            80,
            NO_EVENT_COMES,
        )
        .err()
        .expect("a pane whose process ended cannot be open");

    match error {
        LaneError::PaneExited { code, said } => {
            assert_eq!(code, EXIT_CODE);
            assert!(
                said.contains(LAST_WORDS),
                "the refusal must carry the process's last line: {said:?}"
            );
        }
        other => panic!("expected PaneExited, got {other}"),
    }
    assert!(!addr_file.exists(), "the one-shot address file leaked");
}

/// What a lease-held `--resume` leaves behind: this line on the terminal and
/// this exit code, with no address file.
const LAST_WORDS: &str = "resume failed: fixture lease held by zo pid 1";
const EXIT_CODE: u32 = 3;

/// The question to a pane's process, counted from 1, that is answered with its
/// exit.
const EXITS_ON_POLL: u32 = 4;

/// A `zo` that refuses the way a lease-held `--resume` does: one line on its
/// terminal, a non-zero exit, and no address file.
fn refusing_zo(dir: &Path) -> ZoBinary {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(ZO_EXECUTABLE);
    fs::write(
        &path,
        format!("#!/bin/sh\nprintf '{LAST_WORDS}\\n' >&2\nexit {EXIT_CODE}\n"),
    )
    .expect("write refusing zo");
    let mut perms = fs::metadata(&path).expect("metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).expect("chmod");
    ZoBinary { path }
}

/// Hands the supervisor a pane whose process ends on its [`EXITS_ON_POLL`]th
/// `try_wait`, counted into `polls`.
struct EndingPaneSpawner {
    polls: Arc<AtomicU32>,
}

impl PtySpawner for EndingPaneSpawner {
    fn spawn(self: Box<Self>, _spec: &PtySpec) -> Result<PtyHandle, PtyTransportError> {
        Ok(PtyHandle::new(EndingPane {
            terminal: Terminal::new(10, 80),
            last_words: Some(format!("{LAST_WORDS}\r\n").into_bytes()),
            polls: self.polls,
        }))
    }
}

/// A pane that says "still running" until its [`EXITS_ON_POLL`]th question,
/// then exits with [`EXIT_CODE`]; its last words reach the terminal on the
/// first pump, as a child's output does, and its output has ended once they
/// have been read and the process has exited.
struct EndingPane {
    terminal: Terminal,
    last_words: Option<Vec<u8>>,
    polls: Arc<AtomicU32>,
}

impl PtyTransport for EndingPane {
    fn pump(&mut self) -> Pumped {
        let output = self.last_words.take().unwrap_or_default();
        self.terminal.feed(&output);
        Pumped {
            bytes: output.len(),
            ended: self.last_words.is_none() && self.polls.load(Ordering::SeqCst) >= EXITS_ON_POLL,
            answered: false,
            unanswered_since: None,
        }
    }

    fn terminal(&self) -> &Terminal {
        &self.terminal
    }

    fn terminal_mut(&mut self) -> &mut Terminal {
        &mut self.terminal
    }

    fn write_input(&mut self, _bytes: &[u8]) -> Result<(), PtyTransportError> {
        Ok(())
    }

    fn resize(&mut self, _rows: u16, _cols: u16) -> Result<(), PtyTransportError> {
        Ok(())
    }

    fn try_wait(&mut self) -> Result<Option<u32>, PtyTransportError> {
        let asked = self.polls.fetch_add(1, Ordering::SeqCst) + 1;
        Ok((asked >= EXITS_ON_POLL).then_some(EXIT_CODE))
    }

    fn kill(&mut self) -> Result<(), PtyTransportError> {
        Ok(())
    }
}
