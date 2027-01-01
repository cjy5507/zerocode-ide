//! The generated hook scripts are a product surface: they run inside somebody
//! else's agent CLI. The rule they must never break is that they exit 0.

use std::io::Write;
use std::process::{Command, Stdio};

use zerocode_core::{ALL_AGENTS, AgentKind};
use zerocode_hookd::endpoint::EndpointFields;
use zerocode_hookd::{BridgeState, env_var, install_hook_scripts, serve};

struct ReceivedBrief(std::sync::atomic::AtomicUsize);

impl zerocode_hookd::TurnBrief for ReceivedBrief {
    fn brief(&self, ask: zerocode_hookd::TurnBriefAsk) -> Option<String> {
        ask.supports_receipts
            .then(|| "receipt-required context".into())
    }
    fn needs_receipt(&self, _: &str) -> bool {
        true
    }
    fn delivered(&self, _: &zerocode_hookd::TurnBriefAsk, _: &str) -> std::io::Result<()> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

/// Executes the platform's actual hook dialect and curl, including the stdout
/// failure road. No interpreter beyond the platform's normal hook shell.
#[tokio::test(flavor = "multi_thread")]
async fn a_hook_acknowledges_only_context_it_successfully_forwards() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let dir = tempfile::tempdir().unwrap();
    let source = Arc::new(ReceivedBrief(AtomicUsize::new(0)));
    let (state, _events, _teams, _browser) =
        BridgeState::new("receipt-test-key", "browser-test-key");
    let (addr, _server) = serve(state.with_turn_brief(source.clone()), 0)
        .await
        .unwrap();
    let script = dir
        .path()
        .join(if cfg!(windows) { "hook.cmd" } else { "hook.sh" });
    std::fs::write(
        &script,
        if cfg!(windows) {
            zerocode_hookd::hook_script_cmd(AgentKind::Claude)
        } else {
            zerocode_hookd::hook_script(AgentKind::Claude)
        },
    )
    .unwrap();
    for broken_output in [true, false] {
        let script = script.clone();
        let temp = dir.path().to_path_buf();
        let output = tokio::task::spawn_blocking(move || {
            let mut command = if cfg!(windows) {
                let mut command = Command::new(std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()));
                command.args(["/d", "/c"]).arg(&script);
                command
            } else {
                let mut command = Command::new("/bin/sh");
                command.arg(&script);
                command
            };
            command.env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .env("TEMP", &temp).env("TMPDIR", &temp)
                .env(env_var::PORT, addr.port().to_string()).env(env_var::TOKEN, "receipt-test-key")
                .env(env_var::PANE_KEY, "term-receipt").env(env_var::LAUNCH_TOKEN, "launch-receipt")
                .env(env_var::WORKTREE_ID, &temp)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            if let Some(value) = std::env::var_os("SYSTEMROOT") { command.env("SYSTEMROOT", value); }
            let mut child = command.spawn_alone().unwrap();
            if broken_output { drop(child.stdout.take()); }
            child.stdin.take().unwrap().write_all(br#"{"hook_event_name":"UserPromptSubmit","session_id":"s-receipt","prompt":"continue"}"#).unwrap();
            child.wait_with_output().unwrap()
        }).await.unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(
            source.0.load(Ordering::SeqCst),
            usize::from(!broken_output),
            "broken_output={broken_output}; stdout={}; stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if !broken_output {
            let body: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(
                body["hookSpecificOutput"]["additionalContext"]
                    .as_str()
                    .unwrap()
                    .contains("receipt-required context")
            );
        }
    }
}

/// agy 1.2.11 rejects a PreToolUse reply without a decision, even when the
/// status script exits successfully. Reporting must not decide permissions.
#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[test]
fn antigravity_status_install_does_not_deny_tools_with_an_empty_decision() {
    use zerocode_hookd::install::{InstallPaths, ScriptHost, install_agent};

    let home = tempfile::tempdir().expect("tempdir");
    let paths = InstallPaths::new(home.path()).with_host(ScriptHost::Posix);
    let installed = install_agent(&paths, AgentKind::Antigravity);
    let config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&installed.config_path).expect("config"))
            .expect("json");
    let script = zerocode_hookd::install::script_path_for(
        home.path(),
        AgentKind::Antigravity,
        ScriptHost::Posix,
    );
    let output = run_script(
        &script,
        &[(env_var::ANTIGRAVITY_EVENT, "PreToolUse".to_string())],
        "{}",
    );
    assert!(output.status.success());
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).expect("reply");
    let missing_decision_is_denied =
        |reply: &serde_json::Value| reply["decision"].as_str().is_none_or(str::is_empty);
    assert!(missing_decision_is_denied(&reply));
    assert!(missing_decision_is_denied(
        &serde_json::json!({"decision": ""})
    ));

    // Simulate the vendor executing the installed permission callbacks. No
    // callback leaves the vendor's ordinary permission flow in charge.
    for bundle in config.as_object().expect("bundles").values() {
        if let Some(definitions) = bundle["PreToolUse"].as_array() {
            for definition in definitions {
                let command = definition["hooks"][0]["command"].as_str().expect("command");
                let output = Command::new("/bin/sh")
                    .args(["-c", command])
                    .env_clear()
                    .stdin(Stdio::null())
                    .output_alone()
                    .expect("installed hook");
                assert!(output.status.success());
                let reply = serde_json::from_slice(&output.stdout).expect("reply");
                assert!(
                    !missing_decision_is_denied(&reply),
                    "agy 1.2.11: tool call denied by pre-tool hook: (empty decision)"
                );
            }
        }
    }
}

/// Every child this binary starts, it starts under this lock (t-136471).
///
/// On macOS std makes a pipe with `pipe()` and marks its ends close-on-exec
/// only after it, so a child another test starts in between keeps them. One
/// can be the write end of a hook script's stdin: the script's `cat` then
/// waits for that other test's child to end, and the hook's time counts it.
static SPAWNING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// [`Command::spawn`] and [`Command::output`], each started under
/// [`SPAWNING`].
trait SpawnAlone {
    fn spawn_alone(&mut self) -> std::io::Result<std::process::Child>;
    fn output_alone(&mut self) -> std::io::Result<std::process::Output>;
}

impl SpawnAlone for Command {
    fn spawn_alone(&mut self) -> std::io::Result<std::process::Child> {
        let _alone = SPAWNING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.spawn()
    }

