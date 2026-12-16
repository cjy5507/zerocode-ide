//! The phone link's TLS road: a private LAN address of this machine, or
//! 127.0.0.1 behind a relay the person runs. One road serves at a time — this
//! one, or the window's Tailscale road — and the person turns one off before
//! the other comes up.
//!
//! Each start makes a memory book of its own, so what a phone pairs or is
//! granted here is written nowhere and ends with the road. A start waits on
//! the person's certificate pick; turning the road off meanwhile, or the
//! window closing, cancels it, and a pick that finishes after that brings
//! nothing up.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::server::{self, Core, Window};
use super::tls;

// The pane's five words for a road that did not open.
/// The mode, origin or bind address is wrong, or they do not agree.
pub(super) const ADDRESS: &str = "tls-address";
/// No certificate could be read, or it does not fit the origin.
pub(super) const CERTIFICATE: &str = "tls-certificate";
/// The address could not be listened on.
pub(super) const LISTEN: &str = "tls-listen";
/// The person cancelled, turned the road off, or the window is closing.
pub(super) const CANCELLED: &str = "tls-cancelled";
/// A road serves or opens already, or the file panel stands open.
pub(super) const BUSY: &str = "tls-busy";

/// How long a connection has to finish its TLS handshake.
pub(super) const HANDSHAKE_WAIT: Duration = Duration::from_secs(10);

/// One of [`tls::open`]'s codes, as one of the pane's five words. Nothing of
/// the path, the key or the error underneath goes further.
pub(super) fn ui_code(code: &str) -> &'static str {
    match code {
        tls::MODE_INVALID | tls::ORIGIN_INVALID | tls::BIND_INVALID | tls::ADDRESS_MISMATCH => {
            ADDRESS
        }
        tls::PICK_CANCELLED => CANCELLED,
        tls::PICK_BUSY => BUSY,
        tls::BIND_FAILED => LISTEN,
        _ => CERTIFICATE,
    }
}

/// A TLS road that serves, as the person's commands read it.
#[derive(Clone)]
pub(super) struct Serving {
    pub(super) mode: &'static str,
    /// `https://host[:port]`.
    pub(super) origin: String,
    pub(super) core: Arc<Core>,
    /// The phone app's road: what its status and QR read while it serves.
    pub(super) app: Option<Arc<super::app::Live>>,
}

/// A phone app road's whole work: its direct seat and its relay, ended
/// together when dropped.
pub(super) type Task = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

enum State {
    Off,
    /// A start is picking its certificate; the number names that start.
    Opening(u64),
    On(Serving, tauri::async_runtime::JoinHandle<()>),
    /// The window's close ended the phone app's road: nothing serves, and
    /// nothing will. Its core, closed, waits here for the window's clean
    /// exit to seal its book ([`Roads::seal_at_clean_exit`]), until a change
    /// in its phones' trust or the person's off takes it.
    AppClosed(Option<Arc<Core>>),
}

/// The window's close ended the phone app's road, so a change in its
/// phones' trust has no book left to take it ([`Roads::serving_unless_app_closed`]).
pub(super) struct AppClosed;

/// What turning the TLS road off found.
pub(super) enum Off {
    /// No TLS road served or opened.
    Already,
    /// A road stopped, or a start was cancelled. A pairing that waited is
    /// named, for the window to close its card.
    Stopped(Option<String>),
}

pub(super) struct Roads {
    state: Mutex<State>,
    starts: AtomicU64,
    /// The window is closing: no start brings a road up any more.
    closing: AtomicBool,
}

pub(super) static ROADS: Roads = Roads::new();

