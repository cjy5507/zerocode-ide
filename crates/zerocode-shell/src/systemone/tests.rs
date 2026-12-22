//! The wire's honesty: one closed table of failure words, and one road to the
//! socket that carries only the door's bytes. The fake endpoint here is the
//! one every window test that crosses a real socket to System One stands up.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use super::*;

mod latest_request;
mod openai_json;
mod providers;
mod rest_holds;

#[test]
fn the_implicit_test_machine_has_no_personal_settings_or_key_source() {
    let wire = Wire::of_this_machine();
    assert!(
        wire.settings.is_none(),
        "an implicit test wire can read personal settings"
    );
    assert!(matches!(&wire.keys, KeySource::Read { key: None, .. }));
    assert!(
        !wire.armed(),
        "an implicit test wire can ask a live judgment server"
    );
}

/// The version a fake endpoint's answers name as the one that answered: what
/// the real endpoint says for a request that asked the alias — a version, not
/// the alias (docs.typesafe.ai/api; every one of the 3,179 zo rows on this
/// machine that names a version names this one, 2026-09-23).
pub(crate) const ANSWERING_VERSION: &str = "jev-1.13.0";

/// A loopback System One that answers every request it is sent with one
/// status and one body, and remembers each request as it arrived.
pub(crate) struct Endpoint {
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<String>>>,
    /// Raised when the endpoint is dropped: its accept loop leaves, and the
    /// loopback seat closes with it.
    closed: Arc<AtomicBool>,
}

/// How long a dropped endpoint waits on the one connection that wakes its
/// accept loop — a loopback connect, so far past what it takes.
const LEAVING: Duration = Duration::from_millis(200);

/// The route `wire` would put a question to now
/// ([`Provider::route_fingerprint`]) — what a case holds a row's
/// `clientRoute` against (t-53792).
pub(crate) fn route_of(wire: &Wire) -> Option<String> {
    wire.provider()
        .ok()
        .map(|provider| provider.route_fingerprint())
}

impl Drop for Endpoint {
    /// The seat is given back when its test is done. Every endpoint used to
    /// keep listening until the process ended, one open descriptor each and
    /// a thread beside it: a suite of them held 173 at once (2026-09-29), and
    /// the release lane's process may hold 256, so tests that opened a file
    /// or ran `git` failed with "Too many open files".
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect_timeout(&self.addr, LEAVING);
    }
}

impl Endpoint {
    /// Answer `status` with `body`, after `hold_ms` milliseconds each time —
    /// one request at a time, which is what every seat that asks once needs.
    pub(crate) fn serving(status: &'static str, body: String, hold_ms: u64) -> Self {
        Self::listening(
            status,
            Arc::new(move |_: &str| body.clone()),
            hold_ms,
            false,
        )
    }

    /// The same endpoint answering every connection on a thread of its own,
    /// so requests that leave side by side are held side by side — what a
    /// test of a seat that asks in shards needs: on the serial endpoint two
    /// shards held 300 ms each would come back after 600 whether or not the
    /// seat asked them together.
    pub(crate) fn serving_each(status: &'static str, body: String, hold_ms: u64) -> Self {
        Self::listening(status, Arc::new(move |_: &str| body.clone()), hold_ms, true)
    }

    /// An endpoint whose body is chosen by the request it read — head and
    /// body as they arrived — each connection on a thread of its own: what a
    /// walk that asks two different questions of one endpoint needs.
    pub(crate) fn answering_each(
        status: &'static str,
        answer: impl Fn(&str) -> String + Send + Sync + 'static,
        hold_ms: u64,
    ) -> Self {
        Self::listening(status, Arc::new(answer), hold_ms, true)
    }

    /// An endpoint that answers its requests in turn: the first with the
    /// first of `heads`, the second with the second, and every one after the
    /// last with the last — a rate limit that lifts, say (t-198466). The body
    /// is chosen by the request, as [`Self::answering_each`] chooses it.
    pub(crate) fn answering_in_turn(
        heads: &'static [&'static str],
        answer: impl Fn(&str) -> String + Send + Sync + 'static,
        hold_ms: u64,
    ) -> Self {
        Self::listening_in_turn(heads.to_vec(), Arc::new(answer), hold_ms, true)
    }

    fn listening(
        status: &'static str,
        body: Arc<dyn Fn(&str) -> String + Send + Sync>,
        hold_ms: u64,
        each: bool,
    ) -> Self {
        Self::listening_in_turn(vec![status], body, hold_ms, each)
    }

    fn listening_in_turn(
        heads: Vec<&'static str>,
        body: Arc<dyn Fn(&str) -> String + Send + Sync>,
        hold_ms: u64,
        each: bool,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback seat");
        let addr = listener.local_addr().expect("its address");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&seen);
        let closed = Arc::new(AtomicBool::new(false));
        let leaving = Arc::clone(&closed);
        let turns = AtomicUsize::new(0);
        thread::spawn(move || {
            for socket in listener.incoming() {
                if leaving.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(mut socket) = socket else {
                    return;
                };
                let status = heads[turns.fetch_add(1, Ordering::SeqCst).min(heads.len() - 1)];
                let heard = Arc::clone(&heard);
                let body = Arc::clone(&body);
                let mut answer = move || {
                    let request = read_request(&mut socket);
                    let body = body(&request);
                    heard.lock().expect("the record").push(request);
                    if hold_ms > 0 {
                        thread::sleep(Duration::from_millis(hold_ms));
                    }
                    let answer = format!(
                        "{status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(answer.as_bytes());
                    let _ = socket.flush();
                };
                if each {
                    thread::spawn(answer);
                } else {
                    answer();
                }
            }
        });
        Self { addr, seen, closed }
    }

    pub(crate) fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Every request heard so far, head and body, in the order they came.
    pub(crate) fn asked(&self) -> Vec<String> {
        self.seen.lock().expect("the record").clone()
    }

    /// How many requests have been heard so far: the count alone, for a caller
    /// that asks it between every two requests and has no use for the copy.
    pub(crate) fn count(&self) -> usize {
        self.seen.lock().expect("the record").len()
    }
}

