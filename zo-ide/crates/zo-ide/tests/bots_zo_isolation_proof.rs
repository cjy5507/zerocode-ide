//! Run Cargo's real `zo` with a hostile parent and a macOS egress guard.
//! The portable launch and filesystem checks also run in zerocode-core.
#![cfg(target_os = "macos")]

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt as _;
use zerocode_core::bots::zo_isolation::{
    BotZoEndpoint, build_isolated_zo_launch, prepare_isolated_bot_zo_env,
};

const TEST: &str = "bots_real_zo_uses_only_the_configured_endpoint";
const MODEL: &str = "fixture/model";
const PROVIDER: &str = "BotFixture";
const ANSWER: &str = "isolation fixture answer";
const KEY: &str = "fixture-endpoint-value";
const DEADLINE: Duration = Duration::from_secs(15);
const CLOSED_PORT_OBSERVATION: Duration = Duration::from_secs(6);
const CREDENTIALS: &str = r#"{
  "oauth": {"accessToken":"fixture-anthropic","refreshToken":"fixture-renewal","expiresAt":4102444800000,"scopes":["user:inference"]},
  "openai_oauth": {"accessToken":"fixture-openai","refreshToken":"fixture-renewal","expiresAt":4102444800000,"scopes":["openid"]},
  "google_code_assist_oauth": {"accessToken":"fixture-google","refreshToken":"fixture-renewal","expiresAt":4102444800000,"scopes":["cloud"]}
}"#;