impl Roads {
    pub(super) const fn new() -> Self {
        Self {
            state: Mutex::new(State::Off),
            starts: AtomicU64::new(0),
            closing: AtomicBool::new(false),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A start's first step: the TLS road is off and the window open.
    /// Answers the number that names this start.
    pub(super) fn begin(&self) -> Result<u64, &'static str> {
        if self.closing.load(Ordering::SeqCst) {
            return Err(CANCELLED);
        }
        let mut state = self.state();
        if !matches!(*state, State::Off) {
            return Err(BUSY);
        }
        let start = self.starts.fetch_add(1, Ordering::SeqCst) + 1;
        *state = State::Opening(start);
        Ok(start)
    }

    /// A start that did not open gives its place back, unless it lost it.
    pub(super) fn abandon(&self, start: u64) {
        let mut state = self.state();
        if matches!(*state, State::Opening(standing) if standing == start) {
            *state = State::Off;
        }
    }

    /// A start's last step: serve `endpoint` with a new memory book — unless
    /// the road was turned off meanwhile, or the window began to close. Then
    /// the socket closes here and the start is cancelled.
    pub(super) fn finish(
        &self,
        start: u64,
        mode: &'static str,
        endpoint: tls::Endpoint,
        window: Arc<dyn Window>,
    ) -> Result<(), &'static str> {
        let mut state = self.state();
        let ours = matches!(*state, State::Opening(standing) if standing == start);
        if !ours || self.closing.load(Ordering::SeqCst) {
            if ours {
                *state = State::Off;
            }
            return Err(CANCELLED);
        }
        let tls::Endpoint {
            listener,
            acceptor,
            origin,
            authority,
        } = endpoint;
        let core = Arc::new(Core::tls(
            mode,
            origin.clone(),
            authority,
            server::PAIR_WAIT,
        ));
        let task = tauri::async_runtime::spawn(serve_tls(
            listener,
            acceptor,
            mode,
            Arc::clone(&core),
            window,
        ));
        *state = State::On(
            Serving {
                mode,
                origin,
                core,
                app: None,
            },
            task,
        );
        Ok(())
    }

    /// A phone app start's last step: `arm` writes the road down and `task`
    /// serves — unless the road was turned off meanwhile, or the window began
    /// to close. Then nothing is armed and `task` is dropped unstarted. An
    /// arm that fails leaves the road off.
    pub(super) fn finish_app(
        &self,
        start: u64,
        serving: Serving,
        task: Task,
        arm: impl FnOnce() -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        let mut state = self.state();
        let ours = matches!(*state, State::Opening(standing) if standing == start);
        if !ours || self.closing.load(Ordering::SeqCst) {
            if ours {
                *state = State::Off;
            }
            return Err(CANCELLED);
        }
        if let Err(word) = arm() {
            *state = State::Off;
            return Err(word);
        }
        let task = tauri::async_runtime::spawn(task);
        *state = State::On(serving, task);
        Ok(())
    }

    /// The TLS road that serves, if one does.
    pub(super) fn serving(&self) -> Option<Serving> {
        match &*self.state() {
            State::On(serving, _) => Some(serving.clone()),
            _ => None,
        }
    }

    /// [`Self::serving`], read for a change in a phone's trust: once the
    /// window's close has ended the phone app's road, that and not "none",
    /// so the change is never taken for the Tailscale road's. The change
    /// takes that road's closed core with it, under the road's own lock, so
    /// the window's clean exit seals no book whose trust it ends.
    pub(super) fn serving_unless_app_closed(&self) -> Result<Option<Serving>, AppClosed> {
        match &mut *self.state() {
            State::On(serving, _) => Ok(Some(serving.clone())),
            State::AppClosed(closed) => {
                *closed = None;
                Err(AppClosed)
            }
            _ => Ok(None),
        }
    }

    /// A TLS road serves or opens.
    pub(super) fn engaged(&self) -> bool {
        !matches!(*self.state(), State::Off | State::AppClosed(_))
    }

    /// [`Self::turn_off_with`], with nothing after.
    #[cfg(test)]
    pub(super) fn turn_off(&self) -> Off {
        self.turn_off_with(|| {})
    }

    /// Turn the TLS road off: a start still picking is cancelled; a road
    /// that serves stops accepting, drops every connection and closes its
    /// book, so no token or grant of it opens anything again. Then `after`
    /// runs before any start may arm again: the person's off is written
    /// down where no new start lands in between.
    pub(super) fn turn_off_with(&self, after: impl FnOnce()) -> Off {
        self.stop(false, after)
    }

    /// The window is closing: the road goes off and stays off. A phone app
    /// road it ends is remembered as ended
    /// ([`Self::serving_unless_app_closed`]), and its core, closed, is kept
    /// for the window's clean exit to seal ([`Self::seal_at_clean_exit`]);
    /// a second close keeps it as the first left it.
    pub(super) fn shut_for_exit(&self) -> Off {
        self.closing.store(true, Ordering::SeqCst);
        self.stop(true, || {})
    }