/// One whole request off `socket`: the head, then as many body bytes as its
/// `Content-Length` names — a body larger than one read is still one request.
fn read_request(socket: &mut std::net::TcpStream) -> String {
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        let Ok(read) = socket.read(&mut chunk) else {
            break;
        };
        if read == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..read]);
        if request_end(&raw).is_some() {
            break;
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

/// Where the first whole request in `raw` ends — its head, then as many body
/// bytes as its `Content-Length` names — or `None` while it has not all
/// arrived.
fn request_end(raw: &[u8]) -> Option<usize> {
    let head_end = raw.windows(4).position(|four| four == b"\r\n\r\n")? + 4;
    let length = String::from_utf8_lossy(&raw[..head_end])
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    (raw.len() >= head_end + length).then_some(head_end + length)
}

#[test]
fn a_status_is_refused_by_the_one_table_of_words() {
    assert_eq!(token_for(401), UNAUTHORIZED);
    assert_eq!(token_for(422), INVALID_REQUEST);
    assert_eq!(token_for(429), RATE_LIMITED);
    assert_eq!(token_for(529), OVERLOADED);
    // A status the contract does not name keeps its number in the row.
    assert_eq!(token_for(503), "http_503");
    assert_eq!(token_for(500), "http_500");
    assert_eq!(token_for(402), "http_402");
}

#[test]
fn the_shared_provider_keeps_the_existing_jev_route() {
    assert_eq!(
        Provider::jev(SYSTEMONE_MODEL).request_url(),
        format!("{SYSTEMONE_BASE_URL}{SYSTEMONE_PATH}")
    );
}

#[test]
fn an_expired_call_opens_no_socket() {
    let endpoint = Endpoint::serving("HTTP/1.1 200 OK", "{}".to_string(), 0);
    let wire = Wire::at(&endpoint.base(), "test-key", None);
    let settings = JevSettings::from_root(&Value::Null);
    let cleared = door::may_check_key(
        &door::Asking {
            key: true,
            settings: &settings,
            workspace: None,
            sent_today: 0,
        },
        &json!({}),
    )
    .expect("a key check carries no workspace words");

    let provider = wire.provider().expect("provider");
    let prepared = provider.prepare(cleared.into_bytes()).expect("request");
    let (answer, version) = tauri::async_runtime::block_on(wire.ask_once(
        &provider,
        Some("test-key"),
        prepared,
        Instant::now(),
    ));
    assert_eq!(answer, Err(TIMEOUT.to_string()));
    assert_eq!(version, None, "nothing came back");
    assert!(
        endpoint.asked().is_empty(),
        "expiry cannot authorize a POST"
    );
}

/// The window's System One requests carry the door's bytes: the wire's only
/// POST sends a cleared body, and no other product file names the route.
#[test]
fn the_door_is_the_only_road_to_the_wire_in_the_window() {
    let wire = include_str!("../systemone.rs");
    // Up to the test module, not the first test attribute: `at` is test-only
    // and sits above the POST.
    let product = wire
        .split("#[cfg(test)]\npub(crate) mod tests")
        .next()
        .unwrap_or(wire);
    assert_eq!(product.matches(".post(").count(), 1);
    assert!(product.contains("provider.prepare(cleared.into_bytes())"));
    assert!(product.contains(".body(std::mem::take(&mut prepared.body))"));
    assert!(
        !product.contains(".json("),
        "a typed body would skip the door"
    );

    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut pending = vec![src];
    let mut naming = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("a source folder").flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs")
                && std::fs::read_to_string(&path).is_ok_and(|text| text.contains("SYSTEMONE_PATH"))
            {
                naming.push(path);
            }
        }
    }
    let test_file = |path: &Path| path.file_name().is_some_and(|name| name == "tests.rs");
    assert!(
        naming
            .iter()
            .all(|path| path.ends_with("src/systemone.rs") || test_file(path)),
        "the System One route is named outside the window's wire: {naming:?}"
    );
}

/// What the wire hands back names the version that answered — the answer's
/// own `model`, not the alias the request asked for — and the HTTP version it
/// came back over (t-13199), and the one writer every seat's row goes through
/// puts both on the row under the key table's spellings, beside the door's
/// two counts (t-6187). An ask nothing answered names neither, and its row
/// carries no such key: a refusal at the door, and a wall the answer never
/// came back inside. The request itself names the person's pin, whatever
/// the body was built with.
#[test]
fn an_answer_names_its_version_on_the_row_and_an_unanswered_ask_names_none() {
    use zerocode_core::jev::STALL;
    use zerocode_core::jev::door::{REDACTED_LINES_KEY, REQUESTS_KEY};
    use zerocode_core::jev::summary::{HTTP_VERSION, MODEL};

    let home = tempfile::tempdir().expect("a zo home");
    let workspace = tempfile::tempdir().expect("a workspace");
    let settings = home.path().join("settings.json");
    std::fs::write(
        &settings,
        zerocode_core::jev::fixtures::with(
            json!({"smart": {"jevModel": "jev-1.13.0",
                         "jev": {"workspaces": [door::resolved_path(workspace.path())]}}}),
            &[&STALL],
        )
        .to_string(),
    )
    .expect("settings");
    let answer = json!({"model": "jev-1.13.0", "answers": {},
                        "usage": {"input_tokens": 1, "output_tokens": 0}});
    let endpoint = Endpoint::serving("HTTP/1.1 200 OK", answer.to_string(), 0);
    let wire = Wire::at(&endpoint.base(), "test-key", Some(settings.clone()));
    let body = request_body(&json!({"screen": "a quiet pane"}), &json!({}));
    let asked = wire.ask(
        &STALL,
        Some(workspace.path()),
        body.clone(),
        Duration::from_secs(5),
    );
    assert_eq!(asked.spent.model.as_deref(), Some("jev-1.13.0"));
    let mut row = json!({"outcome": "answered"});
    asked.spent.stamp(&mut row);
    assert_eq!(row[MODEL.canonical], json!("jev-1.13.0"));
    assert_eq!(
        row[HTTP_VERSION.canonical],
        json!(version_word(reqwest::Version::HTTP_11)),
        "the loopback endpoint speaks HTTP/1.1"
    );
    assert_eq!(row[REQUESTS_KEY], json!(1));
    assert_eq!(row[REDACTED_LINES_KEY], json!(0));
    assert_eq!(row["inputTokens"], json!(1));
    let sent = endpoint.asked();
    let sent: Value = serde_json::from_str(sent[0].split("\r\n\r\n").nth(1).expect("a body"))
        .expect("the body is JSON");
    assert_eq!(
        sent["model"],
        json!("jev-1.13.0"),
        "the request asked the pin"
    );

    // Refused at the door: no settings consent to nothing, and nothing
    // answered the ask.
    let refused = Wire::at(&endpoint.base(), "test-key", None).ask(
        &STALL,
        Some(workspace.path()),
        body.clone(),
        Duration::from_secs(5),
    );
    assert!(refused.answer.is_err());
    let mut row = json!({"outcome": "not_consented"});
    refused.spent.stamp(&mut row);
    assert_eq!(refused.spent.model, None);
    assert!(row.get(MODEL.canonical).is_none(), "{row}");
    assert!(row.get(HTTP_VERSION.canonical).is_none(), "{row}");

    // Past the wall: an answer that arrives too late is no answer.
    let slow = Endpoint::serving("HTTP/1.1 200 OK", answer.to_string(), 500);
    let late = Wire::at(&slow.base(), "test-key", Some(settings)).ask(
        &STALL,
        Some(workspace.path()),
        body,
        Duration::from_millis(100),
    );
    assert_eq!(late.answer, Err(TIMEOUT.to_string()));
    assert_eq!(late.spent.model, None);
    assert_eq!(
        late.spent.version, None,
        "nothing came back inside the wall"
    );
}

/// A request that left names the client it was put to, whatever came back —
/// an answer, a status, a wall — on the row its seat writes; an ask the door
/// stopped sent nothing and names none (t-53792).
#[test]
fn a_sent_request_names_its_client_whatever_came_back_and_an_unsent_one_names_none() {
    use zerocode_core::jev::STALL;
    use zerocode_core::jev::summary::CLIENT_ROUTE;

    let home = tempfile::tempdir().expect("a zo home");
    let workspace = tempfile::tempdir().expect("a workspace");
    let settings = home.path().join("settings.json");
    std::fs::write(
        &settings,
        zerocode_core::jev::fixtures::with(
            json!({"smart": {"jev": {"workspaces": [door::resolved_path(workspace.path())]}}}),
            &[&STALL],
        )
        .to_string(),
    )
    .expect("settings");
    let answer = json!({"model": ANSWERING_VERSION, "answers": {},
                        "usage": {"input_tokens": 1, "output_tokens": 0}})
    .to_string();
    let body = request_body(&json!({"screen": "a quiet pane"}), &json!({}));
    for (status, hold_ms, wall_ms, came_back) in [
        ("HTTP/1.1 200 OK", 0, 5_000, Ok(())),
        (
            "HTTP/1.1 503 Service Unavailable",
            0,
            5_000,
            Err("http_503"),
        ),
        ("HTTP/1.1 200 OK", 500, 100, Err(TIMEOUT)),
    ] {
        let endpoint = Endpoint::serving(status, answer.clone(), hold_ms);
        let wire = Wire::at(&endpoint.base(), "test-key", Some(settings.clone()));
        let asked = wire.ask(
            &STALL,
            Some(workspace.path()),
            body.clone(),
            Duration::from_millis(wall_ms),
        );
        assert_eq!(
            asked.answer.as_ref().map(|_| ()).map_err(String::as_str),
            came_back
        );
        assert_eq!(asked.spent.requests, 1, "{status}");
        assert!(route_of(&wire).is_some());
        assert_eq!(asked.spent.route, route_of(&wire), "{status} {came_back:?}");
        let mut row = json!({"outcome": "answered"});
        asked.spent.stamp(&mut row);
        assert_eq!(row[CLIENT_ROUTE.canonical], json!(route_of(&wire)), "{row}");
    }

    let endpoint = Endpoint::serving("HTTP/1.1 200 OK", answer, 0);
    let refused = Wire::at(&endpoint.base(), "test-key", Some(settings)).ask(
        &STALL,
        Some(home.path()),
        body,
        Duration::from_secs(5),
    );
    assert_eq!(
        refused.answer,
        Err(Refused::NotConsented.token().to_string())
    );
    assert_eq!(refused.spent, Spent::default(), "no client was asked");
    let mut row = json!({});
    refused.spent.stamp(&mut row);
    assert!(row.get(CLIENT_ROUTE.canonical).is_none(), "{row}");
    assert!(endpoint.asked().is_empty());
}