    /// As `output` does, the child gets no stdin and both outputs are read.
    /// The lock is let go once the child has started, so no other test's
    /// start waits for this child to end.
    fn output_alone(&mut self) -> std::io::Result<std::process::Output> {
        self.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn_alone()?
            .wait_with_output()
    }
}

fn run_script(
    path: &std::path::Path,
    env: &[(&str, String)],
    payload: &str,
) -> std::process::Output {
    let mut child = Command::new("/bin/sh")
        .arg(path)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .envs(env.iter().map(|(k, v)| (*k, v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_alone()
        .expect("spawn hook script");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(payload.as_bytes())
        .expect("write payload");
    child.wait_with_output().expect("wait")
}

#[test]
fn every_agent_gets_an_executable_script() {
    let dir = tempfile::tempdir().expect("tempdir");
    let written = install_hook_scripts(dir.path()).expect("install");
    assert_eq!(written.len(), ALL_AGENTS.len());

    for agent in ALL_AGENTS {
        let path = dir.path().join(format!("{}-hook.sh", agent.slug()));
        assert!(path.exists(), "missing script for {}", agent.slug());
        let body = std::fs::read_to_string(&path).expect("read");
        assert!(body.contains(&format!("/hook/{}", agent.slug())));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path)
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "{} is not executable", agent.slug());
        }
    }
}

#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[test]
fn an_unconfigured_script_exits_zero_and_stays_silent() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_hook_scripts(dir.path()).expect("install");
    let script = dir.path().join("claude-hook.sh");

    let output = run_script(&script, &[], "{\"event\":\"stop\"}");
    assert!(output.status.success(), "hook must never fail its agent");
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[test]
fn an_empty_payload_exits_zero_without_calling_anything() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_hook_scripts(dir.path()).expect("install");
    let script = dir.path().join("codex-hook.sh");

    let output = run_script(
        &script,
        &[
            (env_var::PORT, "1".to_string()),
            (env_var::TOKEN, "t".to_string()),
            (env_var::PANE_KEY, "a/b".to_string()),
        ],
        "",
    );
    assert!(output.status.success());
}

#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[test]
fn a_dead_bridge_still_leaves_the_agent_healthy() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_hook_scripts(dir.path()).expect("install");
    let script = dir.path().join("claude-hook.sh");
    let marker = dir.path().join("failures/window-1/term-7");

    // Port 1 on loopback: nothing listens there, so curl fails fast.
    let output = run_script(
        &script,
        &[
            (env_var::PORT, "1".to_string()),
            (env_var::TOKEN, "t".to_string()),
            (env_var::PANE_KEY, "a/b".to_string()),
            (
                env_var::DELIVERY_FAILURE_MARKER,
                marker.to_string_lossy().into_owned(),
            ),
        ],
        "{\"event\":\"stop\"}",
    );
    assert!(output.status.success(), "hook must never fail its agent");
    assert!(
        output.stderr.is_empty(),
        "hook must not pollute agent stderr"
    );
    assert!(
        marker.is_dir(),
        "a failed delivery left no evidence for the window"
    );
}

/// A payload the window already HOLDS is not a broken bridge.
///
/// The script's whole judgement is `curl`'s exit status, and that status
/// answers a narrower question than the one the marker claims to answer. With
/// a bounded `--max-time`, the request body can be entirely on the wire —
/// read, parsed, enveloped, already the window's — while the answer is still
/// owed; curl gives up (28) and the script calls a delivery that landed a
/// failure. Nothing ever takes that back: the marker is erased only by this
/// pane's NEXT successful POST, so an agent whose last turn ended this way
/// reads `unreachable` for the rest of the session, on the one signal that
/// exists to say the opposite.
///
/// A bridge that is not there (7) and a window that refuses the payload (22,
/// which the 503 produces) both still mark, and a window that accepts the
/// connection and never answers is still caught by the readiness deadline —
/// the other half of `unreachable`. Only the false word is given up here.
#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[tokio::test(flavor = "multi_thread")]
async fn a_delivered_payload_whose_answer_was_lost_is_not_a_broken_bridge() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let dir = tempfile::tempdir().expect("tempdir");
    install_hook_scripts(dir.path()).expect("install");
    let script = dir.path().join("claude-hook.sh");
    let marker = dir.path().join("failures/window-1/term-7");

    // A bridge that takes the whole payload and owes its answer for longer
    // than the script is willing to wait. Hand-rolled rather than `serve`,
    // because the fact under test is the answer's lateness and nothing the
    // real router does can be asked to be late.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let (took, taken) = tokio::sync::oneshot::channel();
    let holding = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut seen = Vec::new();
        let mut buffer = [0_u8; 4096];
        // The body carries the pane key; seeing it is seeing the delivery.
        while !String::from_utf8_lossy(&seen).contains("pane_key=term-7") {
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => seen.extend_from_slice(&buffer[..read]),
            }
        }
        let _ = took.send(String::from_utf8_lossy(&seen).contains("pane_key=term-7"));
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        let _ = stream
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
            .await;
    });

    let script_path = script.clone();
    let env = vec![
        (env_var::PORT, port.to_string()),
        (env_var::TOKEN, "secret".to_string()),
        (env_var::PANE_KEY, "term-7".to_string()),
        (
            env_var::DELIVERY_FAILURE_MARKER,
            marker.to_string_lossy().into_owned(),
        ),
    ];
    let output =
        tokio::task::spawn_blocking(move || run_script(&script_path, &env, "{\"event\":\"stop\"}"))
            .await
            .expect("join");

    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(5), taken)
            .await
            .expect("the bridge should have been given the payload")
            .expect("the reading half"),
        "the test bridge never saw the body it is supposed to be holding"
    );
    assert!(output.status.success(), "hook must never fail its agent");
    assert!(
        output.stderr.is_empty(),
        "hook must not pollute agent stderr"
    );
    assert!(
        !marker.exists(),
        "a payload the window received was written down as a broken bridge"
    );
    holding.abort();
}

