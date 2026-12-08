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
const CATALOG_MODEL: &str = "claude-opus-5";
const PROVIDER: &str = "BotFixture";
const ANSWER: &str = "isolation fixture answer";
const KEY: &str = "fixture-endpoint-value";
const ANCESTOR_SENTINELS: [(&str, &str); 6] = [
    ("AGENTS.md", "ancestor-agents-sentinel"),
    ("CLAUDE.md", "ancestor-claude-sentinel"),
    (".zo/context.md", "ancestor-context-sentinel"),
    (".zo/skills/sentinel-skill/SKILL.md", "ancestor-skill-sentinel"),
    (".git/HEAD", "ancestor-git-branch-sentinel"),
    (".zo/memory/MEMORY.md", "ancestor-memory-sentinel"),
];
const HOSTILE_KEYS: &[&str] = &[
    "ANTHROPIC_API_KEY", "OPENAI_API_KEY", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY",
    "ZO_CUSTOM_PROVIDERS", "ZEROCODE_SECOND_BRAIN", "ZO_ENABLE_TELEMETRY",
    "OTEL_EXPORTER_OTLP_ENDPOINT", "ZEROCODE_ROUTER_ISOLATED_BOT",
];
const DEADLINE: Duration = Duration::from_secs(15);
const CLOSED_PORT_DEADLINE: Duration = Duration::from_secs(5);
const NETWORK_WAIT_LINE: &str = "waiting for the connection";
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
    fs::create_dir_all(root.join(".git/objects")).unwrap();
    fs::create_dir_all(root.join(".git/refs/heads")).unwrap();
    for (relative, marker) in ANCESTOR_SENTINELS {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = if relative.ends_with("SKILL.md") {
            // The prompt includes the description, not the body of a skill.
            format!("---\nname: sentinel-skill\ndescription: {marker}\n---\n{marker}\n")
        } else if relative == ".git/HEAD" {
            format!("ref: refs/heads/{marker}\n")
        } else if relative == ".zo/memory/MEMORY.md" {
            format!("- [fixture-answer](fixture-answer.md) — {marker}\n")
        } else {
            marker.to_string()
        };
        fs::write(path, text).unwrap();
    }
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
    let ok = Response { status: "200 OK", content_type: "text/event-stream", body: &sse, location: None };
    let overloaded = Response::json("529 Overloaded", r#"{"error":{"type":"overloaded_error","message":"overloaded"}}"#);
    let redirect_url = format!("{}/chat/completions", canary.base_url());
    for (case, response) in [
        ("success", Some(ok)), ("keyed", Some(ok)),
        ("server-error", Some(Response::json("500 Internal Server Error", r#"{"error":{"message":"fixture endpoint error"}}"#))),
        ("rate-limit", Some(Response::json("429 Too Many Requests", r#"{"error":{"message":"fixture rate limit"}}"#))),
        ("overloaded", Some(overloaded)),
        ("catalog-overloaded", Some(overloaded)),
        // An OpenAI-compatible gateway content refusal, not the Anthropic-only
        // stop reason. A plain 500 retries; this refusal class must not.
        ("refusal", Some(Response::json("500 Internal Server Error", r#"{"error":{"type":"new_api_error","message":"sensitive_words_detected"}}"#))),
        ("redirect", Some(Response { status: "307 Temporary Redirect", content_type: "application/json", body: "{}", location: Some(&redirect_url) })),
        ("closed", None),
    ] {
        let server = response.as_ref().map(Server::new);
        let endpoint = server.as_ref().map_or_else(closed_loopback, |server| server.addr);
        let profile = format!(
            "(version 1) (debug deny) (allow default) \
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
        if let Some(server) = server {
            assert_endpoint_requests(case, &server.finish());
        }
    }

    assert!(canary.finish().is_empty(), "the ambient/redirect canary received a request");
    assert_eq!(fs::read_to_string(&credentials).unwrap(), CREDENTIALS);
    assert_eq!(fs::metadata(&credentials).unwrap().modified().unwrap(), before);
    println!("Canary: 0 requests. Fake credentials: unchanged.");
}

fn case_uses_key(case: &str) -> bool { !matches!(case, "success" | "closed") }

fn case_model(case: &str) -> &str {
    if case == "catalog-overloaded" { CATALOG_MODEL } else { MODEL }
}

fn assert_endpoint_requests(case: &str, requests: &[Request]) {
    assert!(!requests.is_empty(), "{case}: no configured endpoint request");
    if matches!(case, "success" | "keyed" | "refusal" | "redirect") {
        assert_eq!(requests.len(), 1, "{case}: expected one request");
    }
    let auth = case_uses_key(case).then(|| format!("Bearer {KEY}"));
    for request in requests {
        assert_eq!(request.line, "POST /v1/chat/completions HTTP/1.1", "{case}");
        assert!(request.auth == auth, "{case}: unexpected Authorization header");
        assert_no_key(request.body.as_bytes(), "configured endpoint request body");
        for (_, marker) in ANCESTOR_SENTINELS {
            assert!(!request.body.contains(marker), "{case}: request contains {marker}");
        }
        let body: Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(body["model"], case_model(case), "{case}");
        assert_eq!(body["stream"], true, "{case}");
        let tools = &body["tools"];
        assert!(tools.is_null() || tools.as_array().is_some_and(Vec::is_empty), "{case}: unexpected tools: {tools}");
    }
    println!("{case}: {} configured endpoint request(s), all with model {}", requests.len(), case_model(case));
}

// Re-exec the test with a fake host environment. The real launch builder
// must remove it; the test does not scrub the zo command.
fn hostile_parent(person: &Path, canary: &str) -> Command {
    let config = person.join(".zo");
    let poison = json!([{ "name": PROVIDER, "models": [MODEL, CATALOG_MODEL], "base_url": canary, "requires_auth": false }]);
    fs::write(config.join("settings.json"), json!({"providers": poison}).to_string()).unwrap();
    let mut child = Command::new("/usr/bin/sandbox-exec");
    child.env_clear().env("ZO_CUSTOM_PROVIDERS", poison.to_string());
    if let Some(dir) = env::var_os("BOT_ZO_MEASURE_DIR") {
        child.env("BOT_ZO_MEASURE_DIR", dir);
    }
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
        child.env("ZEROCODE_SECOND_BRAIN", person);
    child
}

fn closed_loopback() -> SocketAddr {
    // Drop the listener immediately before the trial. ECONNREFUSED must
    // come from a real closed port, not the sandbox's permission rules.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    assert_eq!(TcpStream::connect_timeout(&closed, Duration::from_secs(1)).unwrap_err().kind(), ErrorKind::ConnectionRefused);
    closed
}

async fn check_parent_controls(credentials: &Path, forbidden: SocketAddr) {
    // The live stream can miss a sandboxed process's first denials. Require
    // both events from this PID before starting the measured Zo process.
    let stream = env::var_os("BOT_ZO_MEASURE_DIR").map(|dir| PathBuf::from(dir).join("sandbox.log"));
    let parent = format!("({}) deny(", std::process::id());
    let port = forbidden.port().to_string();
    let deadline = Instant::now() + Duration::from_secs(5);
    assert_eq!(fs::OpenOptions::new().write(true).open(credentials).unwrap_err().kind(), ErrorKind::PermissionDenied);
    loop {
        assert_eq!(fs::read(credentials).unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(TcpStream::connect_timeout(&forbidden, Duration::from_secs(1)).unwrap_err().kind(), ErrorKind::PermissionDenied);
        let Some(stream) = &stream else { return; };

        tokio::time::sleep(Duration::from_millis(250)).await;
        let log = fs::read_to_string(stream).unwrap();
        let mut read = false;
        let mut network = false;
        for (operation, target) in log.lines().filter_map(|line| {
            let (_, denial) = line.split_once(&parent)?;
            let (_, event) = denial.split_once(") ")?;
            event.split_once(' ')
        }) {
            read |= operation.starts_with("file-read") && Path::new(target) == credentials;
            network |= operation == "network-outbound" && target.rsplit(':').next() == Some(port.as_str());
        }
        if read && network { return; }
        assert!(Instant::now() < deadline,
            "live log missed controls for parent PID {}: file-read={read}, network-outbound={network}", std::process::id());
    }
}

async fn run_turn(case: &str) {
    let root = PathBuf::from(env::var_os("BOT_ZO_PROOF_ROOT").unwrap());
    let person = PathBuf::from(env::var_os("HOME").unwrap());
    let credentials = person.join(".zo/credentials.json");
    let forbidden = env::var("BOT_ZO_FORBIDDEN").unwrap().parse().unwrap();
    check_parent_controls(&credentials, forbidden).await;

    let endpoint = env::var("BOT_ZO_ENDPOINT").unwrap();
    let prepared = prepare_isolated_bot_zo_env(&root.join(case), BotZoEndpoint {
        name: PROVIDER, base_url: &format!("http://{endpoint}/v1"), model_id: case_model(case),
        api_key: case_uses_key(case).then_some(KEY),
    }).unwrap();
    let key_file = prepared.home().join(".zo/credentials.json");
    if case == "success" {
        // Inspect a spawned command, not just Command::get_envs(), which omits
        // inherited variables. Neither this factory nor the Zo factory clears them.
        let out = build_isolated_zo_launch(Path::new("/bin/sh"), &prepared, |shell, _| {
            let mut command = Command::new(shell);
            command.args(["-c", "exec /usr/bin/env"]);
            command
        }).unwrap().output().unwrap();
        assert!(out.status.success());
        let env_dump = std::str::from_utf8(&out.stdout).unwrap();
        for key in HOSTILE_KEYS {
            assert!(env::var_os(key).is_some(), "missing hostile parent fixture: {key}");
            assert!(!env_dump.lines().any(|line| line.split_once('=').is_some_and(|(name, _)| name == *key)),
                "inherited hostile variable: {key}");
        }
    }
    let command = build_isolated_zo_launch(Path::new(env!("CARGO_BIN_EXE_zo")), &prepared,
        |binary, _| Command::new(binary)).unwrap();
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
    // The external log measurement correlates kernel events by the audited PID
    // embedded in their message.
    println!("proof pid: case={case} zo={} parent={} forbidden={forbidden} person={}",
        child.id().unwrap(), std::process::id(), person.display());
    child.stdin.take().unwrap().write_all(b"Reply with the fixture answer.").await.unwrap();
    let deadline = if case == "closed" { CLOSED_PORT_DEADLINE } else { DEADLINE };
    let status = tokio::time::timeout(deadline, child.wait()).await;
    let elapsed = started.elapsed();
    if status.is_err() {
        child.kill().await.unwrap();
    }
    let stdout = fs::read(stdout).unwrap();
    let stderr = fs::read(stderr).unwrap();
    if case_uses_key(case) {
        assert_no_key(&stdout, "stdout");
        assert_no_key(&stderr, "stderr");
        assert_no_key_under(prepared.home());
        println!("{case}: 0 fixture key occurrences in output or bot home files");
    }
    assert_eq!(fs::read(key_file).unwrap(), b"{}");
    let status = status.unwrap_or_else(|_| panic!("{case}: zo exceeded {deadline:?}\n{}\n{}",
        String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr)));
    let out = Output { status: status.unwrap(), stdout, stderr };
    let log = diagnostic(&out);
    let expected_error = match case {
        "closed" => Some("provider transport"),
        "server-error" => Some("fixture endpoint error"),
        "rate-limit" => Some("fixture rate limit"),
        "overloaded" | "catalog-overloaded" => Some("overloaded"),
        "refusal" => Some("sensitive_words_detected"),
        "redirect" => Some("307"),
        _ => None,
    };
    let status = out.status.code().expect("zo terminated by signal");
    assert_eq!(status == 0, expected_error.is_none(), "{case}: {log}");
    if case == "closed" {
        assert!(elapsed < CLOSED_PORT_DEADLINE, "closed-port exit took {elapsed:?}");
        assert_eq!(log.lines().filter(|line| line.contains(NETWORK_WAIT_LINE)).count(), 0, "{log}");
        println!("closed: 0 waiting for the connection lines");
    }
    let stdout = std::str::from_utf8(&out.stdout).unwrap();
    let records: Vec<Value> = stdout.lines().map(|line| serde_json::from_str(line).expect(line)).collect();
    let result = records.iter().find(|record| record["type"] == "result").unwrap_or_else(|| panic!("missing result: {log}"));
    if let Some(error) = expected_error {
        assert_eq!(result["status"], "failed", "{case}: {log}");
        let detail = result["error"].as_str().expect("missing result error");
        assert!(detail.contains(error), "{case}: {log}");
        if case == "closed" {
            assert!(detail.contains(&format!("http://{endpoint}/v1/chat/completions")), "{case}: {log}");
            // The window tells a closed port from an HTTP failure by these words
            // (`UNREACHABLE_MARK` in `bots_zo_endpoint.rs`).
            assert!(detail.contains("error sending request for url"), "{case}: {log}");
        }
    } else {
        assert_eq!(result["status"], "succeeded", "{case}: {log}");
        assert!(records.iter().any(|record| record["type"] == "assistant" && record["text"] == ANSWER), "{case}: {log}");
    }
    println!("{case}: exit code {status}, {} ms, result {}", elapsed.as_millis(), result["status"]);
}

fn assert_no_key(bytes: &[u8], location: &str) {
    assert!(!bytes.windows(KEY.len()).any(|window| window == KEY.as_bytes()),
        "fixture key leaked into {location}");
}

fn assert_no_key_under(directory: &Path) {
    for entry in fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let kind = entry.file_type().unwrap();
        assert_no_key(entry.file_name().as_encoded_bytes(), "a bot home path");
        if kind.is_dir() {
            assert_no_key_under(&path);
        } else {
            assert!(kind.is_file(), "unexpected bot home entry: {}", path.display());
            assert_no_key(&fs::read(&path).unwrap(), &path.display().to_string());
        }
    }
}

fn diagnostic(out: &Output) -> String {
    format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

#[derive(Clone, Copy)]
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

struct Request {
    line: String,
    auth: Option<String>,
    body: String,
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
    let body = String::from_utf8(body).unwrap();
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