/// A managed server refuses with one status for several reasons — busy,
/// stopped and restarting all come back `503` — and says which in its body.
/// The row keeps the status as its outcome and, beside it, the server's code
/// ([`SERVER_ERROR_CODE`]): one of [`REFUSAL_CODES`], never the body's own
/// words. Anything else leaves the key off and the status as it came — a word
/// outside them, a sentence, HTML, a body past [`MAX_REFUSAL_BYTES`], a body
/// that broke off or is held back — and a request no server answered, a
/// stopped server's own case, names no server's code. How long a body is
/// waited on is [`refusal_read`]'s, tried on its own below.
#[test]
fn a_refused_request_keeps_the_servers_error_word_beside_its_status() {
    use zerocode_core::jev::STALL;
    use zerocode_core::jev::summary::SERVER_ERROR_CODE;

    let home = tempfile::tempdir().expect("a zo home");
    let workspace = tempfile::tempdir().expect("a workspace");
    let settings = home.path().join("settings.json");
    std::fs::write(
        &settings,
        zerocode_core::jev::fixtures::with(
            json!({"smart": {"jev": {"workspaces": [door::resolved_path(workspace.path())]}}}),
            &[&STALL],
        )
        .to_string(),
    )
    .expect("settings");
    let body = request_body(&json!({"screen": "a quiet pane"}), &json!({}));
    let ask = |base: &str, wall: Duration| {
        Wire::at(base, "test-key", Some(settings.clone())).ask(
            &STALL,
            Some(workspace.path()),
            body.clone(),
            wall,
        )
    };
    let code_of = |spent: &Spent| {
        let mut row = json!({"outcome": token_for(503)});
        spent.stamp(&mut row);
        SERVER_ERROR_CODE
            .read(&row)
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let busy = local_judgment::Error::Busy.token();
    let stopped = local_judgment::Error::ServerStopped.token();
    for (said, code) in [
        (json!({"error": busy}).to_string(), Some(busy)),
        (json!({"error": stopped}).to_string(), Some(stopped)),
        (
            json!({"error": local_judgment::Error::ServerChanged.token()}).to_string(),
            None,
        ),
        (json!({"error": "Service Unavailable"}).to_string(), None),
        (
            "<html><body>503 Service Unavailable</body></html>".to_string(),
            None,
        ),
        (
            json!({"error": busy, "pad": "x".repeat(MAX_REFUSAL_BYTES)}).to_string(),
            None,
        ),
    ] {
        let endpoint = Endpoint::serving("HTTP/1.1 503 Service Unavailable", said.clone(), 0);
        let asked = ask(&endpoint.base(), Duration::from_secs(5));
        assert_eq!(asked.answer, Err(token_for(503)), "{said}");
        assert_eq!(code_of(&asked.spent).as_deref(), code, "{said}");
    }

    let held = MAX_REFUSAL_WAIT * 10;
    for (hold, within) in [(Duration::ZERO, None), (held, Some(held / 2))] {
        let started = std::time::Instant::now();
        let asked = ask(
            &refusing_brokenly(
                "HTTP/1.1 503 Service Unavailable",
                json!({"error": busy}).to_string(),
                hold,
            ),
            Duration::from_secs(5),
        );
        assert_eq!(
            asked.answer,
            Err(token_for(503)),
            "a body held {hold:?} and broken off keeps its status"
        );
        assert_eq!(code_of(&asked.spent), None, "held {hold:?}");
        if let Some(within) = within {
            assert!(
                started.elapsed() < within,
                "a refusal's body held {hold:?} is not waited out"
            );
        }
    }

    let silent = crate::test_host::quiet_ports::QuietPort::silent();
    let asked = ask(&format!("http://{}", silent.addr()), Duration::from_secs(5));
    assert_eq!(asked.answer, Err(TRANSPORT.to_string()));
    assert_eq!(code_of(&asked.spent), None, "no server spoke");
}

/// A managed server whose runtime ended refuses with `503` and
/// `server_restarting` while its restart is planned or loading (t-57772). The
/// row keeps that word as it keeps busy, and a word outside the managed
/// server's codes is still dropped.
#[test]
fn a_restarting_servers_refusal_keeps_its_word_as_busy_does_and_an_unknown_word_is_dropped() {
    use zerocode_core::jev::STALL;
    use zerocode_core::jev::summary::SERVER_ERROR_CODE;

    let home = tempfile::tempdir().expect("a zo home");
    let workspace = tempfile::tempdir().expect("a workspace");
    let settings = home.path().join("settings.json");
    std::fs::write(
        &settings,
        zerocode_core::jev::fixtures::with(
            json!({"smart": {"jev": {"workspaces": [door::resolved_path(workspace.path())]}}}),
            &[&STALL],
        )
        .to_string(),
    )
    .expect("settings");
    let body = request_body(&json!({"screen": "a quiet pane"}), &json!({}));
    let restarting = local_judgment::Error::Restarting.token();
    let busy = local_judgment::Error::Busy.token();
    let words = [restarting, busy, "server_rebooting"];
    let wanted = [Some(restarting), Some(busy), None];
    let mut kept = Vec::new();
    for word in words {
        let endpoint = Endpoint::serving(
            "HTTP/1.1 503 Service Unavailable",
            json!({"error": word}).to_string(),
            0,
        );
        let asked = Wire::at(&endpoint.base(), "test-key", Some(settings.clone())).ask(
            &STALL,
            Some(workspace.path()),
            body.clone(),
            Duration::from_secs(5),
        );
        assert_eq!(asked.answer, Err(token_for(503)), "{word}");
        let mut row = json!({"outcome": token_for(503)});
        asked.spent.stamp(&mut row);
        kept.push(
            SERVER_ERROR_CODE
                .read(&row)
                .and_then(Value::as_str)
                .map(str::to_string),
        );
    }
    let wrong: Vec<&str> = words
        .iter()
        .zip(&kept)
        .zip(wanted)
        .filter(|((_, kept), wanted)| kept.as_deref() != *wanted)
        .map(|((word, _), _)| *word)
        .collect();
    assert_eq!(
        wrong,
        Vec::<&str>::new(),
        "a managed server's refusal word was kept or dropped wrongly: {kept:?}"
    );
}

/// A loopback server that answers its one request with `status` and a `body`
/// that breaks off: the head promises all of it, half of it is sent, and the
/// connection is held for `hold` and then dropped.
fn refusing_brokenly(status: &'static str, body: String, hold: Duration) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback seat");
    let addr = listener.local_addr().expect("its address");
    thread::spawn(move || {
        let Ok((mut socket, _)) = listener.accept() else {
            return;
        };
        read_request(&mut socket);
        let head = format!(
            "{status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            &body[..body.len() / 2]
        );
        let _ = socket.write_all(head.as_bytes());
        let _ = socket.flush();
        thread::sleep(hold);
    });
    format!("http://{addr}")
}

/// A refusal's body is read only while its request's deadline lasts: with
/// time left the whole of a managed server's refusal is read and its code or
/// refusal named; with the deadline already passed not a byte is read and
/// nothing is named — however promptly the body came.
#[test]
fn a_refused_body_is_read_only_while_the_deadline_lasts() {
    let busy = local_judgment::Error::Busy.token();
    let out_of_time = judgment_provider::Refusal::DeadlineBudget.token();
    for (status, code, said, in_time) in [
        (
            "HTTP/1.1 503 Service Unavailable",
            503,
            json!({"error": busy}).to_string(),
            RefusalRead {
                code: Some(busy),
                ..RefusalRead::default()
            },
        ),
        (
            "HTTP/1.1 502 Bad Gateway",
            502,
            json!({"error": local_judgment::Error::Protocol.token(), "refusal": out_of_time})
                .to_string(),
            RefusalRead {
                refusal: Some(out_of_time),
                ..RefusalRead::default()
            },
        ),
    ] {
        for (left, read) in [
            (
                Some(Duration::from_secs(5)),
                RefusalRead {
                    read: said.len(),
                    ..in_time
                },
            ),
            (None, RefusalRead::default()),
        ] {
            let endpoint = Endpoint::serving(status, said.clone(), 0);
            let found = tauri::async_runtime::block_on(async {
                let answer = reqwest::Client::builder()
                    .no_proxy()
                    .build()
                    .expect("a loopback client")
                    .post(endpoint.base())
                    .body("{}")
                    .send()
                    .await
                    .expect("the endpoint answers");
                assert_eq!(answer.status().as_u16(), code);
                let deadline = std::time::Instant::now() + left.unwrap_or_default();
                refusal_read(answer, deadline).await
            });
            assert_eq!(found, read, "{status}: {left:?} left");
        }
    }
}

/// A rate-limited reply in the shape Google's API gives one: the error's
/// details carry an `ErrorInfo` and, among them, the `RetryInfo` that says how
/// long to wait (t-198466).
fn google_refusal(retry_delay: &str) -> String {
    json!({
        "error": {
            "code": 429,
            "message": "the fixture's quota is used up",
            "status": "RESOURCE_EXHAUSTED",
            "details": [
                {
                    "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                    "reason": "RATE_LIMIT_EXCEEDED",
                    "domain": "api.example.com",
                    "retryDelay": "99s",
                },
                {
                    "@type": "type.googleapis.com/google.rpc.RetryInfo",
                    "retryDelay": retry_delay,
                },
            ],
        }
    })
    .to_string()
}

/// What `status`, answered with `body`, leaves of a question asked through a
/// wire with the door open: the whole account, for a case to read.
fn asked_through(status: &'static str, body: String) -> crate::systemone::Asked {
    use zerocode_core::jev::STALL;

    let home = tempfile::tempdir().expect("a zo home");
    let workspace = tempfile::tempdir().expect("a workspace");
    let settings = home.path().join("settings.json");
    std::fs::write(
        &settings,
        zerocode_core::jev::fixtures::with(
            json!({"smart": {"jev": {"workspaces": [door::resolved_path(workspace.path())]}}}),
            &[&STALL],
        )
        .to_string(),
    )
    .expect("settings");
    let endpoint = Endpoint::serving(status, body, 0);
    Wire::at(&endpoint.base(), "test-key", Some(settings)).ask(
        &STALL,
        Some(workspace.path()),
        request_body(&json!({"screen": "a quiet pane"}), &json!({})),
        Duration::from_secs(5),
    )
}

const TOO_MANY: &str = "HTTP/1.1 429 Too Many Requests";

/// The headers say how long to wait in two words, tried in the order the wire
/// names them: `Retry-After` in whole seconds, then `retry-after-ms`. Neither a
/// date (which names an instant this wire has no clock for), nor a fraction, a
/// sign, a unit, a zero or a number too large to count is a hint.
#[test]
fn a_retry_after_header_is_read_in_whole_seconds_and_a_retry_after_ms_header_in_milliseconds() {
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

    let of = |pairs: &[(&'static str, &str)]| {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(
                HeaderName::from_static(name),
                HeaderValue::from_str(value).expect("a header value"),
            );
        }
        retry_hint_in(&headers)
    };
    let date = "Wed, 21 Oct 2026 07:28:00 GMT";
    for (headers, wanted) in [
        (vec![("retry-after", "17")], Some(17_000)),
        (vec![("retry-after", " 17 ")], Some(17_000)),
        (vec![("retry-after", "86400")], Some(86_400_000)),
        (vec![("retry-after-ms", "1500")], Some(1_500)),
        (vec![("retry-after-ms", "1")], Some(1)),
        // The seconds come first, then the milliseconds.
        (
            vec![("retry-after", "3"), ("retry-after-ms", "1500")],
            Some(3_000),
        ),
        // A date is no hint of its own, and leaves the next word to speak.
        (vec![("retry-after", date)], None),
        (
            vec![("retry-after", date), ("retry-after-ms", "1500")],
            Some(1_500),
        ),
        (vec![], None),
        (vec![("retry-after", "0")], None),
        (vec![("retry-after-ms", "0")], None),
        (vec![("retry-after", "1.5")], None),
        (vec![("retry-after", "-3")], None),
        (vec![("retry-after", "+3")], None),
        (vec![("retry-after", "17s")], None),
        (vec![("retry-after", "soon")], None),
        (vec![("retry-after", "")], None),
        (vec![("retry-after-ms", "1.5")], None),
        (vec![("retry-after-ms", "-1")], None),
        // Too large to be counted in milliseconds, or in anything.
        (vec![("retry-after", "18446744073709551615")], None),
        (vec![("retry-after", "99999999999999999999999")], None),
        (vec![("retry-after-ms", "99999999999999999999999")], None),
    ] {
        assert_eq!(of(&headers), wanted, "{headers:?}");
    }
}