#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[tokio::test(flavor = "multi_thread")]
async fn a_live_bridge_receives_what_the_script_sends() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_hook_scripts(dir.path()).expect("install");
    let script = dir.path().join("claude-hook.sh");
    let marker = dir.path().join("failures/window-1/term-7");
    std::fs::create_dir_all(&marker).expect("standing failure marker");

    let (state, mut events, _teams, _browser) = BridgeState::new("secret", "browser-secret");
    let (addr, _server) = serve(state, 0).await.expect("serve");
    assert!(addr.ip().is_loopback(), "the bridge must stay on loopback");

    let script_path = script.clone();
    let env = vec![
        (env_var::PORT, addr.port().to_string()),
        (env_var::TOKEN, "secret".to_string()),
        (env_var::PANE_KEY, "tab-1/leaf-1".to_string()),
        (env_var::TAB_ID, "tab-1".to_string()),
        (env_var::WORKTREE_ID, "wt-7".to_string()),
        (
            env_var::DELIVERY_FAILURE_MARKER,
            marker.to_string_lossy().into_owned(),
        ),
    ];
    let output = tokio::task::spawn_blocking(move || {
        run_script(&script_path, &env, "{\"event\":\"permission_request\"}")
    })
    .await
    .expect("join");
    assert!(output.status.success());
    assert!(
        !marker.exists(),
        "a successful delivery left the bridge marked unreachable"
    );

    let envelope = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
        .await
        .expect("bridge should receive the hook")
        .expect("envelope")
        .envelope;
    assert_eq!(envelope.agent, AgentKind::Claude);
    assert_eq!(envelope.pane_key, "tab-1/leaf-1");
    assert_eq!(envelope.worktree_id, "wt-7");
    assert_eq!(envelope.payload, "{\"event\":\"permission_request\"}");
    assert_eq!(envelope.version, zerocode_hookd::HOOK_CONTRACT_VERSION);
}

/// `PostModelRequest` blocks every model request until the hook returns, and only
/// a failed one means anything. So the script leaves on the rest without starting
/// curl, and a failed one reaches the window — in the JSON codex-cli 0.166 writes,
/// including an error whose text quotes the very words the script looks for.
#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[tokio::test(flavor = "multi_thread")]
async fn only_a_failed_model_request_leaves_codexs_script() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_hook_scripts(dir.path()).expect("install");
    let script = dir.path().join("codex-hook.sh");
    let (state, mut events, _teams, _browser) = BridgeState::new("secret", "browser-secret");
    let (addr, _server) = serve(state, 0).await.expect("serve");
    let env = vec![
        (env_var::PORT, addr.port().to_string()),
        (env_var::TOKEN, "secret".to_string()),
        (env_var::PANE_KEY, "tab-1/leaf-1".to_string()),
    ];
    let report = |status: &str, error: &str| {
        format!(
            r#"{{"session_id":"s","turn_id":"t","cwd":"/work","transcript_path":"/x.jsonl","model":"m","hook_event_name":"PostModelRequest","status":"{status}","error":{error},"token_usage":null}}"#
        )
    };
    for quiet in ["completed", "cancelled"] {
        let (path, env, payload) = (script.clone(), env.clone(), report(quiet, "null"));
        let output = tokio::task::spawn_blocking(move || run_script(&path, &env, &payload))
            .await
            .expect("join");
        assert!(output.status.success(), "{quiet}");
    }
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), events.recv())
            .await
            .is_err(),
        "a request that did not end the turn reached the window"
    );
    let failed = report("failed", r#""the server said \"status\":\"completed\"""#);
    let (path, sent, payload) = (script.clone(), env.clone(), failed.clone());
    let output = tokio::task::spawn_blocking(move || run_script(&path, &sent, &payload))
        .await
        .expect("join");
    assert!(output.status.success());
    let envelope = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
        .await
        .expect("a failed request never reached the window")
        .expect("envelope")
        .envelope;
    assert_eq!(envelope.payload, failed);
    // Every other event still goes, whatever words its payload happens to hold.
    let stop = r#"{"hook_event_name":"Stop","last_assistant_message":"\"status\":\"completed\""}"#;
    let (path, sent) = (script.clone(), env.clone());
    let output = tokio::task::spawn_blocking(move || run_script(&path, &sent, stop))
        .await
        .expect("join");
    assert!(output.status.success());
    let envelope = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
        .await
        .expect("a Stop never reached the window")
        .expect("envelope")
        .envelope;
    assert_eq!(envelope.payload, stop);
}

#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[tokio::test(flavor = "multi_thread")]
async fn a_hook_child_reads_the_bridge_token_from_the_endpoint_path() {
    let scripts = tempfile::tempdir().expect("scripts dir");
    let endpoint_dir = tempfile::tempdir().expect("endpoint dir");
    install_hook_scripts(scripts.path()).expect("install");
    let (state, mut events, _teams, _browser) = BridgeState::new("secret", "browser-secret");
    let (addr, _server) = serve(state, 0).await.expect("serve");
    let endpoint = zerocode_hookd::endpoint::write_endpoint_file(
        endpoint_dir.path(),
        &EndpointFields {
            port: addr.port(),
            token: "secret".to_string(),
            env: "production".to_string(),
            version: zerocode_hookd::HOOK_CONTRACT_VERSION.to_string(),
        },
    )
    .expect("endpoint");

    let script = scripts.path().join("claude-hook.sh");
    let endpoint_path = endpoint.to_string_lossy().into_owned();
    let output = tokio::task::spawn_blocking(move || {
        run_script(
            &script,
            &[
                (env_var::ENDPOINT, endpoint_path),
                (env_var::PANE_KEY, "path-only/claude".to_string()),
            ],
            "{\"event\":\"stop\"}",
        )
    })
    .await
    .expect("join");
    assert!(output.status.success(), "hook failed without TOKEN env");

    let envelope = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
        .await
        .expect("bridge should receive the hook")
        .expect("envelope")
        .envelope;
    assert_eq!(envelope.pane_key, "path-only/claude");
    assert_eq!(envelope.payload, "{\"event\":\"stop\"}");
}