    /// The window's clean exit, its last step: the phone app road its close
    /// ended has its book sealed as the window left it
    /// ([`Core::seal_closed`]) — the one seal its phones come back under as
    /// they were, which a close that never gets here, the person's off and
    /// a change in their trust never leave. Once, and under the road's own
    /// lock, so an off or a change after it takes that seal away again.
    pub(super) fn seal_at_clean_exit(&self) {
        let mut state = self.state();
        if let State::AppClosed(closed) = &mut *state
            && let Some(core) = closed.take()
        {
            core.seal_closed();
        }
    }

    /// The window's whole close, as a clean exit runs it:
    /// [`Self::shut_for_exit`], then [`Self::seal_at_clean_exit`].
    #[cfg(test)]
    pub(super) fn shut(&self) -> Off {
        let off = self.shut_for_exit();
        self.seal_at_clean_exit();
        off
    }

    /// Turn the road off, then `after`, under the road's own lock. The
    /// window's close (`shut_for_exit`) keeps the core of the phone app road
    /// it ends for the clean exit to seal, and a second close keeps it
    /// still; the person's off takes it before `after`, so nothing seals the
    /// book after the off.
    fn stop(&self, shut: bool, after: impl FnOnce()) -> Off {
        let mut state = self.state();
        let was = std::mem::replace(&mut *state, State::Off);
        let off = match was {
            State::Off => Off::Already,
            State::AppClosed(closed) => {
                *state = State::AppClosed(closed.filter(|_| shut));
                Off::Already
            }
            State::Opening(_) => Off::Stopped(None),
            State::On(serving, task) => {
                task.abort();
                let waited = serving.core.close();
                if shut && serving.app.is_some() {
                    *state = State::AppClosed(Some(serving.core));
                }
                Off::Stopped(waited)
            }
        };
        after();
        off
    }
}