/// Google's `RetryInfo` says it as a protobuf duration — seconds with up to
/// nine fractional digits and an `s` — and the wire reads it in whole
/// milliseconds, a part of one counted as a whole one: what it asks is never
/// made shorter. Only the `RetryInfo` among the details speaks for it.
#[test]
fn a_google_retry_delay_is_read_in_milliseconds_and_never_made_shorter() {
    let of = |delay: &str| retry_delay_in(&serde_json::from_str(&google_refusal(delay)).unwrap());
    for (delay, wanted) in [
        ("17s", Some(17_000)),
        ("0.5s", Some(500)),
        ("1.5s", Some(1_500)),
        ("0.001s", Some(1)),
        ("0.0004s", Some(1)),
        ("1.2345s", Some(1_235)),
        ("2.000000001s", Some(2_001)),
        ("3600s", Some(3_600_000)),
        ("0s", None),
        ("0.0s", None),
        ("17", None),
        ("17 s", None),
        ("17m", None),
        ("-1s", None),
        ("+1s", None),
        (".5s", None),
        ("17.s", None),
        ("1e3s", None),
        ("1.2345678901s", None),
        ("soon", None),
        ("", None),
        ("18446744073709551615s", None),
    ] {
        assert_eq!(of(delay), wanted, "{delay:?}");
    }

    let detail = |kind: &str, delay: &str| json!({ "@type": kind, "retryDelay": delay });
    let said = |details: Value| json!({ "error": { "details": details } });
    for (body, wanted) in [
        // A detail of another type says nothing of the wait, however it is shaped.
        (
            said(json!([detail(
                "type.googleapis.com/google.rpc.ErrorInfo",
                "9s"
            )])),
            None,
        ),
        (said(json!([])), None),
        (said(json!({})), None),
        (said(json!("9s")), None),
        (json!({ "error": {} }), None),
        (json!({ "error": "9s" }), None),
        (
            json!({ "details": [detail("google.rpc.RetryInfo", "9s")] }),
            None,
        ),
        (json!([]), None),
        (json!("17s"), None),
        // The type the way a client library may write it.
        (
            said(json!([detail("google.rpc.RetryInfo", "9s")])),
            Some(9_000),
        ),
        // The first of two that reads is the one that counts.
        (
            said(json!([
                detail("type.googleapis.com/google.rpc.RetryInfo", "soon"),
                detail("type.googleapis.com/google.rpc.RetryInfo", "4s"),
            ])),
            Some(4_000),
        ),
        (
            said(json!([{ "@type": "type.googleapis.com/google.rpc.RetryInfo" }])),
            None,
        ),
        (
            said(json!([{ "@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": 5 }])),
            None,
        ),
        (said(json!([{ "retryDelay": "5s" }])), None),
    ] {
        assert_eq!(retry_delay_in(&body), wanted, "{body}");
    }
}