#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[tokio::test(flavor = "multi_thread")]
async fn measured_coordinator_scripts_print_the_bridge_context_as_valid_json() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_hook_scripts(dir.path()).expect("install");
    let (state, mut events, _teams, _browser) = BridgeState::new("secret", "browser-secret");
    let (addr, _server) = serve(state, 0).await.expect("serve");

    for (agent, event_name) in [
        (AgentKind::Claude, "SessionStart"),
        (AgentKind::Codex, "SessionStart"),
    ] {
        let script = dir.path().join(format!("{}-hook.sh", agent.slug()));
        let mut env = vec![
            (env_var::PORT, addr.port().to_string()),
            (env_var::TOKEN, "secret".to_string()),
            (env_var::PANE_KEY, format!("tab/{}", agent.slug())),
        ];
        if agent != AgentKind::Codex {
            env.push((env_var::EVENT, event_name.to_string()));
        }
        let payload = serde_json::json!({
            "hook_event_name": event_name,
            "session_id": format!("session-{}", agent.slug()),
        })
        .to_string();
        let output = tokio::task::spawn_blocking(move || run_script(&script, &env, &payload))
            .await
            .expect("join");

        assert!(output.status.success(), "{} hook failed", agent.slug());
        assert!(output.stderr.is_empty(), "{} polluted stderr", agent.slug());
        let reply: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("hook stdout is one JSON value");
        assert_eq!(reply["hookSpecificOutput"]["hookEventName"], event_name);
        assert_eq!(
            reply["hookSpecificOutput"]["additionalContext"],
            zerocode_core::delegation::AGENT_SELECTION_CONTEXT
        );
        assert_eq!(events.recv().await.expect("envelope").envelope.agent, agent);
    }
}

#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[tokio::test(flavor = "multi_thread")]
async fn bridge_rejections_never_become_provider_hook_output() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_hook_scripts(dir.path()).expect("install");
    let (state, _events, _teams, _browser) = BridgeState::new("secret", "browser-secret");
    let (addr, _server) = serve(state, 0).await.expect("serve");
    let oversized = format!(
        r#"{{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"{}"}}"#,
        "x".repeat(zerocode_hookd::MAX_HOOK_BODY_BYTES + 1)
    );

    for (agent, event_name, expected) in [
        (AgentKind::Claude, "UserPromptSubmit", &b""[..]),
        (AgentKind::Codex, "UserPromptSubmit", &b""[..]),
    ] {
        let script = dir.path().join(format!("{}-hook.sh", agent.slug()));
        let mut env = vec![
            (env_var::PORT, addr.port().to_string()),
            (env_var::TOKEN, "secret".to_string()),
            (env_var::PANE_KEY, format!("reject/{}", agent.slug())),
        ];
        if agent != AgentKind::Codex {
            env.push((env_var::EVENT, event_name.to_string()));
        }
        let payload = oversized.clone();
        let output = tokio::task::spawn_blocking(move || run_script(&script, &env, &payload))
            .await
            .expect("join");
        assert!(output.status.success(), "{} hook failed", agent.slug());
        assert_eq!(
            output.stdout,
            expected,
            "{} printed the bridge's HTTP error body",
            agent.slug()
        );
        assert!(output.stderr.is_empty());
    }
}