/// Accept on a TLS road. A peer the mode does not take is dropped before any
/// TLS, and so is one past the connection limit; the rest finish a handshake
/// in time and reach the phone router. Ending this task ends every
/// connection it holds.
pub(super) async fn serve_tls(
    listener: std::net::TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
    mode: &'static str,
    core: Arc<Core>,
    window: Arc<dyn Window>,
) {
    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
        return;
    };
    let slots = Arc::new(tokio::sync::Semaphore::new(super::MAX_CONNECTIONS));
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else {
                    tokio::time::sleep(super::ACCEPT_REST).await;
                    continue;
                };
                if !tls::peer_allowed(mode, peer.ip()) {
                    continue;
                }
                let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
                    continue;
                };
                let acceptor = acceptor.clone();
                let core = Arc::clone(&core);
                let window = Arc::clone(&window);
                connections.spawn(async move {
                    let handshake = tokio::time::timeout(HANDSHAKE_WAIT, acceptor.accept(stream));
                    if let Ok(Ok(stream)) = handshake.await {
                        server::serve_seat(stream, core, window).await;
                    }
                    drop(permit);
                });
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::instruction::Unready;
    use super::super::server::{
        Hosts, InstructOutcome, Instructable, PaneView, Request, StatusView,
    };
    use super::*;
    use rustls_pki_types::{CertificateDer, ServerName};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    const NAME: &str = "phone.example.test";

    /// This PC, as a test reads it: the pairing cards it was shown and
    /// closed, and the words it handed to an agent.
    #[derive(Default)]
    struct Pc {
        cards: Mutex<Vec<Card>>,
        closed: Mutex<Vec<String>>,
        sent: Mutex<Vec<String>>,
    }

    /// A pairing card as the PC was shown it.
    #[derive(Debug, Clone)]
    struct Card {
        id: String,
        name: String,
        mode: String,
        match_code: String,
    }

    impl Window for Pc {
        fn now_ms(&self) -> i64 {
            1_000
        }
        fn status(&self) -> StatusView {
            StatusView {
                version: "9.9.9".into(),
                name: "Fixture".into(),
            }
        }
        fn panes(&self) -> Vec<PaneView> {
            Vec::new()
        }
        fn instructable(&self) -> Vec<Instructable> {
            vec![Instructable {
                view: PaneView {
                    id: "term-4".into(),
                    agent: "claude".into(),
                    name: "checkout-a".into(),
                    task: None,
                    group: "idle",
                    waiting: None,
                    since_ms: 900,
                    question: None,
                },
                seat: "seat-4".into(),
                identity: "seat-4".into(),
            }]
        }
        fn instruct_seat(&self, pane_id: &str) -> Result<String, Unready> {
            if pane_id == "term-4" {
                Ok("seat-4".into())
            } else {
                Err(Unready::NotFound)
            }
        }
        fn instruct(&self, _pane_id: &str, _seat: &str, prompt: String) -> InstructOutcome {
            self.sent.lock().unwrap().push(prompt);
            InstructOutcome::Accepted
        }
        fn pair_request(&self, id: &str, name: &str, mode: &str, match_code: &str) {
            self.cards.lock().unwrap().push(Card {
                id: id.into(),
                name: name.into(),
                mode: mode.into(),
                match_code: match_code.into(),
            });
        }
        fn pair_closed(&self, id: &str) {
            self.closed.lock().unwrap().push(id.into());
        }
    }

    /// A seat of `mode` on a free loopback port, for `NAME` on that port.
    fn seat(mode: &str, cert: &tls::TestCert) -> (tls::Endpoint, u16) {
        let port = tls::free_loopback_port();
        let endpoint = tls::open_with_bundle(
            mode,
            &format!("https://{NAME}:{port}"),
            &format!("127.0.0.1:{port}"),
            cert.bundle().as_bytes(),
        )
        .expect("a seat");
        (endpoint, port)
    }

    /// A road of `mode` serving on its own task, as `Roads::finish` serves
    /// one, with a pairing wait of `wait`.
    fn serve(
        mode: &'static str,
        cert: &tls::TestCert,
        wait: Duration,
    ) -> (Arc<Core>, Arc<Pc>, u16, tokio::task::JoinHandle<()>) {
        let (endpoint, port) = seat(mode, cert);
        let core = Arc::new(Core::tls(
            mode,
            endpoint.origin.clone(),
            endpoint.authority.clone(),
            wait,
        ));
        let pc = Arc::new(Pc::default());
        let window: Arc<dyn Window> = pc.clone();
        let task = tokio::spawn(serve_tls(
            endpoint.listener,
            endpoint.acceptor,
            mode,
            Arc::clone(&core),
            window,
        ));
        (core, pc, port, task)
    }

    /// One request over TLS to `at`, trusting only the test CA: its status
    /// and JSON body. `head` is the request line and headers; the body's
    /// length is added.
    async fn ask(
        at: std::net::SocketAddr,
        ca: CertificateDer<'static>,
        head: String,
        body: String,
    ) -> (u16, serde_json::Value) {
        let tcp = tokio::net::TcpStream::connect(at).await.expect("connect");
        let name = ServerName::try_from(NAME).expect("server name");
        let mut stream = tls::test_connector(&ca)
            .connect(name, tcp)
            .await
            .expect("handshake");
        let request = format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        stream.write_all(request.as_bytes()).await.expect("write");
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer).await;
        let text = String::from_utf8_lossy(&answer);
        let status = text
            .split(' ')
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap_or(0);
        let json = text
            .split_once("\r\n\r\n")
            .and_then(|(_, body)| serde_json::from_str(body).ok())
            .unwrap_or(serde_json::Value::Null);
        (status, json)
    }

    fn local(port: u16) -> std::net::SocketAddr {
        std::net::SocketAddr::from(([127, 0, 0, 1], port))
    }

    /// The next pairing card the PC was shown, waiting up to five seconds.
    async fn card(pc: &Pc, seen: usize) -> Card {
        for _ in 0..500 {
            if let Some(card) = pc.cards.lock().unwrap().get(seen) {
                return card.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no pairing card");
    }

    fn word(answer: &(u16, serde_json::Value)) -> (u16, &str) {
        (answer.0, answer.1["error"].as_str().unwrap_or_default())
    }

    #[test]
    fn every_open_failure_is_one_of_the_panes_five_words() {
        for (code, word) in [
            (tls::MODE_INVALID, ADDRESS),
            (tls::ORIGIN_INVALID, ADDRESS),
            (tls::BIND_INVALID, ADDRESS),
            (tls::ADDRESS_MISMATCH, ADDRESS),
            (tls::PICK_CANCELLED, CANCELLED),
            (tls::PICK_BUSY, BUSY),
            (tls::PICK_FAILED, CERTIFICATE),
            (tls::FILE_UNREADABLE, CERTIFICATE),
            (tls::FILE_TOO_LARGE, CERTIFICATE),
            (tls::BUNDLE_INVALID, CERTIFICATE),
            (tls::CERT_INVALID, CERTIFICATE),
            (tls::NAME_MISMATCH, CERTIFICATE),
            (tls::KEY_INVALID, CERTIFICATE),
            (tls::KEY_MISMATCH, CERTIFICATE),
            (tls::SETUP_FAILED, CERTIFICATE),
            (tls::BIND_FAILED, LISTEN),
            ("/Users/dev/secret.pem: denied", CERTIFICATE),
        ] {
            assert_eq!(ui_code(code), word, "{code}");
        }
    }

    #[tokio::test]
    async fn one_road_starts_at_a_time_and_turning_off_wins_over_a_late_pick() {
        let roads = Roads::new();
        let cert = tls::TestCert::new(&[NAME]);
        let pc: Arc<dyn Window> = Arc::new(Pc::default());

        let start = roads.begin().expect("a first start");
        assert_eq!(roads.begin(), Err(BUSY), "a second start while one picks");
        assert!(roads.engaged());
        assert!(matches!(roads.turn_off(), Off::Stopped(None)));
        let (endpoint, port) = seat(tls::LAN, &cert);
        assert_eq!(
            roads.finish(start, tls::LAN, endpoint, Arc::clone(&pc)),
            Err(CANCELLED),
            "a pick that finished after the road was turned off"
        );
        assert!(roads.serving().is_none());
        assert!(
            std::net::TcpListener::bind(local(port)).is_ok(),
            "a cancelled start kept its socket"
        );

        let start = roads.begin().expect("a start after off");
        roads.abandon(start + 7);
        assert!(roads.engaged(), "another start gave this one's place back");
        let (endpoint, port) = seat(tls::LAN, &cert);
        roads
            .finish(start, tls::LAN, endpoint, Arc::clone(&pc))
            .expect("a road that serves");
        let serving = roads.serving().expect("on");
        assert_eq!(serving.origin, format!("https://{NAME}:{port}"));
        assert_eq!(serving.mode, tls::LAN);
        assert_eq!(roads.begin(), Err(BUSY), "a start while a road serves");
        assert!(matches!(roads.turn_off(), Off::Stopped(None)));
        assert!(matches!(roads.turn_off(), Off::Already));
        assert_eq!(
            serving
                .core
                .handle(
                    pc.as_ref(),
                    &Request {
                        method: "GET".into(),
                        path: "/api/status".into(),
                        headers: vec![("host".into(), format!("{NAME}:{port}"))],
                        body: Vec::new(),
                    }
                )
                .status,
            503,
            "a request still in hand after off"
        );

        let start = roads.begin().expect("a start before close");
        assert!(matches!(roads.shut(), Off::Stopped(None)));
        let (endpoint, _) = seat(tls::LAN, &cert);
        assert_eq!(
            roads.finish(start, tls::LAN, endpoint, Arc::clone(&pc)),
            Err(CANCELLED),
            "a pick that finished while the window closed"
        );
        assert_eq!(
            roads.begin(),
            Err(CANCELLED),
            "a start while the window closes"
        );
    }

    /// The whole TLS road, over real TLS on loopback: the person's answer at
    /// the PC is the only way in, its phones and grants stay its own, and a
    /// road turned off leaves the Tailscale road's book as it was.
    #[tokio::test]
    async fn a_tls_road_pairs_only_with_the_persons_answer_and_keeps_its_phones_to_itself() {
        let cert = tls::TestCert::new(&[NAME]);
        let (core, pc, port, task) = serve(tls::LAN, &cert, Duration::from_secs(10));
        let at = local(port);
        let ca = || cert.ca.clone();
        let host = format!("Host: {NAME}:{port}");
        let origin = format!("Origin: https://{NAME}:{port}");
        let get = |path: &str, extra: &str| format!("GET {path} HTTP/1.1\r\n{host}{extra}");
        let post = |path: &str, extra: &str| {
            format!("POST {path} HTTP/1.1\r\n{host}\r\nContent-Type: application/json{extra}")
        };
        let tailscale = Core::new(None, super::super::book::Book::default());
        *tailscale.hosts.lock().unwrap() = Hosts {
            dns_name: Some("host.example.test".into()),
            listener_port: 5000,
        };
        tailscale.book.lock().unwrap().pair(
            "Tailnet phone",
            "fixture-tailnet-token",
            "d-tailnet".into(),
            10,
        );

        assert_eq!(ask(at, ca(), get("/", ""), String::new()).await.0, 200);
        assert_eq!(
            word(&ask(at, ca(), get("/api/status", ""), String::new()).await),
            (401, "token")
        );
        let refused = [
            (
                format!("GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:{port}"),
                (421, "host"),
            ),
            (
                get("/api/status", &format!("\r\n{host}")),
                (400, "duplicate-header"),
            ),
            (
                get("/api/status", "\r\nOrigin: https://other.example.test"),
                (403, "origin"),
            ),
        ];
        for (head, expected) in refused {
            assert_eq!(
                word(&ask(at, ca(), head.clone(), String::new()).await),
                expected,
                "{head}"
            );
        }

        // A right code with no Origin, or with the tailnet owner's header
        // standing in for the person, makes no card.
        core.pairing.lock().unwrap().issue_exact("ABCD2345", 1_000);
        let code = r#"{"code":"ABCD2345","name":"Fixture phone","matchCode":"042917"}"#.to_string();
        let forged = post("/api/pair", "\r\nTailscale-User-Login: owner@example.test");
        assert_eq!(
            word(&ask(at, ca(), forged, code.clone()).await),
            (403, "origin")
        );
        assert!(pc.cards.lock().unwrap().is_empty());

        // A right code without six ASCII digits to match is refused before
        // the code is spent or a card is shown.
        let pair = post(
            "/api/pair",
            &format!("\r\n{origin}\r\nTailscale-User-Login: owner@example.test"),
        );
        for body in [
            r#"{"code":"ABCD2345","name":"Fixture phone"}"#,
            r#"{"code":"ABCD2345","name":"Fixture phone","matchCode":null}"#,
            r#"{"code":"ABCD2345","name":"Fixture phone","matchCode":42917}"#,
            r#"{"code":"ABCD2345","name":"Fixture phone","matchCode":""}"#,
            r#"{"code":"ABCD2345","name":"Fixture phone","matchCode":"42917"}"#,
            r#"{"code":"ABCD2345","name":"Fixture phone","matchCode":"0429170"}"#,
            r#"{"code":"ABCD2345","name":"Fixture phone","matchCode":"04a917"}"#,
            r#"{"code":"ABCD2345","name":"Fixture phone","matchCode":" 42917"}"#,
            r#"{"code":"ABCD2345","name":"Fixture phone","matchCode":"０４２９１７"}"#,
            r#"{"code":"ABCD2345","name":"Fixture phone","matchCode":"۰۴۲"}"#,
        ] {
            assert_eq!(
                word(&ask(at, ca(), pair.clone(), body.to_string()).await),
                (400, "body"),
                "{body}"
            );
        }
        assert!(pc.cards.lock().unwrap().is_empty());
        assert!(
            core.pairing.lock().unwrap().standing_until(1_000).is_some(),
            "a refused body spent the code"
        );

        // The person says no.
        let waiting = tokio::spawn(ask(at, ca(), pair.clone(), code.clone()));
        let first = card(&pc, 0).await;
        assert_eq!(
            (
                first.name.as_str(),
                first.mode.as_str(),
                first.match_code.as_str()
            ),
            ("Fixture phone", "lan", "042917"),
            "the card shows the phone's digits as it sent them"
        );
        core.pairing.lock().unwrap().issue_exact("WXYZ6789", 1_000);
        let other = r#"{"code":"WXYZ6789","name":"Other phone","matchCode":"135790"}"#.to_string();
        assert_eq!(
            word(&ask(at, ca(), pair.clone(), other).await),
            (409, "pair-pending"),
            "a second phone while one waits"
        );
        assert!(
            !core.answer_pairing("another-card", true),
            "another card's answer"
        );
        assert!(core.answer_pairing(&first.id, false));
        assert_eq!(word(&waiting.await.unwrap()), (403, "pair-denied"));
        assert!(pc.closed.lock().unwrap().contains(&first.id));
        assert!(!core.answer_pairing(&first.id, true), "a late answer");
        assert!(core.book.lock().unwrap().devices.is_empty());

        // The person says yes.
        core.pairing.lock().unwrap().issue_exact("ABCD2345", 1_000);
        let waiting = tokio::spawn(ask(at, ca(), pair.clone(), code.clone()));
        let second = card(&pc, 1).await;
        assert_ne!(second.id, first.id, "a card id was used twice");
        assert_eq!(second.match_code, "042917");
        assert!(core.answer_pairing(&second.id, true));
        let (status, paired) = waiting.await.unwrap();
        assert_eq!(status, 200, "{paired}");
        assert_eq!(paired["vapidPublicKey"], serde_json::Value::Null);
        // The digits were for the person's eyes: not the phone's name, not
        // in its book, not in the answer.
        let kept = core.book.lock().unwrap().clone();
        assert_eq!(kept.devices.len(), 1);
        assert_eq!(kept.devices[0].name, "Fixture phone");
        assert!(
            !serde_json::to_string(&kept)
                .unwrap()
                .contains(r#""042917""#),
            "the book keeps the digits"
        );
        assert!(
            !paired.to_string().contains(r#""042917""#),
            "the answer carries the digits"
        );
        let token = paired["token"].as_str().expect("a token").to_string();
        let device = paired["deviceId"].as_str().expect("a device").to_string();
        let bearer = format!("\r\nAuthorization: Bearer {token}");
        assert_eq!(
            ask(at, ca(), get("/api/status", &bearer), String::new())
                .await
                .0,
            200
        );

        // Neither road takes the other's token.
        let tailnet_bearer = "\r\nAuthorization: Bearer fixture-tailnet-token";
        assert_eq!(
            word(&ask(at, ca(), get("/api/status", tailnet_bearer), String::new()).await),
            (401, "token")
        );
        let on_tailnet = tailscale.handle(
            pc.as_ref(),
            &Request {
                method: "GET".into(),
                path: "/api/status".into(),
                headers: vec![
                    ("host".into(), "host.example.test:8443".into()),
                    ("authorization".into(), format!("Bearer {token}")),
                ],
                body: Vec::new(),
            },
        );
        assert_eq!(on_tailnet.status, 401);

        // No push on this road, and no work or stop without the grant.
        let writes = format!("{bearer}\r\n{origin}");
        assert_eq!(
            word(
                &ask(
                    at,
                    ca(),
                    post("/api/push/unsubscribe", &writes),
                    "{}".into()
                )
                .await
            ),
            (409, "push-unsupported")
        );
        assert_eq!(
            word(&ask(at, ca(), post("/api/cu/stop", &writes), "{}".into()).await),
            (403, "instruct-not-allowed")
        );
        let listed = ask(at, ca(), get("/api/panes", &bearer), String::new())
            .await
            .1;
        assert_eq!(listed["canInstruct"], false);
        assert!(core.book.lock().unwrap().set_can_instruct(&device, true));
        let listed = ask(at, ca(), get("/api/panes", &bearer), String::new())
            .await
            .1;
        assert_eq!(listed["canInstruct"], true);
        let key = listed["panes"][0]["instructKey"].as_str().expect("a key");
        let work = serde_json::json!({
            "pane": "term-4",
            "instructKey": key,
            "target": "pc",
            "text": "Open Settings",
            "requestId": "123e4567-e89b-42d3-a456-426614174000",
        })
        .to_string();
        assert_eq!(
            ask(at, ca(), post("/api/cu/instruct", &writes), work.clone()).await,
            (200, serde_json::json!({ "accepted": true }))
        );
        assert_eq!(pc.sent.lock().unwrap().len(), 1);

        // The road turns off: its connections end, and its phones with it.
        task.abort();
        let _ = task.await;
        assert_eq!(core.close(), None);
        assert!(core.book.lock().unwrap().devices.is_empty());
        assert!(!core.book.lock().unwrap().can_instruct(&device));
        assert!(
            tokio::net::TcpStream::connect(at).await.is_err(),
            "the road still listens"
        );
        // A new start is a new book: the old token opens nothing there.
        let (again, _pc, port, task) = serve(tls::LAN, &cert, Duration::from_secs(10));
        let host = format!("Host: {NAME}:{port}");
        let head = format!("GET /api/status HTTP/1.1\r\n{host}{bearer}");
        assert_eq!(
            word(&ask(local(port), ca(), head, String::new()).await),
            (401, "token")
        );
        assert!(again.book.lock().unwrap().devices.is_empty());
        task.abort();

        // The Tailscale road's book is as it was.
        let kept = tailscale.book.lock().unwrap().clone();
        assert_eq!(kept.devices.len(), 1);
        assert_eq!(kept.devices[0].id, "d-tailnet");
        assert_eq!(
            pc.sent.lock().unwrap().len(),
            1,
            "work after the road closed"
        );
    }

    /// A listener that restarts while a pairing waits for the person drops
    /// that pairing's connection, and the pairing stops waiting with it: its
    /// card closes, its code stays spent and its id answers nothing. The
    /// next phone reaches the person on the listener that serves next,
    /// rather than being told another pairing waits.
    #[tokio::test]
    async fn a_pairing_dropped_with_its_listener_stops_waiting_and_lets_the_next_one_in() {
        let cert = tls::TestCert::new(&[NAME]);
        let (core, pc, port, task) = serve(tls::LAN, &cert, Duration::from_secs(60));
        let pair = format!(
            "POST /api/pair HTTP/1.1\r\nHost: {NAME}:{port}\r\nOrigin: https://{NAME}:{port}\r\n\
             Content-Type: application/json"
        );
        core.pairing.lock().unwrap().issue_exact("ABCD2345", 1_000);
        let code = r#"{"code":"ABCD2345","name":"Fixture phone","matchCode":"042917"}"#.to_string();
        let dropped = tokio::spawn(ask(
            local(port),
            cert.ca.clone(),
            pair.clone(),
            code.clone(),
        ));
        let shown = card(&pc, 0).await;

        // The listener restarts: its task ends, and every connection it
        // held ends with it.
        task.abort();
        let _ = task.await;
        assert_eq!(dropped.await.unwrap().0, 0, "a dropped pairing answered");
        for _ in 0..500 {
            if pc.closed.lock().unwrap().contains(&shown.id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            pc.closed.lock().unwrap().contains(&shown.id),
            "the dropped pairing's card stayed open"
        );

        // The same road on a new listener, as a seat binds again at a new
        // address: a phone still names the road's own origin.
        let (endpoint, again) = seat(tls::LAN, &cert);
        let window: Arc<dyn Window> = pc.clone();
        let task = tokio::spawn(serve_tls(
            endpoint.listener,
            endpoint.acceptor,
            tls::LAN,
            Arc::clone(&core),
            window,
        ));
        assert_eq!(
            word(&ask(local(again), cert.ca.clone(), pair.clone(), code).await),
            (410, "no code"),
            "the dropped pairing's code was not spent once and for all"
        );
        core.pairing.lock().unwrap().issue_exact("WXYZ6789", 1_000);
        let next = r#"{"code":"WXYZ6789","name":"Next phone","matchCode":"135790"}"#.to_string();
        let waiting = tokio::spawn(ask(local(again), cert.ca.clone(), pair, next));
        let second = card(&pc, 1).await;
        assert_ne!(second.id, shown.id, "a card id was used twice");
        assert!(
            !core.answer_pairing(&shown.id, true),
            "the dropped pairing's id still answered"
        );
        assert!(core.answer_pairing(&second.id, true));
        let (status, paired) = waiting.await.unwrap();
        assert_eq!(status, 200, "{paired}");
        assert_eq!(core.book.lock().unwrap().devices.len(), 1);
        task.abort();
    }

    /// The relay road over a real TCP passthrough: the relay carries only
    /// ciphertext, and a pairing nobody answers expires.
    #[tokio::test]
    async fn a_relay_road_answers_through_the_passthrough_and_an_unanswered_pairing_expires() {
        let cert = tls::TestCert::new(&[NAME]);
        let (core, pc, port, task) = serve(tls::RELAY, &cert, Duration::from_millis(300));
        let (relay, carried) = tls::passthrough(local(port)).await;
        let host = format!("Host: {NAME}:{port}");
        let head = format!("GET /api/status HTTP/1.1\r\n{host}");
        assert_eq!(
            word(&ask(relay, cert.ca.clone(), head, String::new()).await),
            (401, "token")
        );

        core.pairing.lock().unwrap().issue_exact("ABCD2345", 1_000);
        let pair = format!(
            "POST /api/pair HTTP/1.1\r\n{host}\r\nOrigin: https://{NAME}:{port}\r\n\
             Content-Type: application/json"
        );
        let body = r#"{"code":"ABCD2345","name":"Relay phone","matchCode":"009413"}"#.to_string();
        assert_eq!(
            word(&ask(relay, cert.ca.clone(), pair, body).await),
            (410, "pair-expired")
        );
        let shown = card(&pc, 0).await;
        assert_eq!(
            (shown.mode.as_str(), shown.match_code.as_str()),
            ("relay", "009413")
        );
        assert!(pc.closed.lock().unwrap().contains(&shown.id));
        assert!(
            !core.answer_pairing(&shown.id, true),
            "an answer after the wait"
        );
        assert!(core.book.lock().unwrap().devices.is_empty());

        let seen = carried.lock().unwrap().clone();
        assert!(!seen.is_empty());
        assert!(
            !seen.windows(8).any(|bytes| bytes == b"HTTP/1.1"),
            "the relay carried plaintext"
        );
        task.abort();
    }
}