/// A rate-limited request carries the wait its provider asked for, and only
/// that — a number of milliseconds, never a word of the headers or the body:
/// from `Retry-After`, from `retry-after-ms`, or from Google's `RetryInfo`
/// when the headers say none. The answer is the same refusal as ever and the
/// request is still one: the wire does not wait or ask again.
#[test]
fn a_rate_limited_request_carries_the_wait_its_provider_asked_for_and_nothing_else() {
    let limited = token_for(429);
    let date = "Wed, 21 Oct 2026 07:28:00 GMT";
    let headed = |head: &str| -> &'static str {
        Box::leak(format!("{TOO_MANY}\r\n{head}").into_boxed_str())
    };
    for (what, status, body, wanted) in [
        (
            "Retry-After",
            headed("Retry-After: 17"),
            "{}".to_string(),
            Some(17_000),
        ),
        (
            "retry-after-ms",
            headed("retry-after-ms: 1500"),
            "{}".to_string(),
            Some(1_500),
        ),
        (
            "Google, seconds",
            TOO_MANY,
            google_refusal("17s"),
            Some(17_000),
        ),
        (
            "Google, a fraction",
            TOO_MANY,
            google_refusal("0.5s"),
            Some(500),
        ),
        // The headers speak first: the body is not needed for the answer.
        (
            "headers over body",
            headed("Retry-After: 3"),
            google_refusal("17s"),
            Some(3_000),
        ),
        // A date is no hint, and leaves the body to speak.
        (
            "a date",
            headed(&format!("Retry-After: {date}")),
            "{}".to_string(),
            None,
        ),
        (
            "a date, then the body",
            headed(&format!("Retry-After: {date}")),
            google_refusal("17s"),
            Some(17_000),
        ),
        (
            "malformed",
            headed("Retry-After: soon"),
            "{}".to_string(),
            None,
        ),
        ("no hint", TOO_MANY, "{}".to_string(), None),
        (
            "not JSON",
            TOO_MANY,
            "<html>slow down</html>".to_string(),
            None,
        ),
        ("a malformed delay", TOO_MANY, google_refusal("soon"), None),
    ] {
        let asked = asked_through(status, body);
        assert_eq!(asked.answer, Err(limited.clone()), "{what}");
        assert_eq!(asked.spent.requests, 1, "{what}: one request, no retry");
        assert_eq!(asked.spent.retry_after_ms, wanted, "{what}");
        // The ledger's columns are the door's: the wait is the walk's to say.
        let mut row = json!({ "outcome": limited });
        asked.spent.stamp(&mut row);
        assert!(row.to_string().find("etry").is_none(), "{what}: {row}");
    }
}

/// A rate limit's row says which of the provider's quotas was met — the id
/// and the limit Google's `QuotaFailure` gives, every one it names — and no
/// other word of the body: a sentence where an id belongs is left out. The
/// wait is read beside it as ever.
#[test]
fn a_rate_limited_row_names_the_quotas_that_were_met_and_no_other_word_of_the_body() {
    use zerocode_core::jev::summary::QUOTA_MET;

    let refusal = |violations: Value| {
        let mut said: Value = serde_json::from_str(&google_refusal("17s")).expect("a reply");
        said["error"]["details"]
            .as_array_mut()
            .expect("its details")
            .push(json!({
                "@type": "type.googleapis.com/google.rpc.QuotaFailure",
                "violations": violations,
            }));
        said.to_string()
    };
    let met = |id: &str, limit: Value| {
        json!({
            "quotaMetric": "api.example.com/the-fixtures-input-tokens",
            "quotaId": id,
            "quotaDimensions": {"model": "the-fixtures-model"},
            "quotaValue": limit,
        })
    };
    let tokens = "InputTokensPerModelPerMinute-Paid_Tier1";
    for (violations, wanted) in [
        (
            json!([met(tokens, json!("50000"))]),
            Some(format!("{tokens}=50000")),
        ),
        (
            json!([
                met(tokens, json!("50000")),
                met("RequestsPerDay", json!("900"))
            ]),
            Some(format!("{tokens}=50000,RequestsPerDay=900")),
        ),
        (json!([met(tokens, json!(null))]), Some(tokens.to_string())),
        (
            json!([met(tokens, json!("the fixture's many"))]),
            Some(tokens.to_string()),
        ),
        (json!([met("the fixture's quota", json!("5"))]), None),
        (json!([met(&"x".repeat(200), json!("5"))]), None),
        (json!([met("", json!("5"))]), None),
        (json!([{ "subject": "the fixture's project" }]), None),
        (json!([]), None),
        (json!("the fixture's quota"), None),
    ] {
        let what = violations.to_string();
        let asked = asked_through(TOO_MANY, refusal(violations));
        assert_eq!(asked.answer, Err(token_for(429)), "{what}");
        assert_eq!(asked.spent.retry_after_ms, Some(17_000), "{what}");
        let mut row = json!({ "outcome": token_for(429) });
        asked.spent.stamp(&mut row);
        let named = QUOTA_MET.read(&row).and_then(Value::as_str);
        assert_eq!(named, wanted.as_deref(), "{what}");
        assert!(!row.to_string().contains("fixture"), "{row}");
    }
}

/// The hint is read from at most 8 KiB of the body: one that sits past it is
/// not found, and a body of exactly the most is read whole.
#[test]
fn a_rate_limited_body_past_the_bound_names_no_wait() {
    // A whole reply of `size` bytes whose `RetryInfo` is in it, padded out.
    let of_size = |size: usize| {
        let bare = google_refusal("17s");
        let mut said: Value = serde_json::from_str(&bare).expect("a reply");
        said["error"]["pad"] = json!("");
        let pad = size - said.to_string().len();
        said["error"]["pad"] = json!("x".repeat(pad));
        let body = said.to_string();
        assert_eq!(body.len(), size);
        body
    };
    let asked = asked_through(TOO_MANY, of_size(MAX_RETRY_HINT_BYTES));
    assert_eq!(
        asked.spent.retry_after_ms,
        Some(17_000),
        "the whole of the most"
    );
    let asked = asked_through(TOO_MANY, of_size(MAX_RETRY_HINT_BYTES + 1));
    assert_eq!(asked.answer, Err(token_for(429)));
    assert_eq!(asked.spent.retry_after_ms, None, "one byte past it");
    let asked = asked_through(TOO_MANY, of_size(10 * MAX_RETRY_HINT_BYTES));
    assert_eq!(asked.spent.retry_after_ms, None, "far past it");
}

/// Only a rate limit is read for a wait: a refusal of any other status keeps
/// its word and its code as it did, and names no wait, whatever its headers
/// and its body say — and an answer that was given names none either.
#[test]
fn a_status_other_than_429_reads_no_retry_hint() {
    let hinting = |head: &str| -> &'static str {
        Box::leak(format!("{head}\r\nRetry-After: 17\r\nretry-after-ms: 1500").into_boxed_str())
    };
    for (status, word) in [
        ("HTTP/1.1 401 Unauthorized", token_for(401)),
        ("HTTP/1.1 422 Unprocessable Entity", token_for(422)),
        ("HTTP/1.1 500 Internal Server Error", token_for(500)),
        ("HTTP/1.1 503 Service Unavailable", token_for(503)),
        ("HTTP/1.1 529 Overloaded", token_for(529)),
    ] {
        let asked = asked_through(hinting(status), google_refusal("17s"));
        assert_eq!(asked.answer, Err(word.clone()), "{status}");
        assert_eq!(asked.spent.retry_after_ms, None, "{status}");
    }
    let asked = asked_through(hinting("HTTP/1.1 200 OK"), "{}".to_string());
    assert_eq!(asked.spent.retry_after_ms, None, "an answer");
}