/// The other road on the same bridge: an orchestrating agent's fake `tmux`,
/// end to end — the shim script this window writes, run by `sh`, against the
/// real server.
///
/// Driven as a script rather than as a POST because the script IS the part
/// that can be wrong in ways Rust cannot see: a quoting slip in the argv
/// packing, a status read that never fires, a failure that exits 0. Everything
/// above it is already covered by calling it.
#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[tokio::test(flavor = "multi_thread")]
async fn a_live_bridge_answers_the_tmux_shim_and_refuses_a_stranger() {
    let dir = tempfile::tempdir().expect("tempdir");
    let shim = dir.path().join("tmux");
    std::fs::write(
        &shim,
        zerocode_core::agent_teams::shim_script(env_var::PORT, env_var::TOKEN, "tmux"),
    )
    .expect("shim");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    let (state, _events, mut teams, _browser) = BridgeState::new("secret", "browser-secret");
    let (addr, _server) = serve(state, 0).await.expect("serve");
    assert!(addr.ip().is_loopback(), "the bridge must stay on loopback");

    // The window's end: answer the first request, so the shim has something
    // real to print.
    let answering = tokio::spawn(async move {
        let request = teams.recv().await.expect("a request");
        let seen = (
            request.team_id.clone(),
            request.pane.clone(),
            request.pane_token.clone(),
            request.argv.clone(),
        );
        request
            .answer
            .send(zerocode_hookd::TeamAnswer {
                stdout: "%3\n".to_string(),
                stderr: String::new(),
                exit_code: 0,
            })
            .expect("answer");
        seen
    });

    let run = |token: &str, pane_token: &str, port: u16| {
        let shim = shim.clone();
        let token = token.to_string();
        let pane_token = pane_token.to_string();
        tokio::task::spawn_blocking(move || {
            std::process::Command::new("sh")
                .arg(&shim)
                .args(["split-window", "-h", "claude --teammate-mode auto"])
                .env(env_var::PORT, port.to_string())
                .env(env_var::TOKEN, token)
                .env(zerocode_core::agent_teams::TEAM_ID_VAR, "team-9")
                .env(zerocode_core::agent_teams::TEAM_TOKEN_VAR, pane_token)
                // This test itself may run inside a ZeroCode worker pane. Its
                // ambient logical pane outranks TMUX_PANE in the shim, so it
                // must not leak into the child fixture.
                .env_remove(zerocode_core::agent_teams::TEAM_PANE_VAR)
                .env("TMUX_PANE", "%1")
                .output_alone()
                .expect("sh")
        })
    };

    let output = run("secret", "pane-1-secret", addr.port())
        .await
        .expect("join");
    assert!(
        output.status.success(),
        "the shim failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "%3\n");
    let (team, pane, pane_token, argv) =
        tokio::time::timeout(std::time::Duration::from_secs(5), answering)
            .await
            .expect("the bridge should have been reached")
            .expect("join");
    assert_eq!(team, "team-9");
    assert_eq!(pane, "%1");
    assert_eq!(pane_token, "pane-1-secret");
    // The argument with a space in it survived the trip whole — the one thing
    // a hand-rolled encoder gets wrong, and the reason the body is separated
    // by a character no shell can produce.
    assert_eq!(argv, ["split-window", "-h", "claude --teammate-mode auto"]);

    // And the token is the whole authentication. A stranger on loopback gets
    // a refusal the shim turns into a non-zero status, not a pane.
    let stranger = run("guess", "pane-1-secret", addr.port())
        .await
        .expect("join");
    assert!(
        !stranger.status.success(),
        "an unauthenticated tmux succeeded"
    );
    assert!(
        stranger.stdout.is_empty(),
        "a refusal reached the agent as an answer"
    );
    let no_pane_capability = run("secret", "", addr.port()).await.expect("join");
    assert!(
        !no_pane_capability.status.success(),
        "a team request without a pane capability succeeded"
    );
}

/// What the window says beside a yes comes out on stderr and the page's words
/// alone on stdout, from both forms of the browser's shim: an agent cuts those
/// words with filters (`read … | grep`), and the note must not go with them.
#[tokio::test(flavor = "multi_thread")]
async fn a_note_beside_a_browser_answer_comes_out_on_stderr() {
    use zerocode_core::agent_browser::{shim_script, shim_script_powershell};
    const NOTE: &str = "zerocode-browser: 사람인지 묻는 확인이 떠 있습니다\n";
    const WORDS: &str = "제목: 번역\n\n좋은 \u{1f} 아침 %s \\n $(id)\n";
    const POLICY: &[&str] = &["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"];
    let (state, _events, _teams, mut browser) = BridgeState::new("secret", "browser-secret");
    let (addr, _server) = serve(state, 0).await.expect("serve");
    tokio::spawn(async move {
        while let Some(request) = browser.recv().await {
            let _ = request.answer.send(zerocode_hookd::TeamAnswer {
                stdout: WORDS.into(),
                stderr: NOTE.into(),
                exit_code: 0,
            });
        }
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (port, browser, hook) = (env_var::PORT, env_var::BROWSER_TOKEN, env_var::TOKEN);
    let (posix, windows) = (dir.path().join("read.sh"), dir.path().join("read.ps1"));
    std::fs::write(&posix, shim_script(port, browser, hook)).expect("sh");
    let script = shim_script_powershell(port, browser, hook);
    std::fs::write(&windows, format!("\u{feff}{script}")).expect("ps1");
    let forms = if cfg!(windows) {
        vec![("powershell.exe", POLICY, windows)]
    } else {
        vec![("sh", &[][..], posix), ("pwsh", POLICY, windows)]
    };
    let mut ran = 0;
    for (shell, flags, script) in forms {
        let output = tokio::task::spawn_blocking(move || {
            Command::new(shell)
                .args(flags)
                .arg(script)
                .args(["read", "browser-1"])
                .env(port, addr.port().to_string())
                .env(browser, "browser-secret")
                .env(hook, "secret")
                .output_alone()
        });
        // A Mac or a Linux without PowerShell runs the first form alone.
        let Ok(output) = output.await.expect("join") else {
            continue;
        };
        ran += 1;
        let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        assert_eq!(
            (
                output.status.code(),
                said(&output.stdout),
                said(&output.stderr)
            ),
            (Some(0), WORDS.to_string(), NOTE.to_string()),
            "{shell}"
        );
    }
    assert!(ran > 0, "no shell ran the shim");
}

/// The shim's patience must outlast the window's deadline.
///
/// The window answers a request it cannot serve with a sentence an agent can
/// read ("timed out waiting for the window"). If `curl` gave up first, that
/// sentence would be replaced by "could not reach the window" — which means
/// something else entirely, and would send an agent looking for a bridge that
/// was listening the whole time.
///
/// The two constants live in two crates that cannot see each other (the shim's
/// is in `zerocode-core`, which knows nothing of the server). This is the one
/// place both are in scope, so this is where they are held apart.
#[test]
fn the_shim_waits_longer_than_the_window_is_allowed_to_take() {
    let shim = std::time::Duration::from_secs(u64::from(
        zerocode_core::agent_teams::SHIM_DEADLINE_SECONDS,
    ));
    assert!(
        shim > zerocode_hookd::TEAM_DEADLINE,
        "the shim hangs up before the window can refuse: {shim:?} vs {:?}",
        zerocode_hookd::TEAM_DEADLINE
    );
    // A browser press the person is asked about: their card, and the shim past
    // all the bridge gives it.
    let browser = std::time::Duration::from_secs(
        zerocode_core::agent_browser::BROWSER_LONGEST_DEADLINE_SECONDS,
    );
    assert!(
        browser > zerocode_hookd::TEAM_DEADLINE + zerocode_hookd::PERSON_DEADLINE,
        "the browser's shim hangs up on a person who is still answering: {browser:?}"
    );
    // And a `check --wait` gives up before EITHER of them. Three deadlines in a
    // row, and the order is the whole of their meaning: the sleeper first, so
    // an empty inbox answers `{"count":0}` — which the ninth invariant says is
    // a checkpoint, not a failure. If the bridge gave up first the agent would
    // read "timed out waiting for the window", and if the shim gave up before
    // that, "could not reach the window". Three sentences meaning three
    // different things, of which only the first is true.
    let sleeper =
        std::time::Duration::from_secs(u64::from(zerocode_core::orchestration::WAIT_SECONDS));
    assert!(
        sleeper < zerocode_hookd::TEAM_DEADLINE,
        "a waiting check outlasts the bridge, so silence comes back as a \
         timeout instead of an empty inbox: {sleeper:?} vs {:?}",
        zerocode_hookd::TEAM_DEADLINE
    );
    // The same ladder holds PER REQUEST when a caller brings its own budget:
    // the sleeper holds exactly the budget, the bridge adds its grace, the
    // shim adds a bigger grace on the same base. Checked at the widest budget
    // any verb accepts, because that is where an off-by-one would live.
    let bridge_grace = zerocode_hookd::BRIDGE_GRACE;
    let shim_grace = std::time::Duration::from_secs(u64::from(
        zerocode_core::agent_teams::SHIM_WAIT_GRACE_SECONDS,
    ));
    assert!(
        bridge_grace < shim_grace,
        "the bridge outlasts the shim on a budgeted wait: {bridge_grace:?} vs {shim_grace:?}"
    );
    assert!(
        u64::from(zerocode_core::orchestration::WAIT_BUDGET_MAX_MS)
            <= zerocode_hookd::WAIT_BUDGET_CEILING_MS,
        "the ledger accepts a budget the bridge would refuse to hold"
    );
    // And the parsed deadline really rides the argv: a budgeted long-running
    // request stretches the bridge, a plain check does not, and a short verb
    // ignores the flag entirely.
    let request = |argv: &[&str]| {
        let (answer, _wait) = tokio::sync::oneshot::channel();
        zerocode_hookd::TeamRequest::new(
            "team".into(),
            "%1".into(),
            "token".into(),
            argv.iter().map(|word| word.to_string()).collect(),
            answer,
        )
    };
    assert_eq!(
        request(&["check", "--wait", "--timeout-ms", "120000"]).deadline(),
        std::time::Duration::from_millis(120_000) + bridge_grace,
    );
    assert_eq!(
        request(&["check", "--wait"]).deadline(),
        zerocode_hookd::TEAM_DEADLINE,
    );
    assert_eq!(
        request(&["task-list", "--timeout-ms", "120000"]).deadline(),
        zerocode_hookd::TEAM_DEADLINE,
    );
    // An absurd spelling is capped, never held open unchecked.
    assert_eq!(
        request(&["check", "--wait", "--timeout-ms", "999999999"]).deadline(),
        std::time::Duration::from_millis(zerocode_hookd::WAIT_BUDGET_CEILING_MS) + bridge_grace,
    );
    // `ask` blocks with no flag at all: it takes the wait seat, and a
    // budget-less one stretches the bridge to the ledger's own default —
    // whose ceiling the bridge can actually hold.
    assert!(request(&["ask", "--body", "which?"]).reserves_wait_slot());
    assert_eq!(
        request(&["ask", "--body", "which?"]).deadline(),
        std::time::Duration::from_millis(u64::from(
            zerocode_core::orchestration::ASK_BUDGET_DEFAULT_MS
        )) + bridge_grace,
    );
    assert_eq!(
        request(&["ask", "--body", "which?", "--timeout-ms", "1500000"]).deadline(),
        std::time::Duration::from_millis(1_500_000) + bridge_grace,
    );
    // A worker summons waits for launch readiness too — with the ledger's
    // default when no flag was supplied and the caller's budget when it was —
    // and then for the window to word a failure it only knows after the budget
    // (t-76890): the headroom rides on both.
    let report = std::time::Duration::from_millis(u64::from(
        zerocode_core::orchestration::READY_REPORT_HEADROOM_MS,
    ));
    assert!(request(&["worker-start", "--agent", "claude"]).reserves_wait_slot());
    assert_eq!(
        request(&["worker-start", "--agent", "claude"]).deadline(),
        std::time::Duration::from_millis(u64::from(
            zerocode_core::orchestration::READY_TIMEOUT_DEFAULT_MS
        )) + report
            + bridge_grace,
    );
    assert_eq!(
        request(&[
            "worker-start",
            "--agent",
            "claude",
            "--timeout-ms",
            "120000",
        ])
        .deadline(),
        std::time::Duration::from_millis(120_000) + report + bridge_grace,
    );
    // `delegate` is a worker summons that can also hold its answer for the worker's report
    // (t-34501): it takes the wait seat like `worker-start`, waits for readiness by default, and
    // with `--wait` holds exactly the budget it was given.
    let delegating = ["delegate", "--spec", "x", "--agent", "claude"];
    assert!(request(&delegating).reserves_wait_slot());
    assert_eq!(
        request(&delegating).deadline(),
        std::time::Duration::from_millis(u64::from(
            zerocode_core::orchestration::READY_TIMEOUT_DEFAULT_MS
        )) + report
            + bridge_grace,
    );
    assert_eq!(
        request(&[
            "delegate",
            "--spec",
            "x",
            "--agent",
            "claude",
            "--wait",
            "--timeout-ms",
            "300000",
        ])
        .deadline(),
        std::time::Duration::from_millis(300_000)
            + std::time::Duration::from_millis(u64::from(
                zerocode_core::orchestration::READY_TIMEOUT_DEFAULT_MS
            ))
            + report
            + bridge_grace,
    );
    // The ladder of a `delegate --wait --timeout-ms X`, at every X the ledger accepts: the window
    // answers after the preparation (the ready default — `--timeout-ms` is stripped from the inner
    // worker-start) plus X; the bridge must hold longer than that, and the shim longer than the
    // bridge. A bridge that gave up first would hand a coordinator a time-out for a worker that
    // was already standing, and a retry under a new name would make a second one.
    let ready = u64::from(zerocode_core::orchestration::READY_TIMEOUT_DEFAULT_MS);
    for x in [
        u64::from(zerocode_core::orchestration::WAIT_BUDGET_MIN_MS),
        1_000,
        30_000,
        300_000,
        u64::from(zerocode_core::orchestration::WAIT_BUDGET_MAX_MS),
    ] {
        let said = x.to_string();
        let bridge = request(&[
            "delegate",
            "--spec",
            "x",
            "--agent",
            "claude",
            "--wait",
            "--timeout-ms",
            said.as_str(),
        ])
        .deadline();
        let window_latest = std::time::Duration::from_millis(
            ready + x + u64::from(zerocode_core::orchestration::READY_REPORT_HEADROOM_MS),
        );
        let shim = std::time::Duration::from_secs(
            x / 1000
                + u64::from(zerocode_core::agent_teams::SHIM_WAIT_GRACE_SECONDS)
                + u64::from(zerocode_core::orchestration::delegate::WAIT_HEADROOM_MS) / 1000
                + u64::from(zerocode_core::orchestration::READY_REPORT_HEADROOM_MS) / 1000,
        );
        assert!(
            window_latest < bridge && bridge < shim,
            "delegate --wait --timeout-ms {x}: window {window_latest:?} < bridge {bridge:?} < shim {shim:?}"
        );
    }
    // The ledger reads `--timeout-ms=X` exactly as `--timeout-ms X`, so the bridge must too: a
    // bridge that read only the two-word form held a `check --wait --timeout-ms=300000` for the
    // short default and gave up on a wait the window was still keeping.
    for x in ["1000", "30000", "300000", "600000"] {
        for verb in [
            &["check", "--wait"][..],
            &["worker-start", "--agent", "claude"][..],
            &["delegate", "--spec", "x", "--agent", "claude", "--wait"][..],
        ] {
            let spelled = |joined: bool| -> Vec<&str> {
                let mut argv = verb.to_vec();
                if joined {
                    argv.push(Box::leak(format!("--timeout-ms={x}").into_boxed_str()));
                } else {
                    argv.extend(["--timeout-ms", x]);
                }
                argv
            };
            assert_eq!(
                request(&spelled(true)).deadline(),
                request(&spelled(false)).deadline(),
                "{verb:?} --timeout-ms={x} and --timeout-ms {x} hold the bridge for different times"
            );
        }
    }
    assert!(
        u64::from(zerocode_core::orchestration::ASK_BUDGET_MAX_MS)
            <= zerocode_hookd::WAIT_BUDGET_CEILING_MS,
        "the ledger accepts an ask budget the bridge would refuse to hold"
    );
}

/* ---- a post the bridge held too long (t-78634) ----------------------------------- */

/// One whole HTTP request off `stream`: the head, then as many body bytes
/// as it announced.
async fn read_request(stream: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt as _;
    let mut seen = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        if let Some(end) = seen.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&seen[..end]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if seen.len() >= end + 4 + length {
                break;
            }
        }
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => seen.extend_from_slice(&buffer[..read]),
        }
    }
    String::from_utf8_lossy(&seen).into_owned()
}