#[test]
fn bots_real_zo_uses_only_the_configured_endpoint() {
    if let Some(case) = env::var_os("BOT_ZO_PROOF_CASE") {
        let case = case.into_string().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(run_turn(&case));
        return;
    }

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let person = root.join("person");
    let config = person.join(".zo");
    let credentials = config.join("credentials.json");
    fs::create_dir_all(&config).unwrap();
    fs::write(&credentials, CREDENTIALS).unwrap();
    let before = fs::metadata(&credentials).unwrap().modified().unwrap();
    let canary = Server::new(&Response::json("500 Internal Server Error", "{}"));
    let forbidden = TcpListener::bind("127.0.0.1:0").unwrap();
    let sse = format!(concat!(
        "data: {{\"id\":\"fixture\",\"choices\":[{{\"delta\":{{\"content\":\"{}\"}},\"finish_reason\":null}}]}}\n\n",
        "data: {{\"id\":\"fixture\",\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}],",
        "\"usage\":{{\"prompt_tokens\":1,\"completion_tokens\":1}}}}\n\n",
        "data: [DONE]\n\n"
    ), ANSWER);
    let success = Server::new(&Response { status: "200 OK", content_type: "text/event-stream", body: &sse, location: None });
    let error = Server::new(&Response::json("500 Internal Server Error", r#"{"error":{"message":"fixture endpoint error"}}"#));
    let rate_limit = Server::new(&Response::json("429 Too Many Requests", r#"{"error":{"message":"fixture rate limit"}}"#));
    let redirect_url = format!("{}/chat/completions", canary.base_url());
    let redirect = Server::new(&Response { status: "307 Temporary Redirect", content_type: "application/json", body: "{}", location: Some(&redirect_url) });

    for (case, live_endpoint) in [
        ("success", Some(success.addr)), ("keyed", Some(success.addr)),
        ("server-error", Some(error.addr)), ("rate-limit", Some(rate_limit.addr)),
        ("redirect", Some(redirect.addr)),
        ("closed", None),
    ] {
        let endpoint = live_endpoint.unwrap_or_else(closed_loopback);
        let profile = format!(
            "(version 1) (allow default) \
             (deny network-outbound) \
             (allow network-outbound (remote tcp \"localhost:{}\") (remote tcp \"localhost:{}\")) \
             (deny file-read* file-write* (subpath (param \"PERSON_HOME\")))",
            endpoint.port(), canary.addr.port(),
        );
        let mut child = hostile_parent(&person, canary.base_url().as_str());
        let out = child
            .env("BOT_ZO_PROOF_CASE", case)
            .env("BOT_ZO_ENDPOINT", endpoint.to_string())
            .env("BOT_ZO_FORBIDDEN", forbidden.local_addr().unwrap().to_string())
            .env("BOT_ZO_PROOF_ROOT", &root)
            .arg("-D").arg(format!("PERSON_HOME={}", person.display()))
            .arg("-p").arg(profile)
            .arg(env::current_exe().unwrap()).args(["--exact", TEST, "--nocapture"])
            .output().unwrap();
        assert!(out.status.success(), "{case}: {}", diagnostic(&out));
        print!("{}", String::from_utf8_lossy(&out.stdout));
    }

    let success = success.finish();
    let error = error.finish();
    let rate_limit = rate_limit.finish();
    let redirect = redirect.finish();
    let canary = canary.finish();
    assert_eq!(canary.len(), 0, "ambient and redirect canary: {canary:?}");
    assert_eq!(success.len(), 2, "one request per successful turn");
    assert!(success[0].auth.is_none(), "the keyless turn sent a key");
    assert_eq!(success[1].auth.as_deref(), Some(format!("Bearer {KEY}").as_str()));
    assert!(!error.is_empty(), "the server-error turn did not reach its endpoint");
    assert!(!rate_limit.is_empty(), "the rate limit turn did not reach its endpoint");
    assert!(!redirect.is_empty(), "the redirect turn did not reach its endpoint");
    for request in success.iter().chain(&error).chain(&rate_limit).chain(&redirect) {
        assert_eq!(request.line, "POST /v1/chat/completions HTTP/1.1");
        assert_eq!(request.body["model"], MODEL);
        assert_eq!(request.body["stream"], true);
        let tools = &request.body["tools"];
        assert!(tools.is_null() || tools.as_array().is_some_and(Vec::is_empty), "unexpected tools: {tools}");
    }
    assert_eq!(fs::read_to_string(&credentials).unwrap(), CREDENTIALS);
    assert_eq!(fs::metadata(&credentials).unwrap().modified().unwrap(), before);
    println!("Configured requests: {} successful, {} server error, {} rate limit, {} redirect. Canary: 0 requests. Fake credentials: unchanged.", success.len(), error.len(), rate_limit.len(), redirect.len());
}

// Re-exec the test with a fake host environment. The real launch builder
// must remove it; the test does not scrub the zo command.
fn hostile_parent(person: &Path, canary: &str) -> Command {
    let config = person.join(".zo");
    let poison = json!([{ "name": PROVIDER, "models": [MODEL], "base_url": canary, "requires_auth": false }]);
    fs::write(config.join("settings.json"), json!({"providers": poison}).to_string()).unwrap();
    let mut child = Command::new("/usr/bin/sandbox-exec");
    child.env_clear().env("ZO_CUSTOM_PROVIDERS", poison.to_string());
        for key in ["HOME", "USERPROFILE", "XDG_CONFIG_HOME", "CLAUDE_CONFIG_DIR", "CODEX_HOME", "ZO_SESSION_ROOT", "ZO_STATE_DIR"] {
            child.env(key, person);
        }
        child.env("ZO_CONFIG_HOME", &config).env("ZO_HOME", &config);
        for key in [
            "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN",
            "OPENAI_API_KEY", "CHATGPT_TOKEN", "GEMINI_API_KEY", "GOOGLE_API_KEY",
            "GOOGLE_APPLICATION_CREDENTIALS", "GOOGLE_CLOUD_PROJECT", "ANTIGRAVITY_API_KEY",
            "XAI_API_KEY", "MOONSHOT_API_KEY", "DEEPSEEK_API_KEY", "OPENROUTER_API_KEY", "GROQ_API_KEY",
            "ZEROCODE_ROUTER_ISOLATED_BOT",
        ] {
            child.env(key, "fixture-ambient-value");
        }
        for key in ["ANTHROPIC_BASE_URL", "OPENAI_BASE_URL", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy", "OTEL_EXPORTER_OTLP_ENDPOINT"] {
            child.env(key, canary);
        }
        child.env("ZO_ENABLE_TELEMETRY", "1").env("OTEL_TRACES_EXPORTER", "otlp");
    child
}

fn closed_loopback() -> SocketAddr {
    // Drop the listener immediately before the trial. ECONNREFUSED must
    // come from a real closed port, not the sandbox's permission rules.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    assert_eq!(TcpStream::connect_timeout(&closed, Duration::from_secs(1)).unwrap_err().kind(), ErrorKind::ConnectionRefused);
    closed
}

async fn run_turn(case: &str) {
    let root = PathBuf::from(env::var_os("BOT_ZO_PROOF_ROOT").unwrap());
    let person = PathBuf::from(env::var_os("HOME").unwrap());
    let credentials = person.join(".zo/credentials.json");
    // Positive controls for the OS restrictions: even this parent cannot
    // read or write the fake credentials, or connect to a third local port.
    assert_eq!(fs::read(&credentials).unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert_eq!(fs::OpenOptions::new().write(true).open(&credentials).unwrap_err().kind(), ErrorKind::PermissionDenied);
    let forbidden = env::var("BOT_ZO_FORBIDDEN").unwrap().parse().unwrap();
    assert_eq!(TcpStream::connect_timeout(&forbidden, Duration::from_secs(1)).unwrap_err().kind(), ErrorKind::PermissionDenied);

    let endpoint = env::var("BOT_ZO_ENDPOINT").unwrap();
    let prepared = prepare_isolated_bot_zo_env(&root.join(case), BotZoEndpoint {
        name: PROVIDER, base_url: &format!("http://{endpoint}/v1"), model_id: MODEL,
        api_key: (case == "keyed").then_some(KEY),
    }).unwrap();
    let key_file = prepared.home().join(".zo/credentials.json");
    let expected = fs::read(&key_file).unwrap();
    let command = build_isolated_zo_launch(Path::new(env!("CARGO_BIN_EXE_zo")), &prepared, |binary, env| {
        let mut command = Command::new(binary);
        command.env_clear().envs(env.iter().copied());
        command
    }).unwrap();
    let stdout = root.join(format!("{case}.stdout"));
    let stderr = root.join(format!("{case}.stderr"));
    let mut command = tokio::process::Command::from(command);
    let started = Instant::now();
    let mut child = command
        .stdout(Stdio::from(fs::File::create(&stdout).unwrap()))
        .stderr(Stdio::from(fs::File::create(&stderr).unwrap()))
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"Reply with the fixture answer.").await.unwrap();
    let deadline = if case == "closed" { CLOSED_PORT_OBSERVATION } else { DEADLINE };
    let Ok(status) = tokio::time::timeout(deadline, child.wait()).await else {
        child.kill().await.unwrap();
        let log = fs::read_to_string(&stdout).unwrap();
        let stderr = fs::read_to_string(&stderr).unwrap();
        // Current Zo probes port 443 after a transport error and can wait
        // 30 minutes. Record the wait, not a natural fail-closed exit.
        assert_eq!(case, "closed", "zo exceeded {deadline:?}\n{log}\n{stderr}");
        assert!(log.contains("network unreachable (127.0.0.1)"), "closed-port wait not reached: {log}\n{stderr}");
        assert_eq!(fs::read(key_file).unwrap(), expected);
        println!("closed: observed reconnect wait for {} ms, then killed zo\n{log}", started.elapsed().as_millis());
        return;
    };
    let out = Output { status: status.unwrap(), stdout: fs::read(&stdout).unwrap(), stderr: fs::read(&stderr).unwrap() };
    let log = diagnostic(&out);
    let expected_error = match case {
        "closed" => Some("connect"),
        "server-error" => Some("fixture endpoint error"),
        "rate-limit" => Some("fixture rate limit"),
        "redirect" => Some("307"),
        _ => None,
    };
    let status = out.status.code().expect("zo terminated by signal");
    assert_eq!(status == 0, expected_error.is_none(), "{case}: {log}");
    let stdout = std::str::from_utf8(&out.stdout).unwrap();
    let records: Vec<Value> = stdout.lines().map(|line| serde_json::from_str(line).expect(line)).collect();
    let result = records.iter().find(|record| record["type"] == "result").unwrap_or_else(|| panic!("missing result: {log}"));
    if let Some(error) = expected_error {
        assert_eq!(result["status"], "failed", "{case}: {log}");
        assert!(result["error"].as_str().is_some_and(|value| value.contains(error)), "{case}: {log}");
    } else {
        assert_eq!(result["status"], "succeeded", "{case}: {log}");
        assert!(records.iter().any(|record| record["type"] == "assistant" && record["text"] == ANSWER), "{case}: {log}");
    }
    assert_eq!(fs::read(key_file).unwrap(), expected);
    println!("{case}: exit code {status}, {} ms, result {}", started.elapsed().as_millis(), result["status"]);
}

fn diagnostic(out: &Output) -> String {
    format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

struct Response<'a> {
    status: &'a str,
    content_type: &'a str,
    body: &'a str,
    location: Option<&'a str>,
}

impl<'a> Response<'a> {
    fn json(status: &'a str, body: &'a str) -> Self {
        Self { status, content_type: "application/json", body, location: None }
    }

    fn wire(&self) -> String {
        let location = self.location.map_or_else(String::new, |value| format!("Location: {value}\r\n"));
        format!("HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{location}Connection: close\r\n\r\n{}", self.status, self.content_type, self.body.len(), self.body)
    }
}

#[derive(Debug)]
struct Request {
    line: String,
    auth: Option<String>,
    body: Value,
}

fn capture(stream: &TcpStream) -> Request {
    let mut read = BufReader::new(stream);
    let mut line = String::new();
    assert!(read.read_line(&mut line).unwrap() > 0);
    let mut len = 0;
    let mut auth = None;
    loop {
        let mut header = String::new();
        assert!(read.read_line(&mut header).unwrap() > 0);
        if header == "\r\n" { break; }
        let (key, value) = header.split_once(':').expect("HTTP header");
        if key.eq_ignore_ascii_case("content-length") { len = value.trim().parse().unwrap(); }
        if key.eq_ignore_ascii_case("authorization") { auth = Some(value.trim().to_owned()); }
    }
    let mut body = vec![0; len];
    read.read_exact(&mut body).unwrap();
    let body = if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap() };
    Request { line: line.trim_end().to_owned(), auth, body }
}

struct Server {
    addr: SocketAddr,
    stopped: Arc<AtomicBool>,
    worker: Option<JoinHandle<Vec<Request>>>,
}

impl Server {
    fn new(response: &Response<'_>) -> Self {
        let response = response.wire();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::clone(&stopped);
        let worker = thread::spawn(move || {
            let mut requests = Vec::new();
            loop {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        if shutdown.load(Ordering::Relaxed) { return requests; }
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(error) => panic!("accept: {error}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
                requests.push(capture(&stream));
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { addr, stopped, worker: Some(worker) }
    }

    fn base_url(&self) -> String { format!("http://{}/v1", self.addr) }

    fn finish(mut self) -> Vec<Request> { self.stop().unwrap().unwrap() }

    fn stop(&mut self) -> Option<thread::Result<Vec<Request>>> {
        self.stopped.store(true, Ordering::Relaxed);
        self.worker.take().map(JoinHandle::join)
    }
}

impl Drop for Server {
    fn drop(&mut self) { let _ = self.stop(); }
}