/// A rate limit's body is read only while its request's deadline lasts, and
/// no longer than a refusal's body ever is: with time left the delay it names
/// is read; with the deadline already passed not a byte of it is, however
/// promptly it came; and a body held back past [`MAX_REFUSAL_WAIT`] names
/// none and is not waited out. The headers need no body, and say their word
/// whatever the deadline.
#[test]
fn a_rate_limit_body_is_read_only_while_the_deadline_lasts() {
    let said = google_refusal("17s");
    let read = |head: &'static str, body: &str, left: Option<Duration>| {
        let endpoint = Endpoint::serving(head, body.to_string(), 0);
        tauri::async_runtime::block_on(async {
            let answer = reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("a loopback client")
                .post(endpoint.base())
                .body("{}")
                .send()
                .await
                .expect("the endpoint answers");
            let deadline = std::time::Instant::now() + left.unwrap_or_default();
            limit_read(answer, deadline).await.retry_after_ms
        })
    };
    assert_eq!(
        read(TOO_MANY, &said, Some(Duration::from_secs(5))),
        Some(17_000)
    );
    assert_eq!(read(TOO_MANY, &said, None), None, "no time left");
    let headed = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 3";
    assert_eq!(
        read(headed, &said, None),
        Some(3_000),
        "a header needs no time"
    );

    let held = MAX_REFUSAL_WAIT * 10;
    let started = std::time::Instant::now();
    let asked = {
        use zerocode_core::jev::STALL;
        let home = tempfile::tempdir().expect("a zo home");
        let workspace = tempfile::tempdir().expect("a workspace");
        let settings = home.path().join("settings.json");
        std::fs::write(
            &settings,
            zerocode_core::jev::fixtures::with(
                json!({"smart": {"jev": {"workspaces": [door::resolved_path(workspace.path())]}}}),
                &[&STALL],
            )
            .to_string(),
        )
        .expect("settings");
        Wire::at(
            &refusing_brokenly(TOO_MANY, said.clone(), held),
            "test-key",
            Some(settings),
        )
        .ask(
            &STALL,
            Some(workspace.path()),
            request_body(&json!({"screen": "a quiet pane"}), &json!({})),
            Duration::from_secs(5),
        )
    };
    assert_eq!(asked.answer, Err(token_for(429)));
    assert_eq!(asked.spent.retry_after_ms, None, "a body that broke off");
    assert!(
        started.elapsed() < held / 2,
        "a rate limit's body held {held:?} is not waited out"
    );
}

#[test]
fn expiration_before_sending_is_not_recorded_as_real_model_use() {
    use zerocode_core::jev::STALL;

    let home = tempfile::tempdir().expect("a home");
    let workspace = tempfile::tempdir().expect("a workspace");
    let settings = home.path().join("settings.json");
    std::fs::write(
        &settings,
        zerocode_core::jev::fixtures::with(
            json!({"smart": {"jev": {"workspaces": [door::resolved_path(workspace.path())]}}}),
            &[&STALL],
        )
        .to_string(),
    )
    .expect("settings");
    let endpoint = Endpoint::serving("HTTP/1.1 200 OK", "{}".to_string(), 0);
    let wire = Wire::at(&endpoint.base(), "test-key", Some(settings));
    let asked = wire.ask(
        &STALL,
        Some(workspace.path()),
        request_body(&json!({"screen": "fixture"}), &json!({})),
        Duration::ZERO,
    );
    assert_eq!(asked.answer, Err(TIMEOUT.to_string()));
    assert_eq!(asked.spent.requests, 0, "no POST was attempted");
    assert_eq!(asked.spent.route, None, "no route carried a request");
    assert!(endpoint.asked().is_empty());
    let mut row = json!({"at": 1, "outcome": TIMEOUT});
    asked.spent.stamp(&mut row);
    append_rows(&ledger_of(&wire, &STALL).expect("a ledger"), &[row]);
    assert_eq!(latest::read(&wire, 2).state, latest::State::NoneObserved);
}

#[test]
fn shared_and_cached_answers_add_no_new_usage() {
    let sent = Spent {
        decision_rubric: None,
        requests: 1,
        input_tokens: Some(212),
        output_tokens: Some(2),
        ..Spent::default()
    };
    let shared = Spent {
        decision_rubric: None,
        requests: 0,
        ..sent.clone()
    };
    let mut row = json!({});
    shared.stamp(&mut row);
    assert_eq!(row["inputTokens"], json!(0));
}

#[test]
fn the_window_wire_retains_reviewable_evidence_only_when_the_existing_settings_allow_it() {
    use zerocode_core::jev::{AGENT_TOOL, learning::store::Store};
    let home = tempfile::tempdir().expect("a settings home");
    let workspace = tempfile::tempdir().expect("a consented workspace");
    let path = home.path().join("settings.json");
    let mut settings = json!({"smart":{"agentTool":"on","jev":{"enabled":true,
        "labelDrafts":true,"workspaces":[door::resolved_path(workspace.path())]}}});
    settings = zerocode_core::jev::fixtures::selected(settings);
    std::fs::write(&path, settings.to_string()).expect("settings");
    let endpoint = Endpoint::serving(
        "HTTP/1.1 200 OK",
        json!({"model":ANSWERING_VERSION,
        "answers":{"q":{"type":"noul","noul":0.5}},
        "usage":{"input_tokens":10,"output_tokens":0}})
        .to_string(),
        0,
    );
    let wire = Wire::at(&endpoint.base(), "test-key", Some(path.clone()));
    let ask = |context: &str| {
        wire.ask(
            &AGENT_TOOL,
            Some(workspace.path()),
            request_body(
                &json!({"context":context}),
                &json!({"q":{"type":"noul","instructions":"Is this useful?"}}),
            ),
            Duration::from_secs(5),
        )
    };
    let first = ask("first observation");
    assert!(first.answer.is_ok());
    assert_eq!(
        first.spent.input_tokens,
        Some(10),
        "retention is not another billed request"
    );
    let saved = Store::at(home.path()).snapshot().expect("review evidence");
    assert_eq!(saved.cases.len(), 1);
    assert_eq!(
        saved.cases[0].request["state"]["context"],
        "first observation"
    );
    settings["smart"]["jev"]["labelDrafts"] = json!(false);
    std::fs::write(&path, settings.to_string()).expect("disable retention");
    assert!(ask("second observation").answer.is_ok());
    assert_eq!(Store::at(home.path()).snapshot().unwrap().cases.len(), 1);
    settings["smart"]["jev"]["enabled"] = json!(false);
    std::fs::write(&path, settings.to_string()).expect("disable Jev");
    assert!(ask("third observation").answer.is_err());
    assert_eq!(endpoint.asked().len(), 2, "off sends no third request");
}