/// One form field of a request the script posted.
fn field<'a>(request: &'a str, name: &str) -> Option<&'a str> {
    let body = request.split("\r\n\r\n").nth(1)?;
    body.split('&')
        .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
}

const ACCEPTED: &[u8] = b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n";
const REFUSED: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n";

/// A bridge that holds the first `held` posts past the script's budget and
/// answers the rest, telling `seen` every request it read.
async fn holding_bridge(
    held: usize,
) -> (
    u16,
    tokio::sync::mpsc::UnboundedReceiver<String>,
    tokio::task::JoinHandle<()>,
) {
    holding_bridge_answering(held, ACCEPTED).await
}

/// [`holding_bridge`], answering the posts it does not hold with `answer`.
async fn holding_bridge_answering(
    held: usize,
    answer: &'static [u8],
) -> (
    u16,
    tokio::sync::mpsc::UnboundedReceiver<String>,
    tokio::task::JoinHandle<()>,
) {
    use tokio::io::AsyncWriteExt as _;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let (seen, requests) = tokio::sync::mpsc::unbounded_channel();
    let serving = tokio::spawn(async move {
        for number in 0.. {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let seen = seen.clone();
            tokio::spawn(async move {
                let _ = seen.send(read_request(&mut stream).await);
                if number < held {
                    tokio::time::sleep(
                        zerocode_hookd::HOOK_REPLY_BUDGET + std::time::Duration::from_millis(500),
                    )
                    .await;
                } else {
                    let _ = stream.write_all(answer).await;
                }
            });
        }
    });
    (port, requests, serving)
}