#[test]
fn a_late_window_answer_rechecks_settings_without_losing_its_actual_bill() {
    use zerocode_core::jev::AGENT_TOOL;
    for change in ["none", "off", "shadow", "global_off", "consent", "model"] {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let path = home.path().join("settings.json");
        let root = zerocode_core::jev::fixtures::selected(
            json!({"smart":{"agentTool":"on","jev":{"enabled":true,
            "workspaces":[door::resolved_path(workspace.path())]}}}),
        );
        std::fs::write(&path, root.to_string()).unwrap();
        let settings = path.clone();
        let endpoint = Endpoint::answering_each(
            "HTTP/1.1 200 OK",
            move |_| {
                let mut root = root.clone();
                match change {
                    "none" => {}
                    "global_off" => root["smart"]["jev"]["enabled"] = json!(false),
                    "consent" => root["smart"]["jev"]["workspaces"] = json!([]),
                    "model" => root["smart"]["jevModel"] = json!("jev-new-pin"),
                    word => root["smart"][AGENT_TOOL.setting] = json!(word),
                }
                std::fs::write(&settings, root.to_string()).unwrap();
                json!({"model":ANSWERING_VERSION,"answers":{},
                "usage":{"input_tokens":7,"output_tokens":3}})
                .to_string()
            },
            0,
        );
        let wire = Wire::at(&endpoint.base(), "test-key", Some(path.clone()));
        let request = || {
            request_body(
                &json!({"context":"settings regression"}),
                &json!({"q":{"type":"noul","instructions":"Is this useful?"}}),
            )
        };
        let asked = wire.ask(
            &AGENT_TOOL,
            Some(workspace.path()),
            request(),
            Duration::from_secs(5),
        );
        assert_eq!(
            asked.answer.is_ok(),
            change == "none",
            "{change}: {asked:?}"
        );
        assert_eq!(
            (
                asked.spent.requests,
                asked.spent.input_tokens,
                asked.spent.output_tokens
            ),
            (1, Some(7), Some(3))
        );
        assert_eq!(asked.spent.model.as_deref(), Some(ANSWERING_VERSION));
        if matches!(change, "global_off" | "consent") {
            assert!(!applies_in_project(&wire, &AGENT_TOOL, workspace.path()));
        }
        if change == "global_off" {
            assert!(!applies(&wire, &AGENT_TOOL));
            assert!(!applies_once_risen(&wire, &AGENT_TOOL));
        }
        if change == "off" {
            let off = wire.ask(
                &AGENT_TOOL,
                Some(workspace.path()),
                request(),
                Duration::from_secs(5),
            );
            assert_eq!(off.spent.requests, 0);
            assert_eq!(
                endpoint.asked().len(),
                1,
                "a disabled feature sends no new request"
            );
        }
    }
}

#[test]
fn a_request_without_usage_leaves_its_bill_unknown() {
    let unknown = Spent {
        decision_rubric: None,
        requests: 1,
        ..Spent::default()
    };
    let mut row = json!({});
    unknown.stamp(&mut row);
    assert_eq!(row["inputTokens"], Value::Null);
}

/// Every request `endpoint` has heard once it has heard `many` of them, or
/// once three seconds have passed: a warm-up's own request is sent from a
/// task of its own, so it lands a moment after the call that asked for it.
fn heard(endpoint: &Endpoint, many: usize) -> Vec<String> {
    let began = std::time::Instant::now();
    while endpoint.asked().len() < many && began.elapsed() < Duration::from_secs(3) {
        thread::sleep(Duration::from_millis(20));
    }
    endpoint.asked()
}

fn walk_settings() -> tempfile::NamedTempFile {
    let file = tempfile::NamedTempFile::new().unwrap();
    let settings = zerocode_core::jev::fixtures::with(
        json!({"smart":{"jev":{"enabled":true, "workspaces":["*"]}}}),
        &[&zerocode_core::jev::BROWSER],
    );
    std::fs::write(file.path(), settings.to_string()).unwrap();
    file
}

#[test]
fn inactive_walks_do_not_open_a_connection_or_use_the_next_warm_up() {
    use zerocode_core::jev::{BROWSER, JevMode, NOTIFY, WALK_USES};

    let file = walk_settings();
    let endpoint = Endpoint::serving("HTTP/1.1 404 Not Found", String::new(), 0);
    let wire = Wire::at(
        &endpoint.base(),
        "test-key",
        Some(file.path().to_path_buf()),
    );
    let mut settings = json!({"smart":{"jev":{"enabled":true, "workspaces":["*"]}}});
    for seat in WALK_USES {
        settings["smart"][seat.setting] = json!(JevMode::Off.key());
    }
    settings["smart"][NOTIFY.setting] = json!(JevMode::On.key());
    for root in [
        json!({"smart":{"jev":{"enabled":false, "workspaces":["*"]}}}),
        json!({"smart":{"jev":{"enabled":true, "workspaces":[]}}}),
        json!({"smart":{"jev":{"enabled":true, "workspaces":["*"], "dailyRequests":0}}}),
        settings.clone(),
    ] {
        std::fs::write(file.path(), root.to_string()).unwrap();
        wire.warm();
    }
    thread::sleep(Duration::from_millis(300));
    assert!(
        endpoint.asked().is_empty(),
        "an inactive screen caused a preconnect"
    );

    settings["smart"][BROWSER.setting] = json!(JevMode::Shadow.key());
    std::fs::write(
        file.path(),
        zerocode_core::jev::fixtures::selected(settings).to_string(),
    )
    .unwrap();
    wire.warm();
    assert_eq!(heard(&endpoint, 1).len(), 1);
}

/// A warm-up is one bare GET of the base — no key, no words — whose only
/// product is the pooled socket the first question rides; and a wire with
/// no key sends none, as it would ask nothing (the same "no key, no socket"
/// the question keeps).
#[test]
fn a_warm_up_sends_one_bare_get_and_a_keyless_wire_sends_none() {
    let settings = walk_settings();
    let endpoint = Endpoint::serving("HTTP/1.1 404 Not Found", String::new(), 0);
    Wire::at(&endpoint.base(), "", Some(settings.path().to_path_buf())).warm();
    thread::sleep(Duration::from_millis(300));
    assert!(endpoint.asked().is_empty(), "no key, no socket");

    Wire::at(
        &endpoint.base(),
        "test-key",
        Some(settings.path().to_path_buf()),
    )
    .warm();
    let asked = heard(&endpoint, 1);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].starts_with("GET / HTTP/1.1"), "{}", asked[0]);
    assert!(
        !asked[0].contains("Authorization") && !asked[0].contains("test-key"),
        "a warm-up carries no key: {}",
        asked[0]
    );
    assert!(
        asked[0].ends_with("\r\n\r\n"),
        "a warm-up carries no body: {}",
        asked[0]
    );
}

/// The doors' warm-up (t-5535) is that same warm-up, reached from a window
/// that is only booting or a pane that is only opening: with a key it opens
/// one socket, and without one it opens none — a door cannot send what a
/// question could not.
#[test]
fn the_doors_warm_up_opens_one_socket_and_none_without_a_key() {
    let settings = walk_settings();
    let endpoint = Endpoint::serving("HTTP/1.1 404 Not Found", String::new(), 0);
    warm_off_thread(Wire::at(
        &endpoint.base(),
        "",
        Some(settings.path().to_path_buf()),
    ));
    thread::sleep(Duration::from_millis(300));
    assert!(endpoint.asked().is_empty(), "no key, no socket");

    warm_off_thread(Wire::at(
        &endpoint.base(),
        "test-key",
        Some(settings.path().to_path_buf()),
    ));
    let asked = heard(&endpoint, 1);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].starts_with("GET / HTTP/1.1"), "{}", asked[0]);
}

/// The second door in a minute sends nothing: the first door's socket is
/// still in the pool, and a GET per door is the cost this saves. The window
/// where that is true is the pool's own ([`POOL_IDLE`]), so the skip and the
/// socket cannot disagree.
#[test]
fn a_second_warm_up_inside_the_pools_idle_window_opens_no_socket() {
    let settings = walk_settings();
    let endpoint = Endpoint::serving("HTTP/1.1 404 Not Found", String::new(), 0);
    Wire::at(
        &endpoint.base(),
        "test-key",
        Some(settings.path().to_path_buf()),
    )
    .warm();
    assert_eq!(
        heard(&endpoint, 1).len(),
        1,
        "the first door opens a socket"
    );

    // A second door, with a wire of its own — what is remembered is the
    // origin's socket, not one wire's idea of it.
    Wire::at(
        &endpoint.base(),
        "test-key",
        Some(settings.path().to_path_buf()),
    )
    .warm();
    thread::sleep(Duration::from_millis(300));
    let asked = endpoint.asked();
    assert_eq!(asked.len(), 1, "a live socket was warmed twice: {asked:?}");
}