const PROMPT_SUBMIT: &str =
    r#"{"hook_event_name":"UserPromptSubmit","session_id":"s-held","prompt":"the briefing"}"#;

/// A bridge held up two seconds — the window under load — is asked again
/// rather than taken for gone: one post was a briefing's whole submission
/// receipt, and three worker launches were rolled back in a day on its
/// loss. The post again carries the same delivery id, its try and the exit
/// the one before gave up with, and the hook still ends inside its budget,
/// leaving no mark of a broken bridge.
#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[tokio::test(flavor = "multi_thread")]
async fn a_post_the_bridge_held_too_long_is_made_again_under_the_same_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_hook_scripts(dir.path()).expect("install");
    let script = dir.path().join("claude-hook.sh");
    let marker = dir.path().join("failures/window-1/term-7");
    let (port, mut requests, serving) = holding_bridge(1).await;
    let env = vec![
        (env_var::PORT, port.to_string()),
        (env_var::TOKEN, "secret".to_string()),
        (env_var::PANE_KEY, "term-7".to_string()),
        (env_var::LAUNCH_TOKEN, "launch-7".to_string()),
        (env_var::EVENT, "UserPromptSubmit".to_string()),
        (
            env_var::DELIVERY_FAILURE_MARKER,
            marker.to_string_lossy().into_owned(),
        ),
    ];
    let started = std::time::Instant::now();
    let output = tokio::task::spawn_blocking(move || run_script(&script, &env, PROMPT_SUBMIT))
        .await
        .expect("join");
    let took = started.elapsed();

    let first = requests.recv().await.expect("the first post");
    let again = requests
        .try_recv()
        .expect("the post the bridge held was never made again: its receipt is gone");
    let id = field(&first, "delivery_id").expect("the first post carries no delivery id");
    assert!(!id.is_empty());
    assert_eq!(field(&again, "delivery_id"), Some(id), "{again}");
    assert_eq!(field(&first, "try"), Some("1"), "{first}");
    assert_eq!(field(&again, "try"), Some("2"), "{again}");
    assert_eq!(field(&again, "gave_up"), Some("28"), "{again}");
    assert!(
        took < zerocode_hookd::HOOK_DELIVERY_BUDGET + std::time::Duration::from_secs(1),
        "the hook held its agent {took:?}"
    );
    assert!(output.status.success(), "hook must never fail its agent");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert!(!marker.exists(), "a held post was marked a broken bridge");
    serving.abort();
}

/// A bridge that holds every post is tried exactly as `hook_tries` lays out,
/// and the hook ends inside its budget whatever the bridge does — and inside
/// the timeout the agent kills its hooks at.
///
/// The hook is timed in two parts, split where the bridge has read its first
/// post (t-136471). What the script does before it — reading stdin, sourcing
/// the endpoint file — is no try and no pause of the plan, so it is held to
/// the margin the agent's timeout keeps for it (`HOOK_TIMEOUT_MARGIN`), and
/// the posts from there to the plan. On CI's macOS runner each of the plan's
/// five waits ends about 0.1 s late, so a stall of half a second before the
/// first post failed a hook whose posts kept their plan.
#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[tokio::test(flavor = "multi_thread")]
async fn a_bridge_that_holds_every_post_costs_the_hook_its_budget_and_no_more() {
    for agent in [AgentKind::Claude, AgentKind::Codex] {
        let (posts, took, before_posting) =
            post_to_a_bridge_that_holds_all(agent, "UserPromptSubmit").await;
        let tries = zerocode_hookd::hook_tries(agent);
        assert!(tries.len() > 1, "{agent:?} is never tried again");
        assert_eq!(posts, tries.len(), "{agent:?}");
        let laid_out = tries
            .iter()
            .map(|one| one.pause + one.budget)
            .sum::<std::time::Duration>();
        assert!(
            laid_out <= zerocode_hookd::HOOK_DELIVERY_BUDGET,
            "{tries:?}"
        );
        assert!(
            laid_out + zerocode_hookd::HOOK_TIMEOUT_MARGIN
                <= zerocode_hookd::install::hook_timeout(agent),
            "{agent:?}: {tries:?}"
        );
        assert!(
            before_posting < zerocode_hookd::HOOK_TIMEOUT_MARGIN,
            "{agent:?} held its agent {before_posting:?} before its first post"
        );
        let posting = took - before_posting;
        assert!(
            posting < laid_out + std::time::Duration::from_secs(1),
            "{agent:?} held its agent {posting:?} from its first post"
        );
        assert!(
            took < zerocode_hookd::install::hook_timeout(agent),
            "{agent:?} held its agent {took:?}, past the timeout it kills its hooks at"
        );
    }
    // Whatever an agent is posted again on, its posts leave its own hook
    // timeout the margin for reading stdin and writing the reply — and a
    // Copilot hook (5 s) is posted once (review t-79535 P3-1).
    for agent in ALL_AGENTS {
        let laid_out = zerocode_hookd::hook_tries(agent)
            .iter()
            .map(|one| one.pause + one.budget)
            .sum::<std::time::Duration>();
        assert!(
            laid_out + zerocode_hookd::HOOK_TIMEOUT_MARGIN
                <= zerocode_hookd::install::hook_timeout(agent),
            "{agent:?}: {laid_out:?}"
        );
    }
}