/// A request as the placement window's writer files it: named by the worker
/// it placed, the name its later label repeats, and stamped with the words the
/// seat asks (t-6877).
fn placement_request(at: i64) -> serde_json::Value {
    serde_json::json!({"at": at, "placement": format!("placement-{at}"), "outcome": "answered",
           "elapsedMs": 300, "requests": 1, "applied": true,
           "rubricVersion": zerocode_core::jev::PLACEMENT.rubric_version})
}

/// Fills the placement seat's window to its first judgment boundary and
/// returns that boundary. The requests come first, one short of a boundary, so
/// the window's first judgment finds no mark in yet; then the marks the seat's
/// own later facts wrote, each naming the placement it grades and labelled
/// `source`: the three the label said no to (t-6342), enough agreeing ones to
/// bound above its budget with those inside, and today's room beside each.
fn fill_placement_window(
    ledger: &std::path::Path,
    source: zerocode_core::jev::provenance::LabelSource,
) -> i64 {
    use serde_json::json;
    use zerocode_core::jev::PLACEMENT;
    use zerocode_core::jev::promote::{marks_that_can_clear, window_wanted_for};
    use zerocode_core::jev::summary::{JUDGED_EVERY_ROWS, LABEL_SOURCE};

    let wanted = window_wanted_for(&PLACEMENT).expect("placement rises");
    let misses = PLACEMENT.negatives_wanted.expect("placement rises");
    let marks = marks_that_can_clear(&PLACEMENT).expect("a width the budget can be cleared on");
    // Enough requests for every mark to name its own, the count one short of
    // a judgment boundary.
    let asked =
        wanted + marks.saturating_sub(wanted).div_ceil(JUDGED_EVERY_ROWS) * JUDGED_EVERY_ROWS;
    for at in 0..asked as i64 - 1 {
        record_rows(&PLACEMENT, ledger, &[placement_request(at)], at);
    }
    let labels: Vec<serde_json::Value> = (0..marks)
        .map(|n| {
            json!({"at": asked, "label": format!("placement-{n}"), LABEL_SOURCE.canonical: source.token(),
                   "agreed": n >= misses, "baselineAgreed": n % 2 == 0})
        })
        .collect();
    record_rows(&PLACEMENT, ledger, &labels, asked as i64);
    asked as i64
}

/// The placement seat with the marks it really writes: proxies (t-26584, ①).
/// A proxy raises nothing however many it writes (ADR-171), so the boundary
/// judges the window and the seat holds on the proxy line.
#[test]
fn a_placement_seat_holds_on_its_own_proxy_marks() {
    use zerocode_core::jev::PLACEMENT;
    use zerocode_core::jev::promote::{ROSE, Stand, stand_from};
    use zerocode_core::jev::provenance::LabelSource;

    let home = tempfile::tempdir().expect("a zo home");
    let ledger = home.path().join(PLACEMENT.ledger);
    let asked = fill_placement_window(&ledger, LabelSource::Proxy);
    record_rows(&PLACEMENT, &ledger, &[placement_request(asked - 1)], asked);
    let rows = read_rows(&ledger);
    assert!(
        !rows
            .iter()
            .any(|row| row["transition"] == serde_json::json!(ROSE)),
        "proxy marks raised the placement seat"
    );
    assert_eq!(stand_from(&rows), Stand::Recording);
}

/// Executed marks count toward the placement seat, and marks alone do not rise
/// it (t-26584, ①②③④). The seat's own marks were proxies and raised nothing
/// (ADR-171); named executed, they fill the window, and the boundary judges
/// every one of them. A rise also needs the act line's calibration record,
/// the person's pinned bundle and the paired bar (ADR-150, ADR-176), none of
/// which this fixture writes, so the seat holds. The proxy twin above holds
/// the same seat with the same marks withheld from the count.
#[test]
fn executed_marks_count_toward_a_seat_and_do_not_rise_it_alone() {
    use zerocode_core::jev::PLACEMENT;
    use zerocode_core::jev::promote::{ROSE, Stand, marks_that_can_clear, stand_from};
    use zerocode_core::jev::provenance::LabelSource;
    use zerocode_core::jev::summary::agreement_since;

    let home = tempfile::tempdir().expect("a zo home");
    let ledger = home.path().join(PLACEMENT.ledger);
    let marks = marks_that_can_clear(&PLACEMENT).expect("a width the budget can be cleared on");
    let asked = fill_placement_window(&ledger, LabelSource::Executed);
    assert_eq!(
        stand_from(&read_rows(&ledger)),
        Stand::Recording,
        "marks alone do not fill the window"
    );

    // The row that lands on the boundary: the writer judges the window, and
    // every executed mark is in the count it judged.
    record_rows(&PLACEMENT, &ledger, &[placement_request(asked - 1)], asked);
    let rows = read_rows(&ledger);
    let counted = agreement_since(&rows, i64::MIN);
    assert_eq!(counted.compared, marks, "every executed mark counts");
    assert_eq!(counted.proxied, 0, "none of them is withheld");
    assert!(
        !rows
            .iter()
            .any(|row| row["transition"] == serde_json::json!(ROSE)),
        "marks alone raised the seat"
    );
    assert_eq!(stand_from(&rows), Stand::Recording);
}

/// zo's client keeps its own copy of the codes a managed server refuses with,
/// because it does not depend on local-judgment; the copy is held to the
/// window's, word for word and in order, so a renamed code cannot be lost on
/// one side only (t-55423).
#[test]
fn zo_keeps_the_windows_refusal_codes_word_for_word() {
    let zo = include_str!("../../../../zo-ide/crates/api/src/systemone.rs");
    assert_eq!(codes(zo), super::REFUSAL_CODES);
    let code = super::REFUSAL_CODES[1];
    let renamed = zo.replace(&format!("\"{code}\""), &format!("\"{code}_renamed\""));
    assert_ne!(
        codes(&renamed),
        super::REFUSAL_CODES,
        "a code renamed on zo's side only is caught"
    );
}

/// The quoted words of the line in `text` that declares `REFUSAL_CODES`.
fn codes(text: &str) -> Vec<&str> {
    text.lines()
        .find(|line| line.starts_with("const REFUSAL_CODES:"))
        .expect("zo's client names the codes it keeps")
        .split('"')
        .skip(1)
        .step_by(2)
        .collect()
}

/// Which connection a question rides (t-13199).
mod socket;

#[test]
fn a_builtin_edit_with_the_same_mode_invalidates_the_windows_pending_response() {
    use zerocode_core::jev::{JevMode, PLACEMENT, builtin};
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    let mut root = serde_json::json!({"smart":{
        "jev":{"enabled":true,"workspaces":[folder.path().to_string_lossy()]},
        (PLACEMENT.setting):JevMode::On.key()
    }});
    root = zerocode_core::jev::fixtures::selected(root);
    std::fs::write(&path, root.to_string()).unwrap();
    let wire = Wire::at("http://127.0.0.1:9", "fixture-key", Some(path.clone()));
    let allowed = JevSettings::from_root(&root).resolved();
    assert!(wire.response_is_current(&PLACEMENT, Some(folder.path()), &allowed, JevMode::On));
    root["smart"][builtin::SETTING] =
        serde_json::json!({(PLACEMENT.id):{"question":"A changed question","mode":"on"}});
    std::fs::write(&path, root.to_string()).unwrap();
    assert!(!wire.response_is_current(&PLACEMENT, Some(folder.path()), &allowed, JevMode::On));
    let spent = Spent {
        decision_rubric: Some(1 << 31),
        ..Spent::default()
    };
    let mut row = serde_json::json!({});
    spent.stamp(&mut row);
    assert_eq!(row[builtin::RUBRIC_KEY], 1_u32 << 31);
}