/// Only the prompt event is posted again (review t-79535 P3-2): the receipt
/// rides it, and a slow bridge must not hold an agent 5 s on every tool call
/// and every turn end. A hook of an agent whose prompt hook carries no
/// receipt is posted once on any event, and that agent's own hook timeout is
/// then never the thing a post again runs into (P3-1: Copilot's, 5 s).
#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[tokio::test(flavor = "multi_thread")]
async fn only_the_prompt_event_of_a_receipt_carrying_agent_is_posted_again() {
    let once = zerocode_hookd::HOOK_REPLY_BUDGET + std::time::Duration::from_secs(1);
    for (agent, event) in [
        (AgentKind::Claude, "PreToolUse"),
        (AgentKind::Claude, "Stop"),
        (AgentKind::Codex, "PostToolUse"),
        (AgentKind::Copilot, "UserPromptSubmit"),
    ] {
        let (posts, took, _) = post_to_a_bridge_that_holds_all(agent, event).await;
        assert_eq!(posts, 1, "{agent:?} {event} was posted again");
        assert!(took < once, "{agent:?} {event} held its agent {took:?}");
    }
    assert_eq!(zerocode_hookd::hook_tries(AgentKind::Copilot).len(), 1);
}

/// Posts a hook of `agent`'s on `event` to a bridge that holds every post:
/// how many reached it, how long the hook held its agent, and how much of
/// that went before the bridge had read its first post.
async fn post_to_a_bridge_that_holds_all(
    agent: AgentKind,
    event: &'static str,
) -> (usize, std::time::Duration, std::time::Duration) {
    let dir = tempfile::tempdir().expect("tempdir");
    install_hook_scripts(dir.path()).expect("install");
    let script = dir.path().join(format!("{}-hook.sh", agent.slug()));
    let (port, mut requests, serving) = holding_bridge(usize::MAX).await;
    let env = vec![
        (env_var::PORT, port.to_string()),
        (env_var::TOKEN, "secret".to_string()),
        (env_var::PANE_KEY, "term-8".to_string()),
        (env_var::EVENT, event.to_string()),
        (env_var::COPILOT_EVENT, event.to_string()),
    ];
    let started = std::time::Instant::now();
    let running = tokio::task::spawn_blocking(move || run_script(&script, &env, PROMPT_SUBMIT));
    // A hook that never posts waits out its agent's timeout here, and its
    // count says so.
    let first = tokio::time::timeout(
        zerocode_hookd::install::hook_timeout(agent),
        requests.recv(),
    )
    .await
    .ok()
    .flatten()
    .map(|_| std::time::Instant::now());
    let output = running.await.expect("join");
    let ended = std::time::Instant::now();
    assert!(output.status.success(), "hook must never fail its agent");
    let mut posts = usize::from(first.is_some());
    while requests.try_recv().is_ok() {
        posts += 1;
    }
    serving.abort();
    (posts, ended - started, first.unwrap_or(ended) - started)
}

/// A post again that the bridge itself refuses (its 503: the window is gone
/// or took nothing) leaves the mark of a delivery that did not arrive, though
/// the first try, which only stopped waiting, did not (review t-79535 P3-3).
#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[tokio::test(flavor = "multi_thread")]
async fn a_post_again_the_bridge_refuses_is_marked_a_delivery_that_did_not_arrive() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_hook_scripts(dir.path()).expect("install");
    let script = dir.path().join("claude-hook.sh");
    let marker = dir.path().join("failures/window-1/term-9");
    let (port, mut requests, serving) = holding_bridge_answering(1, REFUSED).await;
    let env = vec![
        (env_var::PORT, port.to_string()),
        (env_var::TOKEN, "secret".to_string()),
        (env_var::PANE_KEY, "term-9".to_string()),
        (env_var::EVENT, "UserPromptSubmit".to_string()),
        (
            env_var::DELIVERY_FAILURE_MARKER,
            marker.to_string_lossy().into_owned(),
        ),
    ];
    let output = tokio::task::spawn_blocking(move || run_script(&script, &env, PROMPT_SUBMIT))
        .await
        .expect("join");
    assert!(output.status.success(), "hook must never fail its agent");
    let first = requests.recv().await.expect("the first post");
    let again = requests.try_recv().expect("the post was never made again");
    assert_eq!(field(&again, "gave_up"), Some("28"), "{again}");
    assert!(
        marker.exists(),
        "a post again the bridge refused left no mark: {first}"
    );
    serving.abort();
}

/// Two hooks of one pane started in the same second under a process number
/// that came round would be one delivery to the bridge; the id carries the
/// second too (review t-79535 P3-4).
#[cfg_attr(
    not(unix),
    ignore = "the hook script is /bin/sh dialect; Windows installs the .cmd script instead"
)]
#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_id_names_the_process_and_the_second() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_hook_scripts(dir.path()).expect("install");
    let script = dir.path().join("claude-hook.sh");
    let (port, mut requests, serving) = holding_bridge(0).await;
    let env = vec![
        (env_var::PORT, port.to_string()),
        (env_var::TOKEN, "secret".to_string()),
        (env_var::PANE_KEY, "term-10".to_string()),
        (env_var::EVENT, "UserPromptSubmit".to_string()),
    ];
    let output = tokio::task::spawn_blocking(move || run_script(&script, &env, PROMPT_SUBMIT))
        .await
        .expect("join");
    assert!(output.status.success());
    let post = requests.recv().await.expect("the post");
    let id = field(&post, "delivery_id").expect("a delivery id");
    let parts: Vec<&str> = id.split('-').collect();
    assert!(
        parts.len() == 3
            && parts[0] == "p"
            && parts[1..]
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())),
        "{id}"
    );
    serving.abort();
}
