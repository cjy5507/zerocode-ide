//! The phone listener: 127.0.0.1 only, a short allow-list, a bearer token on
//! every API call.
//!
//! Tailscale Serve hands a tailnet request to this port and it arrives from
//! loopback — so loopback proves nothing here, unlike the hook bridge. Every
//! request is judged on its own: the Host header must name this machine
//! (DNS rebinding), the path must be on the list (everything else is 404),
//! and an API path needs a device token the book knows (else 401). A phone
//! that waits to be allowed again at the PC is refused (403) before anything
//! is read for it. The window's own command surface is not reachable from
//! here at all.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::assistant;
use super::book::Access;
use super::book::{self, Book, Device, Pairing, PushTarget, Redeem, Route};
use super::instruction::{self, CuTarget, KeyVerdict, Keys, Requests, Reserve, Target, Unready};
use super::review;
use super::view::QuestionView;
use super::voice;
use super::workspace;
use crate::cmd::terminal::LogRead;

/// A request line and headers bigger than this are not a phone.
const MAX_HEAD: usize = 16 * 1024;
/// The largest body any allowed route takes. An assistant message's text and
/// photo come on top of it (`assistant::Request::body_fits`).
pub(super) const MAX_BODY: usize = 32 * 1024;
/// A phone's `last seen` is written to disk at most this often.
const SEEN_WRITE_MS: i64 = 60 * 1000;
/// What every authorized request of a phone that waits to be allowed again
/// at the PC is answered, and nothing more.
const REAPPROVAL: &str = "reapproval-required";

/// The phone app, served without a token: it holds nothing but code.
struct Asset {
    path: &'static str,
    content_type: &'static str,
    body: &'static str,
}

const INDEX: &str = include_str!(concat!(env!("OUT_DIR"), "/phone-index.html"));
const ASSETS: &[Asset] = &[
    Asset {
        path: "/phone-task.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../ui/phone/phone-task.js"),
    },
    Asset {
        path: "/markdown.js",
        content_type: "text/javascript; charset=utf-8",
        body: concat!(
            "/*",
            include_str!("../../../../ui/vendor/markdown-LICENSE"),
            "*/\n",
            include_str!("../../../../ui/vendor/markdown.js")
        ),
    },
    Asset {
        path: "/chart.js",
        content_type: "text/javascript; charset=utf-8",
        body: concat!(
            "/*",
            include_str!("../../../../ui/vendor/chart-LICENSE"),
            "*/\n",
            include_str!("../../../../ui/vendor/chart.js")
        ),
    },
    Asset {
        path: "/diagram.js",
        content_type: "text/javascript; charset=utf-8",
        body: concat!(
            "/*",
            include_str!("../../../../ui/vendor/diagram-LICENSE"),
            "*/\n",
            include_str!("../../../../ui/vendor/diagram.js")
        ),
    },
    Asset {
        path: "/answer-charts.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../ui/answer-charts.js"),
    },
    Asset {
        path: "/phone-figures.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../ui/phone/phone-figures.js"),
    },
    Asset {
        path: "/phone-work.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../ui/phone/phone-work.js"),
    },
    Asset {
        path: "/phone-assistant.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../ui/phone/phone-assistant.js"),
    },
    Asset {
        path: "/phone.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../ui/phone/phone.js"),
    },
    Asset {
        path: "/phone-i18n.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../ui/phone/phone-i18n.js"),
    },
    Asset {
        path: "/phone.css",
        content_type: "text/css; charset=utf-8",
        body: include_str!("../../../../ui/phone/phone.css"),
    },
    Asset {
        path: "/tokens.css",
        content_type: "text/css; charset=utf-8",
        body: include_str!("../../../../ui/tokens.css"),
    },
    Asset {
        path: "/sw.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_str!("../../../../ui/phone/sw.js"),
    },
    Asset {
        path: "/manifest.webmanifest",
        content_type: "application/manifest+json",
        body: include_str!("../../../../ui/phone/manifest.webmanifest"),
    },
    Asset {
        path: "/icon.svg",
        content_type: "image/svg+xml",
        body: include_str!("../../../../ui/phone/icon.svg"),
    },
];

/// Every API path, with the one method it answers. A path not here is 404;
/// a path here asked with another method is 404 too — the list is the whole
/// surface.
const API: &[(&str, &str)] = &[
    ("GET", "/api/status"),
    ("GET", "/api/panes"),
    ("POST", "/api/panes/history"),
    ("POST", "/api/workspaces"),
    ("POST", "/api/assistant"),
    ("POST", "/api/panes/answer"),
    ("GET", "/api/bots/approvals"),
    ("POST", "/api/bots/approvals/resolve"),
    ("POST", "/api/push/subscribe"),
    ("POST", "/api/push/unsubscribe"),
    ("POST", "/api/cu/instruct"),
    ("POST", "/api/cu/stop"),
    ("POST", "/api/cu/device"),
];
const PAIR: (&str, &str) = ("POST", "/api/pair");
/// The phone app's first authorized request after pairing.
const STATUS: (&str, &str) = ("GET", "/api/status");

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
                   connect-src 'self'; manifest-src 'self'; worker-src 'self'; \
                   base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

#[derive(Debug, Clone, Default)]
pub(crate) struct Request {
    pub(crate) method: String,
    /// The path without its query string.
    pub(crate) path: String,
    /// Lowercased names.
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

impl Request {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// How many times the head names `name`.
    pub(crate) fn count(&self, name: &str) -> usize {
        self.headers.iter().filter(|(key, _)| key == name).count()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) content_type: &'static str,
    pub(crate) body: Vec<u8>,
    pub(crate) extra: Vec<(&'static str, String)>,
}

impl Response {
    fn json(status: u16, value: &serde_json::Value) -> Self {
        Self {
            status,
            content_type: "application/json; charset=utf-8",
            body: value.to_string().into_bytes(),
            extra: Vec::new(),
        }
    }

    fn error(status: u16, word: &str) -> Self {
        Self::json(status, &json!({ "error": word }))
    }

    fn text(status: u16, content_type: &'static str, body: &str) -> Self {
        Self {
            status,
            content_type,
            body: body.as_bytes().to_vec(),
            extra: Vec::new(),
        }
    }
}

/// One pane, as a phone may see it: who, which checkout by folder name, what
/// it is waiting on, since when. Never a path, a command line, an environment
/// value, the agent's words or the screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PaneView {
    pub(crate) id: String,
    pub(crate) agent: String,
    pub(crate) name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) task: Option<String>,
    /// `attention`, `working` or `done` — or `idle`, shown only to a phone
    /// allowed to send work, for an agent at rest that can take it.
    pub(crate) group: &'static str,
    /// `question` or `permission` when `group` is `attention`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) waiting: Option<&'static str>,
    pub(crate) since_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) question: Option<QuestionView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AnswerOutcome {
    Answered,
    NotFound,
    PermissionExcluded,
    QuestionChanged,
    InFlight,
    InvalidAnswer,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StatusView {
    pub(crate) version: String,
    pub(crate) name: String,
}

/// A pane a phone allowed to send work may give it to, and the seat — its
/// launch, session, task and rest — that the pane's key is made of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Instructable {
    pub(crate) view: PaneView,
    pub(crate) seat: String,
    /// The pane's agent, launch, session and task, without the turn or any
    /// time: what the phone's name for the pane is made of.
    pub(crate) identity: String,
}

/// What became of words handed to a pane's agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstructOutcome {
    /// The window's prompt door typed them and their Enter at the agent's
    /// line; the agent has not done anything yet.
    Accepted,
    NotFound,
    /// The pane no longer stands at the seat the phone was shown.
    Changed,
    /// Its line was taken in the meantime.
    Busy,
    /// The prompt door took them and then wrote nothing: the agent never
    /// said it was ready, or the line stopped being theirs.
    Refused,
    /// They may have reached the agent's line: the door wrote them without
    /// their Enter, or did not say what it did in time.
    Unknown,
}

/// What the listener reads from the window, behind a seam so the router is
/// tested without one.
pub(crate) trait Window: Send + Sync {
    fn now_ms(&self) -> i64;
    fn status(&self) -> StatusView;
    fn panes(&self) -> Vec<PaneView>;
    fn chat_panes(&self) -> Vec<PaneView> {
        Vec::new()
    }
    fn project_roots(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    fn task_agents(&self) -> Vec<assistant::Provider> {
        Vec::new()
    }
    fn task_models(&self, _agent: &str) -> Vec<crate::slash_catalog::ModelRow> {
        Vec::new()
    }
    fn start_task(
        &self,
        _task: workspace::Task,
        _current: &dyn Fn() -> bool,
    ) -> Result<String, &'static str> {
        Err("start-unavailable")
    }
    fn work(&self) -> Vec<review::Work> {
        Vec::new()
    }
    fn work_identity(&self, pane: &str) -> Option<String> {
        self.work()
            .into_iter()
            .find(|row| row.pane.id == pane)
            .map(|row| row.identity)
    }
    fn assistants(&self) -> Vec<assistant::Provider> {
        Vec::new()
    }
    fn start_assistant(
        &self,
        _agent: &str,
        _model: Option<&str>,
        _effort: Option<&str>,
    ) -> Option<Box<dyn assistant::Conversation>> {
        None
    }
    fn voice(&self, _action: voice::Action<'_>) -> Option<serde_json::Value> {
        None
    }
    fn history(&self, _pane: &str, _identity: &str, _read: LogRead) -> Option<review::Page> {
        None
    }
    /// A phone has just paired: the window tells the person, by the name the
    /// phone gave and the time. Anything on this machine can reach the
    /// listener from loopback and claim the owner's login, so the person is
    /// the one who notices a phone that is not theirs.
    fn paired(&self, _name: &str, _at_ms: i64) {}
    fn answer_question(
        &self,
        _pane_id: &str,
        _question_id: &str,
        _selections: Vec<zerocode_core::ask::AskSelection>,
    ) -> AnswerOutcome {
        AnswerOutcome::NotFound
    }
    fn answer_request(
        &self,
        _pane_id: &str,
        _selections: &[zerocode_core::ask::AskSelection],
        _valid: &dyn Fn(&str) -> bool,
    ) -> AnswerOutcome {
        AnswerOutcome::NotFound
    }
    fn bot_approvals(&self) -> Vec<crate::bots_runtime::BotApproval> {
        Vec::new()
    }
    fn resolve_bot_approval(
        &self,
        _approval_id: &str,
        _decision: &str,
    ) -> Result<crate::bots_runtime::BotApproval, String> {
        Err("approval not found".to_string())
    }
    /// The panes a phone allowed to send work may give it to now: agents
    /// the window launched as their pane's own program, heard at rest, with
    /// nothing on their line.
    fn instructable(&self) -> Vec<Instructable> {
        Vec::new()
    }
    /// One pane's seat now, or why it takes no work.
    fn instruct_seat(&self, _pane_id: &str) -> Result<String, Unready> {
        Err(Unready::NotFound)
    }
    /// Hand `prompt` to the pane's agent through the window's prompt door,
    /// if the pane still stands at `seat`, and say what the door did with
    /// it. Never a key and never the shell. It blocks for that answer, a
    /// bounded while: the listener calls it off its async threads.
    fn instruct(&self, _pane_id: &str, _seat: &str, _prompt: String) -> InstructOutcome {
        InstructOutcome::NotFound
    }
    /// The real devices the person approved on this PC, read from those
    /// approvals now and never from a device scan.
    fn cu_targets(&self) -> Vec<CuTarget> {
        Vec::new()
    }
    /// An agent drove a real device a moment ago. The device may be a paired
    /// phone, and what the agent taps there must not answer, approve or send
    /// work in the person's name.
    fn real_device_in_use(&self) -> bool {
        false
    }
    /// Stop Computer Use on this PC the way the window's stop button does;
    /// only the person at the PC lifts it.
    fn stop_computer_use(&self) -> bool {
        false
    }
    /// Directly drive an approved real mobile device through its WDA/ADB driver
    /// without going through an IDE agent tab.
    fn cu_device(
        &self,
        _target: &str,
        _action: &serde_json::Value,
    ) -> Result<serde_json::Value, (u16, String)> {
        Err((501, "unsupported".to_string()))
    }
    /// A TLS road's right code: put the phone's name before the person at
    /// this PC, to allow or refuse with `phone_link_confirm_pairing`, with
    /// the six digits the phone shows beside its request for the person to
    /// compare. The digits are shown and nothing else: they open nothing,
    /// and nothing keeps them.
    fn pair_request(&self, _id: &str, _name: &str, _mode: &str, _match_code: &str) {}
    /// That pairing no longer waits, whatever became of it.
    fn pair_closed(&self, _id: &str) {}
}

/// Which road a listener serves, fixed when it is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Road {
    /// Tailscale Serve terminates TLS and names the machine's owner.
    Tailscale,
    /// This process terminates TLS for exactly this origin, on a LAN
    /// address or behind the person's relay; the person at this PC allows
    /// every pairing.
    Tls {
        mode: &'static str,
        /// `https://host[:port]`.
        origin: String,
        /// `host[:port]`, as a Host header carries it.
        authority: String,
    },
}

/// How long a TLS road's pairing waits for the person's answer at this PC.
pub(crate) const PAIR_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// How many digits a TLS pairing's match code has.
const MATCH_CODE_DIGITS: usize = 6;

/// A match code as a phone must send it on a TLS road: exactly six ASCII
/// digits, a leading zero and all.
fn match_code_ok(code: &str) -> bool {
    code.len() == MATCH_CODE_DIGITS && code.bytes().all(|byte| byte.is_ascii_digit())
}

/// The one TLS pairing that waits for the person.
struct PendingPair {
    id: String,
    answer: tokio::sync::oneshot::Sender<bool>,
}

/// Held across a TLS pairing's wait. However the wait ends — an answer, the
/// time running out, or its connection dropped as its listener restarts —
/// that pairing stops waiting and its card closes. Only its own id is
/// taken, so a pairing that came after it waits on.
struct Waiting<'a> {
    core: &'a Core,
    window: &'a dyn Window,
    id: &'a str,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let _ = self.core.take_pending(self.id);
        self.window.pair_closed(self.id);
    }
}

/// How long a phone app pairing the person allowed waits for its phone's
/// first status before it is forgotten.
pub(crate) const UNCONFIRMED_MS: i64 = 10 * 60 * 1000;
/// The most such pairings held at once; the oldest gives way.
const UNCONFIRMED_MAX: usize = 2;

/// A phone app pairing the person allowed, whose token may never have
/// reached the phone: the reply is lost when the phone sleeps through the
/// wait. It opens nothing, takes no phone's place and is written nowhere
/// until the phone's first authorized status shows the token arrived.
struct Unconfirmed {
    device: Device,
    until_ms: i64,
}

/// Which Host headers are this machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Hosts {
    pub(crate) dns_name: Option<String>,
    pub(crate) listener_port: u16,
}

impl Hosts {
    pub(crate) fn admits(&self, host: Option<&str>) -> bool {
        let Some(host) = host else {
            return false;
        };
        let host = host.trim().to_ascii_lowercase();
        let (name, port) = match host.rsplit_once(':') {
            Some((name, port)) if !name.ends_with(']') || name.starts_with('[') => {
                (name.to_string(), port.parse::<u16>().ok())
            }
            _ => (host.clone(), None),
        };
        if name == "127.0.0.1" {
            return port.is_none() || port == Some(self.listener_port);
        }
        self.dns_name
            .as_deref()
            .is_some_and(|dns| !dns.is_empty() && dns.eq_ignore_ascii_case(&name))
    }
}

/// The listener's whole state. The router reads and writes it under short
/// locks; nothing here waits on the network.
pub(crate) struct Core {
    book_path: Option<PathBuf>,
    pub(crate) book: Mutex<Book>,
    pub(crate) pairing: Mutex<Pairing>,
    pub(crate) hosts: Mutex<Hosts>,
    /// The tailnet login that owns this machine. Pairing is refused to any
    /// other login, and to a request that names none.
    pub(crate) owner: Mutex<Option<String>>,
    /// The VAPID public key, base64url, for the phone's `subscribe`.
    pub(crate) vapid_public: Mutex<Option<String>>,
    /// What this listener's pane keys are made with, drawn when it is made:
    /// a key from another listener or an earlier start opens nothing here.
    keys: Keys,
    /// The request ids of work this listener took.
    requests: Mutex<Requests>,
    road: Road,
    /// The road closed: a request still in hand changes nothing after it.
    closed: std::sync::atomic::AtomicBool,
    /// Moves when the road closes and when it opens again, so a connection
    /// taken in one opening changes nothing in another ([`Self::era`]).
    turns: std::sync::atomic::AtomicU64,
    pending: Mutex<Option<PendingPair>>,
    /// Taken after the book's lock, never before it.
    unconfirmed: Mutex<Vec<Unconfirmed>>,
    pair_wait: std::time::Duration,
    /// Held across the copy and the write of one save, so two saves land in
    /// the order their copies were taken and never share the staging file.
    /// The phone app's cores share one with the person's off (`app.rs`), so
    /// no write of a closed core lands after it.
    saving: Arc<Mutex<()>>,
    /// The phone app's road: the routes its status names.
    app: Option<Arc<super::app::Live>>,
    /// What vouches for the phone app's book, changed before the book is.
    seal: Option<super::app::Seal>,
}

impl Core {
    pub(crate) fn new(book_path: Option<PathBuf>, book: Book) -> Self {
        Self {
            book_path,
            book: Mutex::new(book),
            pairing: Mutex::new(Pairing::default()),
            hosts: Mutex::new(Hosts::default()),
            owner: Mutex::new(None),
            vapid_public: Mutex::new(None),
            keys: Keys::new(super::random_bytes::<32>()),
            requests: Mutex::new(Requests::default()),
            road: Road::Tailscale,
            closed: std::sync::atomic::AtomicBool::new(false),
            turns: std::sync::atomic::AtomicU64::new(0),
            pending: Mutex::new(None),
            unconfirmed: Mutex::new(Vec::new()),
            pair_wait: PAIR_WAIT,
            saving: Arc::new(Mutex::new(())),
            app: None,
            seal: None,
        }
    }

    /// A TLS road's listener, with a memory book of its own: nothing it
    /// pairs or grants is written anywhere, and none of it outlives the road.
    pub(crate) fn tls(
        mode: &'static str,
        origin: String,
        authority: String,
        pair_wait: std::time::Duration,
    ) -> Self {
        Self {
            road: Road::Tls {
                mode,
                origin,
                authority,
            },
            pair_wait,
            ..Self::new(None, Book::default())
        }
    }

    /// The phone app's road: its book is written down, held to `seal`, so a
    /// restart brings its phones back; it serves the app's API alone, and
    /// its status names the routes `live` serves.
    pub(crate) fn app(
        book_path: PathBuf,
        book: Book,
        saving: Arc<Mutex<()>>,
        pair_wait: std::time::Duration,
        live: Arc<super::app::Live>,
        seal: super::app::Seal,
    ) -> Self {
        Self {
            road: Road::Tls {
                mode: super::tls::APP,
                origin: super::app::ORIGIN.to_string(),
                authority: super::app::NAME.to_string(),
            },
            pair_wait,
            saving,
            app: Some(live),
            seal: Some(seal),
            ..Self::new(Some(book_path), book)
        }
    }

    pub(crate) fn is_tls(&self) -> bool {
        matches!(self.road, Road::Tls { .. })
    }

    pub(crate) fn is_app(&self) -> bool {
        matches!(self.road, Road::Tls { mode, .. } if mode == super::tls::APP)
    }

    pub(crate) fn closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The opening of the road a connection taken now belongs to.
    pub(crate) fn era(&self) -> u64 {
        self.turns.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether a connection taken in `era` may change nothing any more: the
    /// road is closed, or closed and opened again since.
    fn closed_since(&self, era: u64) -> bool {
        self.closed() || self.era() != era
    }

    /// Close the road: a request still in hand changes nothing after this,
    /// its code goes, and every grant to send work is taken back — on a TLS
    /// road with its phones and their tokens, which go with its memory book,
    /// while the Tailscale road's phones stay in its book. A pairing that
    /// waits is refused. Answers that pairing's id, for the window to close
    /// its card.
    pub(crate) fn close(&self) -> Option<String> {
        {
            // Under the book's lock, so a pairing that read the road open
            // there has written its phone already, and none writes one after.
            let book = self.book.lock();
            self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
            self.turns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Ok(mut held) = self.unconfirmed.lock() {
                held.clear();
            }
            if let Ok(mut book) = book {
                // The phone app's phones are on disk for the next start; a
                // closed core opens nothing for them meanwhile.
                if self.is_tls() && self.book_path.is_none() {
                    book.devices.clear();
                } else {
                    book.forget_runtime_grants();
                }
            }
        }
        if let Ok(mut pairing) = self.pairing.lock() {
            pairing.clear();
        }
        self.pending
            .lock()
            .ok()
            .and_then(|mut held| held.take())
            .map(|pending| pending.id)
    }

    /// Open the Tailscale road again for a turn-on, after a turn-off closed
    /// it: its phones' tokens open it as before, and nothing taken before it
    /// closed. A TLS road never opens again; its next start is a new core.
    pub(crate) fn reopen(&self) {
        if self.is_tls() || !self.closed() {
            return;
        }
        // The era moves first: a connection that read it while the road was
        // closed never finds the road open in the era it read.
        self.turns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.closed
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// The person's answer at this PC to the pairing `id`. `false` when no
    /// pairing of that id waits: an old card, another phone's, or too late.
    pub(crate) fn answer_pairing(&self, id: &str, allow: bool) -> bool {
        self.take_pending(id)
            .is_some_and(|pending| pending.answer.send(allow).is_ok())
    }

    fn take_pending(&self, id: &str) -> Option<PendingPair> {
        let mut held = self.pending.lock().ok()?;
        if held.as_ref().is_some_and(|pending| pending.id == id) {
            held.take()
        } else {
            None
        }
    }

    /// Whether this request is a TLS road's pairing, which waits for the
    /// person and so is served by the connection's own task.
    pub(crate) fn waits_for_the_person(&self, request: &Request) -> bool {
        self.is_tls() && (request.method.as_str(), request.path.as_str()) == PAIR
    }

    /// Where a request says it goes, against this road: the tailnet's Host
    /// rule on the Tailscale road; on a TLS road exactly its authority and
    /// origin, one of each header that names them or the body, and an
    /// Origin on every write.
    fn refuse(&self, request: &Request) -> Option<Response> {
        let Road::Tls {
            origin, authority, ..
        } = &self.road
        else {
            let admitted = self
                .hosts
                .lock()
                .map(|hosts| hosts.admits(request.header("host")))
                .unwrap_or(false);
            return (!admitted).then(|| Response::error(421, "host"));
        };
        if ["host", "origin", "authorization", "content-length"]
            .iter()
            .any(|name| request.count(name) > 1)
        {
            return Some(Response::error(400, "duplicate-header"));
        }
        let host = request
            .header("host")
            .is_some_and(|host| host.eq_ignore_ascii_case(authority));
        if !host {
            return Some(Response::error(421, "host"));
        }
        let reads = matches!(request.method.as_str(), "GET" | "HEAD");
        match request.header("origin") {
            Some(said) if !said.eq_ignore_ascii_case(origin) => {
                Some(Response::error(403, "origin"))
            }
            None if !reads => Some(Response::error(403, "origin")),
            _ => None,
        }
    }

    /// Write the book as it stands now. Callers change the book under its
    /// own lock and let go of it first: the copy is taken here, under the
    /// save lock, so a later save always writes a later book.
    pub(crate) fn save(&self) {
        if let Err(error) = self.try_save() {
            eprintln!("zerocode-shell: phone link book not saved: {error}");
        }
    }

    /// [`Self::save`], answering whether the book reached the disk. A closed
    /// phone app core writes nothing more: its last word was the person's
    /// off or the window closing, and a late write would bring back what
    /// the off took away. Its seal changes first, so a book the store no
    /// longer vouches for is never left behind to trust.
    pub(crate) fn try_save(&self) -> std::io::Result<()> {
        let Some(path) = &self.book_path else {
            return Ok(());
        };
        let _saving = self
            .saving
            .lock()
            .map_err(|_| std::io::Error::other("save lock"))?;
        if self.is_app() && self.closed() {
            return Err(std::io::Error::other("closed"));
        }
        let snapshot = self
            .book
            .lock()
            .map(|book| book.clone())
            .map_err(|_| std::io::Error::other("book lock"))?;
        if let Some(seal) = &self.seal {
            seal.commit(&snapshot)?;
        }
        book::save(path, &snapshot)
    }

    /// A person's change in a phone's trust, written as [`Self::try_save`]
    /// writes. What it takes away — a phone revoked, answers or bot approval
    /// taken back — leaves the road's book at once, before a save in hand
    /// ends, and stays gone whether or not the change is written. What it
    /// gives reaches the road's book only once a copy that gives it is
    /// sealed and on disk ([`Book::hold_back`], [`Book::give`]): until then
    /// every request and every other save, a closing one among them, finds
    /// the book without it, and a change whose write fails gives nothing.
    /// The change is made again under the save lock, so it also takes away
    /// what it takes from a grant another write gave meanwhile. A memory
    /// book takes the change at once and writes nothing.
    pub(crate) fn try_save_change(&self, change: impl Fn(&mut Book)) -> std::io::Result<()> {
        let Some(path) = &self.book_path else {
            if let Ok(mut book) = self.book.lock() {
                change(&mut book);
            }
            return Ok(());
        };
        // Before the save lock, which a write in hand may hold a while.
        self.book
            .lock()
            .map_err(|_| std::io::Error::other("book lock"))?
            .hold_back(&change);
        let _saving = self
            .saving
            .lock()
            .map_err(|_| std::io::Error::other("save lock"))?;
        let (changed, given) = self
            .book
            .lock()
            .map_err(|_| std::io::Error::other("book lock"))?
            .hold_back(&change);
        if self.is_app() && self.closed() {
            return Err(std::io::Error::other("closed"));
        }
        if let Some(seal) = &self.seal {
            seal.commit(&changed)?;
        }
        book::save(path, &changed)?;
        if let Ok(mut book) = self.book.lock() {
            book.give(&given);
        }
        Ok(())
    }

    /// The person at this PC allows `id` again: one phone this phone app
    /// road brought back waiting ([`Book::reapprove`]) reads again under the
    /// token it holds, and is granted nothing more. Under the save lock, as
    /// [`Self::try_save`] writes, a copy of the book that allows it is
    /// sealed and written while every request and every other save still
    /// finds the phone waiting; only once that copy is on disk does the
    /// road's own book let the phone read. A copy that cannot be written
    /// leaves the phone waiting. A refused seal cannot be used for a clean
    /// close ([`super::app::Seal::commit`]): the answer is
    /// [`super::app::STILL_WAITING`]. Another road's core, a closed one, and
    /// a phone that does not wait are refused, and nothing changes.
    pub(super) fn reapprove(&self, id: &str) -> Result<(), String> {
        let Some(path) = self.book_path.as_ref().filter(|_| self.is_app()) else {
            return Err(super::app::NOT_WAITING.to_string());
        };
        let still_waiting = || super::app::STILL_WAITING.to_string();
        let _saving = self.saving.lock().map_err(|_| still_waiting())?;
        if self.closed() {
            return Err(super::road::CANCELLED.to_string());
        }
        let mut allowed = self
            .book
            .lock()
            .map(|book| book.clone())
            .map_err(|_| still_waiting())?;
        if !allowed.reapprove(id) {
            return Err(super::app::NOT_WAITING.to_string());
        }
        if let Some(seal) = &self.seal {
            seal.commit(&allowed).map_err(|_| still_waiting())?;
        }
        book::save(path, &allowed).map_err(|_| still_waiting())?;
        let mut book = self.book.lock().map_err(|_| still_waiting())?;
        // A phone revoked while the copy was written stays revoked.
        book.reapprove(id);
        Ok(())
    }

    /// The window closed this phone app core: its seal becomes the one the
    /// next start brings its phones back under as they were
    /// ([`super::app::Seal::close`]). Under the save lock, after the core
    /// closed, so no write of the core lands after this one.
    pub(crate) fn seal_closed(&self) {
        let Some(seal) = &self.seal else {
            return;
        };
        let Ok(_saving) = self.saving.lock() else {
            return;
        };
        if let Ok(book) = self.book.lock().map(|book| book.clone()) {
            seal.close(&book);
        }
    }

    #[cfg(test)]
    pub(crate) fn handle(&self, window: &dyn Window, request: &Request) -> Response {
        self.handle_in(self.era(), window, request)
    }

    /// Handle a request on a connection accepted in `era`. Once the road has
    /// closed since, it changes nothing, even after the road opens again.
    pub(crate) fn handle_in(&self, era: u64, window: &dyn Window, request: &Request) -> Response {
        with_headers(self.route(era, window, request))
    }

    fn route(&self, era: u64, window: &dyn Window, request: &Request) -> Response {
        if self.closed_since(era) {
            return Response::error(503, "closed");
        }
        if let Some(refused) = self.refuse(request) {
            return refused;
        }
        let method = request.method.as_str();
        let path = request.path.as_str();
        // The phone app carries its own screens: its road serves no page a
        // browser could open.
        if !self.is_app() && (method == "GET" || method == "HEAD") {
            if matches!(path, "/" | "/pair" | "/index.html") {
                return Response::text(200, "text/html; charset=utf-8", INDEX);
            }
            if let Some(asset) = ASSETS.iter().find(|asset| asset.path == path) {
                return Response::text(200, asset.content_type, asset.body);
            }
        }
        if (method, path) == PAIR {
            if !json_body(request) {
                return Response::error(415, "json");
            }
            // A TLS road's pairing waits for the person, which only the
            // connection's own task does (`pair_tls`).
            if self.is_tls() {
                return Response::error(404, "not found");
            }
            return self.pair(era, window, request);
        }
        if !API.iter().any(|(_, known)| *known == path) {
            return Response::error(404, "not found");
        }
        if !API
            .iter()
            .any(|(known_method, known)| *known_method == method && *known == path)
        {
            return Response::error(404, "not found");
        }
        let known = match self.authorize(window, request) {
            Some(Ok(device)) => Ok(Some(device)),
            Some(Err(refused)) => Err(refused),
            None if (method, path) == STATUS => self.confirm(era, window, request),
            None => Ok(None),
        };
        let device = match known {
            Ok(Some(device)) => device,
            Ok(None) => {
                let mut refused = Response::error(401, "token");
                refused.extra.push(("WWW-Authenticate", "Bearer".into()));
                return refused;
            }
            Err(failed) => return failed,
        };
        match path {
            "/api/status" => {
                let status = window.status();
                let vapid = self.vapid_public.lock().ok().and_then(|held| held.clone());
                let mut body = json!({
                    "version": status.version,
                    "name": status.name,
                    "vapidPublicKey": vapid,
                });
                if let Some(live) = &self.app {
                    body["appProtocol"] = json!(super::app::PROTOCOL);
                    body["appRoutes"] = json!(live.routes());
                }
                Response::json(200, &body)
            }
            "/api/panes" => self.panes(&device, window),
            "/api/workspaces" if !json_body(request) => Response::error(415, "json"),
            "/api/workspaces" => self.workspaces(era, &device, window, request),
            "/api/panes/history" if !json_body(request) => Response::error(415, "json"),
            "/api/panes/history" => self.history(era, &device, window, request),
            "/api/assistant" if !json_body(request) => Response::error(415, "json"),
            "/api/assistant" => self.assistant(era, &device, window, request),
            "/api/panes/answer" if !json_body(request) => Response::error(415, "json"),
            "/api/panes/answer" => self.answer(era, &device, window, request),
            "/api/bots/approvals" => {
                let can_answer = self.device_can_answer(&device);
                let can_approve_bots = self.device_can_approve_bots(&device);
                let approvals = if can_approve_bots {
                    window.bot_approvals()
                } else {
                    Vec::new()
                };
                Response::json(
                    200,
                    &json!({
                        "now": window.now_ms(),
                        "canAnswer": can_answer,
                        "canApproveBots": can_approve_bots,
                        "approvals": approvals,
                    }),
                )
            }
            "/api/bots/approvals/resolve" if !json_body(request) => Response::error(415, "json"),
            "/api/bots/approvals/resolve" => {
                self.resolve_bot_approval(era, &device, window, request)
            }
            "/api/push/subscribe" | "/api/push/unsubscribe" if self.is_tls() => {
                Response::error(409, "push-unsupported")
            }
            "/api/push/subscribe" if !json_body(request) => Response::error(415, "json"),
            "/api/push/subscribe" => self.subscribe(&device, request),
            "/api/push/unsubscribe" => self.unsubscribe(&device),
            "/api/cu/instruct" | "/api/cu/stop" | "/api/cu/device" if !json_body(request) => {
                Response::error(415, "json")
            }
            "/api/cu/instruct" => self.instruct(era, &device, window, request),
            "/api/cu/stop" => self.stop(&device, window, request),
            "/api/cu/device" => self.cu_device(era, &device, window, request),
            _ => Response::error(404, "not found"),
        }
    }

    /// The device id a request's bearer token names, refreshing its
    /// `last seen`; `None` for a token no phone holds. A phone that waits to
    /// be allowed again at this PC ([`Device::needs_reapproval`]) is refused
    /// here, before anything is read for it or written of it.
    fn authorize(
        &self,
        window: &dyn Window,
        request: &Request,
    ) -> Option<Result<String, Response>> {
        let token = bearer(request)?;
        let mut book = self.book.lock().ok()?;
        let at = book.device_of_token(token)?;
        if book.devices[at].needs_reapproval {
            return Some(Err(Response::error(403, REAPPROVAL)));
        }
        let now = window.now_ms();
        let device = &mut book.devices[at];
        let id = device.id.clone();
        let stale = now.saturating_sub(device.last_seen_ms) >= SEEN_WRITE_MS;
        device.last_seen_ms = now;
        if stale {
            drop(book);
            self.save();
        }
        Some(Ok(id))
    }

    /// The phone app's first authorized status from a phone the person
    /// allowed ([`Unconfirmed`]): its token arrived, so it joins the book —
    /// taking the least recently seen phone's place past the cap — and is
    /// written down before the status answers. `None` for a token no
    /// pairing holds.
    fn confirm(
        &self,
        era: u64,
        window: &dyn Window,
        request: &Request,
    ) -> Result<Option<String>, Response> {
        if !self.is_app() {
            return Ok(None);
        }
        let Some(token) = bearer(request) else {
            return Ok(None);
        };
        let hash = book::token_hash(token);
        let now = window.now_ms();
        let (id, name) = {
            let mut book = self.book.lock().map_err(|_| Response::error(500, "book"))?;
            // Under the lock `close` takes: a road closed meanwhile adds no
            // phone.
            if self.closed_since(era) {
                return Err(Response::error(503, "closed"));
            }
            let mut held = self
                .unconfirmed
                .lock()
                .map_err(|_| Response::error(500, "pairing"))?;
            held.retain(|waiting| waiting.until_ms > now);
            let Some(at) = held.iter().position(|waiting| {
                book::same(waiting.device.token_hash.as_bytes(), hash.as_bytes())
            }) else {
                return Ok(None);
            };
            let mut device = held.remove(at).device;
            drop(held);
            device.last_seen_ms = now;
            let row = book.admit(device);
            (row.id.clone(), row.name.clone())
        };
        if self.try_save().is_err() {
            if let Ok(mut book) = self.book.lock() {
                book.revoke(&id);
            }
            return Err(Response::error(500, "book"));
        }
        window.paired(&name, now);
        Ok(Some(id))
    }

    /// Hold a phone app pairing the person allowed until its phone's first
    /// status ([`Unconfirmed`]), under the book's lock, which `close` takes:
    /// a road closed while the person answered holds nothing.
    fn hold_unconfirmed(&self, device: Device, now_ms: i64) -> Result<(), Response> {
        let book = self.book.lock().map_err(|_| Response::error(500, "book"))?;
        if self.closed() {
            return Err(Response::error(503, "closed"));
        }
        let mut held = self
            .unconfirmed
            .lock()
            .map_err(|_| Response::error(500, "pairing"))?;
        held.retain(|waiting| waiting.until_ms > now_ms);
        while held.len() >= UNCONFIRMED_MAX {
            held.remove(0);
        }
        held.push(Unconfirmed {
            device,
            until_ms: now_ms.saturating_add(UNCONFIRMED_MS),
        });
        drop(held);
        drop(book);
        Ok(())
    }

    fn pair(&self, era: u64, window: &dyn Window, request: &Request) -> Response {
        #[derive(Deserialize)]
        struct Ask {
            code: String,
            #[serde(default)]
            name: String,
        }
        let owner = self.owner.lock().ok().and_then(|held| held.clone());
        let login = request.header("tailscale-user-login");
        let owner_matches = matches!((owner.as_deref(), login), (Some(owner), Some(login)) if owner.eq_ignore_ascii_case(login.trim()));
        if !owner_matches {
            return Response::error(403, "owner");
        }
        let Ok(ask) = serde_json::from_slice::<Ask>(&request.body) else {
            return Response::error(400, "body");
        };
        let now = window.now_ms();
        let verdict = match self.pairing.lock() {
            Ok(mut pairing) => pairing.redeem(&ask.code, now),
            Err(_) => Redeem::NoCode,
        };
        match verdict {
            Redeem::Accepted => {}
            Redeem::Wrong => return Response::error(403, "code"),
            Redeem::Burned => return Response::error(403, "burned"),
            Redeem::Expired => return Response::error(410, "expired"),
            Redeem::NoCode => return Response::error(410, "no code"),
        }
        let Some(token) = super::random_bytes::<32>().map(|bytes| super::web_push::encode(&bytes))
        else {
            return Response::error(500, "random");
        };
        let id = uuid::Uuid::new_v4().to_string();
        let named = {
            let Ok(mut book) = self.book.lock() else {
                return Response::error(500, "book");
            };
            // Read under the lock `close` takes: a road turned off while this
            // was in hand pairs no phone.
            if self.closed_since(era) {
                return Response::error(503, "closed");
            }
            book.pair(&ask.name, &token, id.clone(), now);
            book.devices
                .iter()
                .find(|row| row.id == id)
                .map(|row| row.name.clone())
                .unwrap_or_default()
        };
        self.save();
        window.paired(&named, now);
        let vapid = self.vapid_public.lock().ok().and_then(|held| held.clone());
        Response::json(
            200,
            &json!({ "token": token, "deviceId": id, "vapidPublicKey": vapid }),
        )
    }

    /// A TLS road's pairing. The person at this PC allows it: a right code
    /// puts the phone's name before them, one pairing at a time, and a token
    /// is made only when they allow it there within the wait. No header the
    /// phone sends stands in for that answer. A wrong code spends the wrong
    /// guesses of the `route` it came by. A seat that asks who the peer is
    /// (`vouch`) is answered before the code is spent or a card is shown.
    pub(crate) async fn pair_tls(
        &self,
        window: &dyn Window,
        request: &Request,
        route: Route,
        vouch: Option<Vouch>,
    ) -> Response {
        with_headers(
            self.wait_for_the_person(window, request, route, vouch)
                .await,
        )
    }

    async fn wait_for_the_person(
        &self,
        window: &dyn Window,
        request: &Request,
        route: Route,
        vouch: Option<Vouch>,
    ) -> Response {
        #[derive(Deserialize)]
        struct Ask {
            code: String,
            #[serde(default)]
            name: String,
            /// What the phone shows beside its request, for the person to
            /// match on the card here.
            #[serde(rename = "matchCode")]
            match_code: String,
        }
        let Road::Tls { mode, .. } = &self.road else {
            return Response::error(404, "not found");
        };
        if self.closed() {
            return Response::error(503, "closed");
        }
        if let Some(refused) = self.refuse(request) {
            return refused;
        }
        if !json_body(request) {
            return Response::error(415, "json");
        }
        // Refused before the code is spent or a card is shown.
        let Some(ask) = serde_json::from_slice::<Ask>(&request.body)
            .ok()
            .filter(|ask| match_code_ok(&ask.match_code))
        else {
            return Response::error(400, "body");
        };
        let waiting = match self.pending.lock() {
            Ok(held) => held.is_some(),
            Err(_) => true,
        };
        if waiting {
            return Response::error(409, "pair-pending");
        }
        if let Some(vouch) = vouch
            && let Err((status, word)) = vouch.await
        {
            return Response::error(status, word);
        }
        if self.closed() {
            return Response::error(503, "closed");
        }
        let now = window.now_ms();
        let verdict = match self.pairing.lock() {
            Ok(mut pairing) => pairing.redeem_via(&ask.code, now, route),
            Err(_) => Redeem::NoCode,
        };
        match verdict {
            Redeem::Accepted => {}
            Redeem::Wrong => return Response::error(403, "code"),
            Redeem::Burned => return Response::error(403, "burned"),
            Redeem::Expired => return Response::error(410, "expired"),
            Redeem::NoCode => return Response::error(410, "no code"),
        }
        let id = uuid::Uuid::new_v4().to_string();
        let name = book::clean_name(&ask.name);
        let (answer, heard) = tokio::sync::oneshot::channel();
        {
            let Ok(mut held) = self.pending.lock() else {
                return Response::error(500, "pairing");
            };
            if held.is_some() {
                return Response::error(409, "pair-pending");
            }
            *held = Some(PendingPair {
                id: id.clone(),
                answer,
            });
        }
        let waiting = Waiting {
            core: self,
            window,
            id: &id,
        };
        window.pair_request(&id, &name, mode, &ask.match_code);
        let said = tokio::time::timeout(self.pair_wait, heard).await;
        drop(waiting);
        match said {
            Ok(Ok(true)) if !self.closed() => {}
            Ok(Ok(false)) => return Response::error(403, "pair-denied"),
            _ => return Response::error(410, "pair-expired"),
        }
        let Some(token) = super::random_bytes::<32>().map(|bytes| super::web_push::encode(&bytes))
        else {
            return Response::error(500, "random");
        };
        let device = uuid::Uuid::new_v4().to_string();
        let paired = json!({ "token": token, "deviceId": device, "vapidPublicKey": null });
        if self.is_app() {
            let row = Device::fresh(&name, &token, device, now);
            return match self.hold_unconfirmed(row, window.now_ms()) {
                Ok(()) => Response::json(200, &paired),
                Err(refused) => refused,
            };
        }
        let named = {
            let Ok(mut book) = self.book.lock() else {
                return Response::error(500, "book");
            };
            // Read under the lock `close` takes: a road closed while the
            // person answered pairs no phone.
            if self.closed() {
                return Response::error(503, "closed");
            }
            book.pair(&name, &token, device.clone(), now);
            book.devices
                .iter()
                .find(|row| row.id == device)
                .map(|row| row.name.clone())
                .unwrap_or_default()
        };
        window.paired(&named, now);
        Response::json(200, &paired)
    }

    fn subscribe(&self, device: &str, request: &Request) -> Response {
        #[derive(Deserialize)]
        struct Keys {
            p256dh: String,
            auth: String,
        }
        #[derive(Deserialize)]
        struct Subscription {
            endpoint: String,
            keys: Keys,
        }
        let Ok(subscription) = serde_json::from_slice::<Subscription>(&request.body) else {
            return Response::error(400, "body");
        };
        if super::web_push::audience_of(&subscription.endpoint).is_none()
            || super::web_push::Receiver::from_keys(
                &subscription.keys.p256dh,
                &subscription.keys.auth,
            )
            .is_err()
        {
            return Response::error(400, "subscription");
        }
        {
            let Ok(mut book) = self.book.lock() else {
                return Response::error(500, "book");
            };
            let Some(row) = book.devices.iter_mut().find(|row| row.id == device) else {
                return Response::error(401, "token");
            };
            row.push = Some(PushTarget {
                endpoint: subscription.endpoint,
                p256dh: subscription.keys.p256dh,
                auth: subscription.keys.auth,
            });
        }
        self.save();
        Response::json(200, &json!({ "push": true }))
    }

    fn unsubscribe(&self, device: &str) -> Response {
        {
            let Ok(mut book) = self.book.lock() else {
                return Response::error(500, "book");
            };
            if let Some(row) = book.devices.iter_mut().find(|row| row.id == device) {
                row.push = None;
            }
        }
        self.save();
        Response::json(200, &json!({ "push": false }))
    }

    fn device_can_answer(&self, device: &str) -> bool {
        self.book
            .lock()
            .ok()
            .is_some_and(|book| book.can_answer(device))
    }

    fn device_can_approve_bots(&self, device: &str) -> bool {
        self.book
            .lock()
            .ok()
            .is_some_and(|book| book.can_approve_bots(device))
    }

    fn grant(&self, device: &str, access: Access) -> Option<String> {
        self.book.lock().ok()?.grant(device, access)
    }

    // A key offered while a phone can see conversations (including steer
    // keys) expires on withdrawal or replacement of either grant.
    fn send_grant(&self, device: &str) -> Option<String> {
        let book = self.book.lock().ok()?;
        let mut token = book.instruct_grant(device)?;
        if let Some(access) = book.grant(device, Access::Review) {
            token.push_str(&access);
        }
        Some(token)
    }

    fn assistant_slot(&self, device: &str) -> Option<Arc<assistant::Slot>> {
        self.book.lock().ok()?.assistant(device)
    }

    // Reject an oversized body before buffering it. The exception needs an
    // already paired phone with a live assistant grant, checked again at
    // use; only the app may add a photo.
    fn accepts_length(&self, request: &Request, length: usize) -> bool {
        if length <= MAX_BODY {
            return true;
        }
        let photo = if self.is_app() {
            assistant::MAX_PHOTO_BASE64
        } else {
            0
        };
        if length > MAX_BODY + assistant::MAX_TEXT_WIRE + photo
            || request.method != "POST"
            || request.path != "/api/assistant"
            || self.refuse(request).is_some()
            || !json_body(request)
        {
            return false;
        }
        let Some(token) = bearer(request) else {
            return false;
        };
        self.book.lock().is_ok_and(|book| {
            book.device_of_token(token)
                .is_some_and(|i| book.assistant(&book.devices[i].id).is_some())
        })
    }

    fn assistant(
        &self,
        era: u64,
        device: &str,
        window: &dyn Window,
        request: &Request,
    ) -> Response {
        let Some(slot) = self.assistant_slot(device) else {
            return Response::error(403, "assistant-not-allowed");
        };
        let Some(ask) = serde_json::from_slice::<assistant::Request>(&request.body)
            .ok()
            .filter(|ask| !ask.asks_nothing())
        else {
            return Response::error(400, "invalid-assistant-request");
        };
        if !ask.body_fits(request.body.len(), self.is_app()) {
            return Response::error(413, "request");
        }
        let current = || {
            !self.closed_since(era)
                && self
                    .assistant_slot(device)
                    .is_some_and(|live| Arc::ptr_eq(&slot, &live))
        };
        match slot.apply(window, ask, current) {
            Ok(data) => Response::json(200, &data),
            Err(reason) => Response::error(409, reason),
        }
    }

    fn workspaces(
        &self,
        era: u64,
        device: &str,
        window: &dyn Window,
        request: &Request,
    ) -> Response {
        let access = || self.book.lock().ok()?.workspaces(device);
        let Some((grant, parents)) = access() else {
            return Response::error(403, "start-not-allowed");
        };
        let Ok(ask) = serde_json::from_slice::<workspace::Request>(&request.body) else {
            return Response::error(400, "invalid-workspace");
        };
        if let Some(id) = ask.write_id() {
            if !instruction::request_id_ok(id) {
                return Response::error(400, "request-id");
            }
            if window.real_device_in_use() {
                return Response::error(409, "real-device-in-use");
            }
            if let Err(error) = self.reserve_request(device, id, window.now_ms()) {
                return error;
            }
        }
        let current = || {
            !self.closed_since(era)
                && access().is_some_and(|(live, paths)| live == grant && paths == parents)
        };
        let result = workspace::Scope {
            keys: &self.keys,
            device,
            grant: &grant,
            parents: &parents,
            window,
        }
        .apply(ask, &current);
        if !current() {
            return Response::error(403, "start-not-allowed");
        }
        match result {
            Ok(value) => Response::json(200, &value),
            Err(reason) => Response::error(409, reason),
        }
    }

    fn history(&self, era: u64, device: &str, window: &dyn Window, request: &Request) -> Response {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Ask {
            pane: String,
            seat: String,
            before: Option<u64>,
            after: Option<u64>,
        }
        let Some(grant) = self.grant(device, Access::Review) else {
            return Response::error(403, "review-not-allowed");
        };
        let Ok(ask) = serde_json::from_slice::<Ask>(&request.body) else {
            return Response::error(400, "invalid-history");
        };
        let Ok(read) = LogRead::asked(ask.after, ask.before) else {
            return Response::error(400, "invalid-cursor");
        };
        if ask.after.or(ask.before).is_some_and(|n| n > (1 << 53) - 1) {
            return Response::error(400, "invalid-cursor");
        }
        let Some(id) = window
            .work_identity(&ask.pane)
            .filter(|id| self.keys.seat_tag(device, &grant, id).as_ref() == Some(&ask.seat))
        else {
            return Response::error(409, "pane-changed");
        };
        let page = window.history(&ask.pane, &id, read);
        // A transcript read can block while the person closes a tab, moves
        // to another account or revokes the phone. Discard that answer.
        if self.closed_since(era) || self.grant(device, Access::Review).as_deref() != Some(&grant) {
            return Response::error(403, "review-not-allowed");
        }
        if window.work_identity(&ask.pane).as_ref() != Some(&id) {
            return Response::error(409, "pane-changed");
        }
        match page {
            Some(page) => Response::json(200, &json!({"seat":ask.seat,"page":page})),
            None => Response::error(409, "history-unavailable"),
        }
    }

    /// The panes, and for a phone allowed to send work the key of each pane
    /// that can take it and the devices it may name. Another phone gets the
    /// list it always got.
    fn panes(&self, device: &str, window: &dyn Window) -> Response {
        #[derive(Serialize)]
        struct Row {
            #[serde(flatten)]
            pane: PaneView,
            #[serde(skip_serializing_if = "Option::is_none")]
            review: Option<review::Info>,
            #[serde(rename = "instructKey", skip_serializing_if = "Option::is_none")]
            instruct_key: Option<String>,
            #[serde(rename = "instructSeat", skip_serializing_if = "Option::is_none")]
            instruct_seat: Option<String>,
        }
        let can_answer = self.device_can_answer(device);
        let grant = self.send_grant(device);
        let mobile = self.grant(device, Access::Mobile);
        let review = self.grant(device, Access::Review);
        let start = self.grant(device, Access::Start);
        let assistant = self
            .assistant_slot(device)
            .map(|slot| slot.describe(window));
        let now = window.now_ms();
        let mut rows: Vec<Row> = if let Some(access) = &review {
            window
                .work()
                .into_iter()
                .map(|work| {
                    let mut info = work.info;
                    info.request = info.request.take().and_then(|mut request| {
                        if !can_answer || info.read_only || work.pane.group != "attention" {
                            return None;
                        }
                        let stamp = self.keys.seat_tag(
                            device,
                            mobile.as_deref()?,
                            &request.binding(&work.identity),
                        )?;
                        request.card.question_id = format!("{}{stamp}", super::pending::PREFIX);
                        Some(request)
                    });
                    let seat = self.keys.seat_tag(device, access, &work.identity);
                    // Drafts pin both grants, including when the agent is
                    // busy and there is no live delivery key to issue.
                    let token = grant.as_deref().filter(|_| !info.read_only);
                    if token.is_none() {
                        info.instruct_blocked = None;
                    }
                    let instruct_seat =
                        token.and_then(|token| self.keys.seat_tag(device, token, &work.identity));
                    let instruct_key = token
                        .zip(work.send)
                        .and_then(|(token, send)| self.keys.mint(device, token, &send.now, now));
                    Row {
                        pane: work.pane,
                        review: seat.map(|seat| {
                            info.seat = seat;
                            info
                        }),
                        instruct_key,
                        instruct_seat,
                    }
                })
                .collect()
        } else {
            window
                .panes()
                .into_iter()
                .chain(start.as_ref().into_iter().flat_map(|_| window.chat_panes()))
                .map(|pane| Row {
                    pane,
                    review: None,
                    instruct_key: None,
                    instruct_seat: None,
                })
                .collect()
        };
        if let Some(token) = grant.as_deref().filter(|_| review.is_none()) {
            for found in window.instructable() {
                let key = self.keys.mint(device, token, &found.seat, now);
                let seat = self.keys.seat_tag(device, token, &found.identity);
                match rows.iter_mut().find(|row| row.pane.id == found.view.id) {
                    Some(row) => {
                        row.instruct_key = key;
                        row.instruct_seat = seat;
                    }
                    None => rows.push(Row {
                        pane: found.view,
                        review: None,
                        instruct_key: key,
                        instruct_seat: seat,
                    }),
                }
            }
        }
        let targets = if grant.is_some() {
            window.cu_targets()
        } else {
            Vec::new()
        };
        if review.is_some() && self.grant(device, Access::Review) != review {
            return Response::error(403, "review-not-allowed");
        }
        if start.is_some() && self.grant(device, Access::Start) != start {
            return Response::error(403, "start-not-allowed");
        }
        if !can_answer {
            for row in &mut rows {
                row.pane.question = None;
            }
        }
        let mut listing = json!({
            "now": window.now_ms(),
            "mobileAccess": mobile.is_some(),
            "canAnswer": can_answer,
            "canInstruct": grant.is_some(),
            "canStart": start.is_some(),
            "workVersion": 2,
            "canReview": review.is_some(),
            "assistant": assistant,
            "cuTargets": targets,
            "panes": rows,
        });
        if mobile.is_some() && self.device_can_approve_bots(device) {
            let cards: Vec<_> = window
                .bot_approvals()
                .into_iter()
                .filter(|a| a.kind == crate::bots_runtime::APPROVAL_CARD && a.status == "pending")
                .filter_map(|a| {
                    let tool = super::pending::displayed(&a.tool, 96)?;
                    let summary = super::pending::approval_target(&a.summary)?;
                    Some(json!({"id":a.id, "tool":tool, "summary":summary}))
                })
                .collect();
            listing["pendingApprovals"] = json!(cards);
        }
        if self.grant(device, Access::Mobile) != mobile {
            return Response::error(403, "review-not-allowed");
        }
        Response::json(200, &listing)
    }

    fn reserve_request(&self, device: &str, id: &str, now: i64) -> Result<(), Response> {
        match self
            .requests
            .lock()
            .map(|mut held| held.reserve(device, id, now))
        {
            Ok(Reserve::Taken) => Ok(()),
            Ok(Reserve::Duplicate) => Err(Response::error(409, "duplicate-request")),
            Ok(Reserve::Full) => Err(Response::error(429, "too-many-requests")),
            Err(_) => Err(Response::error(500, "requests")),
        }
    }

    /// Work for an agent, from a phone the person allowed: checked in full
    /// before anything is handed over, and answered once the window's prompt
    /// door says the words reached the agent's line — taken, not done. The
    /// text is never logged and never echoed.
    fn instruct(&self, era: u64, device: &str, window: &dyn Window, request: &Request) -> Response {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct InstructRequest {
            pane: String,
            instruct_key: String,
            target: String,
            text: String,
            request_id: String,
            #[serde(default)]
            follow_up: bool,
        }
        let Some(token) = self.send_grant(device) else {
            return Response::error(403, "instruct-not-allowed");
        };
        let Ok(ask) = serde_json::from_slice::<InstructRequest>(&request.body) else {
            return Response::error(400, "body");
        };
        if !instruction::request_id_ok(&ask.request_id) {
            return Response::error(400, "request-id");
        }
        let now = window.now_ms();
        let spent = self
            .requests
            .lock()
            .map(|mut requests| requests.seen(device, &ask.request_id, now))
            .unwrap_or(true);
        if spent {
            return Response::error(409, "duplicate-request");
        }
        if let Some(word) = instruction::text_refusal(&ask.text) {
            return Response::error(400, word);
        }
        let Some(target) = Target::parse(&ask.target) else {
            return Response::error(400, "target");
        };
        let review = self.grant(device, Access::Review);
        if (ask.follow_up || ask.pane.starts_with("wire-")) && review.is_none() {
            return Response::error(403, "review-not-allowed");
        }
        if ask.follow_up && target != Target::Pc {
            return Response::error(400, "target");
        }
        if window.real_device_in_use() {
            return Response::error(409, "real-device-in-use");
        }
        let seat = match window.instruct_seat(&ask.pane) {
            Ok(seat) => seat,
            Err(unready) => return Response::error(unready.status(), unready.word()),
        };
        match self
            .keys
            .check(&ask.instruct_key, device, &token, &seat, now)
        {
            KeyVerdict::Valid => {}
            KeyVerdict::Expired => return Response::error(409, "instruct-key-expired"),
            KeyVerdict::Changed => return Response::error(409, "pane-changed"),
            KeyVerdict::Malformed => return Response::error(400, "instruct-key"),
        }
        // The device must stand among the person's approvals as they are now;
        // nothing else is ever put in its place.
        if let Target::Device(handle) = &target
            && !window.cu_targets().iter().any(|known| known.id == *handle)
        {
            return Response::error(403, "target-not-allowed");
        }
        if let Err(error) = self.reserve_request(device, &ask.request_id, now) {
            return error;
        }
        // Read again last: a grant taken back while the pane was judged sends
        // nothing.
        let outcome = if !self.closed_since(era)
            && self.send_grant(device).as_deref() == Some(token.as_str())
        {
            Some(window.instruct(
                &ask.pane,
                &seat,
                if ask.follow_up {
                    format!("[ZeroCode phone follow-up] Continue this conversation. Existing permissions and PC confirmations still apply. Request: {}", ask.text.trim())
                } else {
                    instruction::prompt_for(&target, &ask.text)
                },
            ))
        } else {
            None
        };
        // An id comes back only with words that never reached the agent, for
        // the same request pressed again. One whose words may have reached it
        // stays spent: what the door writes late is never typed twice.
        let reached = matches!(
            outcome,
            Some(InstructOutcome::Accepted | InstructOutcome::Unknown)
        );
        if !reached && let Ok(mut requests) = self.requests.lock() {
            requests.release(device, &ask.request_id);
        }
        match outcome {
            None => Response::error(403, "instruct-not-allowed"),
            Some(InstructOutcome::Accepted) => Response::json(200, &json!({ "accepted": true })),
            Some(InstructOutcome::NotFound) => Response::error(404, "not-found"),
            Some(InstructOutcome::Changed) => Response::error(409, "pane-changed"),
            Some(InstructOutcome::Busy) => Response::error(409, "pane-busy"),
            Some(InstructOutcome::Refused) => Response::error(409, "delivery-refused"),
            Some(InstructOutcome::Unknown) => Response::error(409, "delivery-unknown"),
        }
    }

    /// Stop Computer Use on this PC: the phone's own button, for a phone
    /// allowed to send work, and the whole answer is that it stopped.
    fn stop(&self, device: &str, window: &dyn Window, request: &Request) -> Response {
        if self.grant(device, Access::Instruct).is_none() {
            return Response::error(403, "instruct-not-allowed");
        }
        let object = serde_json::from_slice::<serde_json::Value>(&request.body)
            .is_ok_and(|body| body.is_object());
        if !object {
            return Response::error(400, "body");
        }
        if window.stop_computer_use() {
            Response::json(200, &json!({ "stopped": true }))
        } else {
            Response::error(500, "stop-failed")
        }
    }

    /// Drive an approved real mobile device directly via WDA/ADB without touching
    /// any IDE agent pane.
    fn cu_device(
        &self,
        era: u64,
        device: &str,
        window: &dyn Window,
        request: &Request,
    ) -> Response {
        let Some(token) = self.send_grant(device) else {
            return Response::error(403, "instruct-not-allowed");
        };
        let Ok(body) = serde_json::from_slice::<serde_json::Value>(&request.body) else {
            return Response::error(400, "body");
        };
        if !body.is_object() {
            return Response::error(400, "body");
        }
        let Some(target) = body.get("target").and_then(serde_json::Value::as_str) else {
            return Response::error(400, "body");
        };
        let Some(action) = body.get("action").and_then(serde_json::Value::as_str) else {
            return Response::error(400, "body");
        };
        let Some(Target::Device(handle)) = Target::parse(target) else {
            return Response::error(403, "target-not-allowed");
        };
        if !window.cu_targets().iter().any(|k| k.id == handle) {
            return Response::error(403, "target-not-allowed");
        }
        if !matches!(
            action,
            "marks"
                | "apps"
                | "launch"
                | "press"
                | "click"
                | "tap"
                | "type"
                | "scroll"
                | "swipe"
                | "button"
                | "batch"
        ) {
            return Response::error(400, "action");
        }
        if self.closed_since(era) || self.send_grant(device).as_deref() != Some(token.as_str()) {
            return Response::error(403, "instruct-not-allowed");
        }
        match window.cu_device(&handle, &body) {
            Ok(val) => Response::json(200, &val),
            Err((status, msg)) => Response::json(status, &json!({ "error": msg })),
        }
    }

    fn answer(&self, era: u64, device: &str, window: &dyn Window, request: &Request) -> Response {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct AnswerRequest {
            pane_id: String,
            question_id: String,
            selections: Vec<zerocode_core::ask::AskSelection>,
        }
        if !self.device_can_answer(device) {
            return Response::error(403, "read-only");
        }
        if window.real_device_in_use() {
            return Response::error(409, "real-device-in-use");
        }
        let Ok(req) = serde_json::from_slice::<AnswerRequest>(&request.body) else {
            return Response::error(400, "body");
        };
        if req.pane_id.trim().is_empty()
            || req.question_id.trim().is_empty()
            || req.selections.is_empty()
        {
            return Response::error(400, "body");
        }
        if self.closed_since(era) {
            return Response::error(503, "closed");
        }
        let outcome = if let Some(stamp) = req.question_id.strip_prefix(super::pending::PREFIX) {
            let Some(access) = self.grant(device, Access::Mobile) else {
                return Response::error(403, "read-only");
            };
            window.answer_request(&req.pane_id, &req.selections, &|binding| {
                !self.closed_since(era)
                    && !window.real_device_in_use()
                    && self.grant(device, Access::Mobile).as_ref() == Some(&access)
                    && self.keys.seat_tag(device, &access, binding).as_deref() == Some(stamp)
            })
        } else {
            window.answer_question(&req.pane_id, &req.question_id, req.selections)
        };
        match outcome {
            AnswerOutcome::Answered => Response::json(200, &json!({ "answered": true })),
            AnswerOutcome::NotFound => Response::error(404, "not-found"),
            AnswerOutcome::PermissionExcluded => Response::error(403, "permission-not-allowed"),
            AnswerOutcome::QuestionChanged => Response::error(409, "question-changed"),
            AnswerOutcome::InFlight => Response::error(409, "answer-in-flight"),
            AnswerOutcome::InvalidAnswer => Response::error(400, "invalid-answer"),
            AnswerOutcome::Failed(_) => Response::error(500, "answer-failed"),
        }
    }

    fn resolve_bot_approval(
        &self,
        era: u64,
        device: &str,
        window: &dyn Window,
        request: &Request,
    ) -> Response {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ResolveBotApprovalRequest {
            approval_id: String,
            decision: String,
        }
        if !self.device_can_answer(device) {
            return Response::error(403, "read-only");
        }
        if !self.device_can_approve_bots(device) {
            return Response::error(403, "bot-approval-not-allowed");
        }
        if window.real_device_in_use() {
            return Response::error(409, "real-device-in-use");
        }
        let Ok(req) = serde_json::from_slice::<ResolveBotApprovalRequest>(&request.body) else {
            return Response::error(400, "body");
        };
        if req.approval_id.trim().is_empty() || req.decision.trim().is_empty() {
            return Response::error(400, "body");
        }
        if self.closed_since(era) {
            return Response::error(503, "closed");
        }
        match window.resolve_bot_approval(req.approval_id.trim(), req.decision.trim()) {
            Ok(resolved) => Response::json(200, &json!({ "resolved": resolved })),
            Err(err) if err == "remote_only_allows_once" => {
                Response::error(403, "remote-only-allows-once")
            }
            Err(err) if err.contains("not found") => Response::error(404, "not-found"),
            Err(err) if err.contains("no longer pending") => {
                Response::error(409, "already-resolved")
            }
            Err(_) => Response::error(500, "resolve-failed"),
        }
    }
}

/// The headers every answer carries.
fn with_headers(mut response: Response) -> Response {
    response.extra.push(("Cache-Control", "no-store".into()));
    response
        .extra
        .push(("X-Content-Type-Options", "nosniff".into()));
    response
        .extra
        .push(("Referrer-Policy", "no-referrer".into()));
    response.extra.push(("X-Frame-Options", "DENY".into()));
    response.extra.push(("Content-Security-Policy", CSP.into()));
    response
}

/// A body declared as JSON. A page on another origin can send a plain-text
/// POST without asking first; it cannot send this one without a CORS
/// preflight, which this listener never answers.
fn json_body(request: &Request) -> bool {
    request.header("content-type").is_some_and(|value| {
        value
            .trim()
            .to_ascii_lowercase()
            .starts_with("application/json")
    })
}

/// The bearer token a request carries, if any.
fn bearer(request: &Request) -> Option<&str> {
    request
        .header("authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|token| !token.is_empty())
}

/// Parse one request head. `None` for anything that is not a plain
/// HTTP/1.x request line with headers.
pub(crate) fn parse_head(head: &[u8]) -> Option<Request> {
    let text = std::str::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let target = first.next()?;
    let version = first.next()?;
    if !version.starts_with("HTTP/1.") || !target.starts_with('/') {
        return None;
    }
    let path = target.split(['?', '#']).next().unwrap_or("/").to_string();
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    Some(Request {
        method,
        path,
        headers,
        body: Vec::new(),
    })
}

pub(crate) fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        410 => "Gone",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        421 => "Misdirected Request",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

pub(crate) fn encode_response(response: &Response, head_only: bool) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason(response.status),
        response.content_type,
        response.body.len()
    );
    for (name, value) in &response.extra {
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    let mut bytes = out.into_bytes();
    if !head_only {
        bytes.extend_from_slice(&response.body);
    }
    bytes
}

/// Serve one connection the phone app's relay carried in: one request, one
/// answer, then close. A pairing on it spends the relay's wrong guesses
/// ([`Route::Relay`]); a listener of this PC's own serves with
/// [`serve_seat`].
pub(crate) async fn serve_connection<S>(
    stream: S,
    core: std::sync::Arc<Core>,
    window: std::sync::Arc<dyn Window>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    serve(stream, core, window, Route::Relay, None).await;
}

/// [`serve_connection`] for a connection taken on a listener of this PC's
/// own ([`Route::Seat`]).
pub(crate) async fn serve_seat<S>(
    stream: S,
    core: std::sync::Arc<Core>,
    window: std::sync::Arc<dyn Window>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    serve(stream, core, window, Route::Seat, None).await;
}

/// What a seat says of a connection's peer before a pairing on it spends
/// the code or reaches the person: refused, the status and word the pairing
/// answers with. The phone app's tailnet seat asks Tailscale who the peer
/// is (`app.rs`).
pub(crate) type Vouch =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), (u16, &'static str)>> + Send>>;

/// [`serve_seat`] for a seat whose pairings first wait on `vouch`; nothing
/// else it serves does.
pub(crate) async fn serve_vouched<S>(
    stream: S,
    core: std::sync::Arc<Core>,
    window: std::sync::Arc<dyn Window>,
    vouch: Vouch,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    serve(stream, core, window, Route::Seat, Some(vouch)).await;
}

async fn serve<S>(
    mut stream: S,
    core: std::sync::Arc<Core>,
    window: std::sync::Arc<dyn Window>,
    route: Route,
    vouch: Option<Vouch>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    // The opening it was taken in, read before a byte of it: a road turned
    // off while it is in hand stays off for it, whatever opens after.
    let era = core.era();
    let read = async {
        let mut buffer = Vec::with_capacity(2048);
        let mut chunk = [0u8; 4096];
        let head_end = loop {
            if let Some(at) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                break at + 4;
            }
            if buffer.len() > MAX_HEAD {
                return Err(413_u16);
            }
            let read = stream.read(&mut chunk).await.map_err(|_| 400_u16)?;
            if read == 0 {
                return Err(400_u16);
            }
            buffer.extend_from_slice(&chunk[..read]);
        };
        let mut request = parse_head(&buffer[..head_end]).ok_or(400_u16)?;
        let length = request
            .header("content-length")
            .map(|value| value.parse::<usize>().map_err(|_| 400_u16))
            .transpose()?
            .unwrap_or(0);
        if !core.accepts_length(&request, length) || request.header("transfer-encoding").is_some() {
            return Err(413_u16);
        }
        let mut body = buffer[head_end..].to_vec();
        while body.len() < length {
            let read = stream.read(&mut chunk).await.map_err(|_| 400_u16)?;
            if read == 0 {
                return Err(400_u16);
            }
            body.extend_from_slice(&chunk[..read]);
        }
        body.truncate(length);
        request.body = body;
        Ok::<Request, u16>(request)
    };
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), read).await;
    let (response, head_only) = match outcome {
        Ok(Ok(request)) => {
            let head_only = request.method == "HEAD";
            let response = if core.waits_for_the_person(&request) {
                core.pair_tls(window.as_ref(), &request, route, vouch).await
            } else {
                let core = std::sync::Arc::clone(&core);
                let window = std::sync::Arc::clone(&window);
                tokio::task::spawn_blocking(move || core.handle_in(era, window.as_ref(), &request))
                    .await
                    .unwrap_or_else(|_| Response::error(500, "internal"))
            };
            (response, head_only)
        }
        Ok(Err(status)) => (Response::error(status, "request"), false),
        Err(_) => return,
    };
    let bytes = encode_response(&response, head_only);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let _ = stream.write_all(&bytes).await;
        let _ = stream.shutdown().await;
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "host.example.test";
    const OWNER: &str = "owner@example.test";

    struct FakeWindow {
        now: i64,
        panes: Vec<PaneView>,
        /// What the window was told of new phones.
        told: Mutex<Vec<(String, i64)>>,
    }

    impl Window for FakeWindow {
        fn now_ms(&self) -> i64 {
            self.now
        }
        fn status(&self) -> StatusView {
            StatusView {
                version: "9.9.9".into(),
                name: "Fixture".into(),
            }
        }
        fn panes(&self) -> Vec<PaneView> {
            self.panes.clone()
        }
        fn paired(&self, name: &str, at_ms: i64) {
            self.told.lock().unwrap().push((name.to_string(), at_ms));
        }
    }

    fn window() -> FakeWindow {
        FakeWindow {
            now: 1_000,
            panes: vec![PaneView {
                id: "term-3".into(),
                agent: "claude".into(),
                name: "checkout-a".into(),
                task: None,
                group: "attention",
                waiting: Some("permission"),
                since_ms: 900,
                question: None,
            }],
            told: Mutex::new(Vec::new()),
        }
    }

    fn core() -> Core {
        let core = Core::new(None, Book::default());
        *core.hosts.lock().unwrap() = Hosts {
            dns_name: Some(HOST.into()),
            listener_port: 5000,
        };
        *core.owner.lock().unwrap() = Some(OWNER.into());
        *core.vapid_public.lock().unwrap() = Some("fixture-vapid".into());
        core
    }

    fn request(method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Request {
        Request {
            method: method.into(),
            path: path.into(),
            headers: headers
                .iter()
                .map(|(name, value)| (name.to_ascii_lowercase(), (*value).to_string()))
                .collect(),
            body: body.as_bytes().to_vec(),
        }
    }

    fn from_tailnet(method: &str, path: &str, extra: &[(&str, &str)], body: &str) -> Request {
        let mut headers = vec![("host", "host.example.test:8443")];
        if method == "POST" && !extra.iter().any(|(name, _)| *name == "content-type") {
            headers.push(("content-type", "application/json"));
        }
        headers.extend_from_slice(extra);
        request(method, path, &headers, body)
    }

    fn paired(core: &Core, window: &FakeWindow) -> String {
        core.pairing
            .lock()
            .unwrap()
            .issue_exact("ABCD2345", window.now);
        let answer = core.handle(
            window,
            &from_tailnet(
                "POST",
                "/api/pair",
                &[
                    ("tailscale-user-login", OWNER),
                    ("content-type", "application/json"),
                ],
                r#"{"code":"ABCD2345","name":"Fixture phone"}"#,
            ),
        );
        assert_eq!(
            answer.status,
            200,
            "{}",
            String::from_utf8_lossy(&answer.body)
        );
        let value: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
        assert_eq!(value["vapidPublicKey"], "fixture-vapid");
        assert_eq!(
            window.told.lock().unwrap().last(),
            Some(&("Fixture phone".to_string(), window.now)),
            "the window is told of the phone it just paired"
        );
        value["token"].as_str().unwrap().to_string()
    }

    /// Saves from many threads land in order: the file ends as the book does.
    #[test]
    fn concurrent_saves_leave_the_last_book_on_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = book::book_path(dir.path());
        let core = std::sync::Arc::new(Core::new(Some(path.clone()), Book::default()));
        let writers: Vec<_> = (0..8_u16)
            .map(|round| {
                let core = std::sync::Arc::clone(&core);
                std::thread::spawn(move || {
                    for step in 0..20_u16 {
                        core.book.lock().unwrap().port = Some(round * 100 + step);
                        core.save();
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().expect("writer");
        }
        // No save after the joins: the last one any writer made must already
        // hold the book's last state.
        assert_eq!(book::load(&path), *core.book.lock().unwrap());
        assert!(!path.with_extension("json.tmp").exists());
    }

    #[test]
    fn a_refused_pairing_tells_the_window_nothing() {
        let core = core();
        let window = window();
        core.pairing
            .lock()
            .unwrap()
            .issue_exact("ABCD2345", window.now);
        let wrong = core.handle(
            &window,
            &from_tailnet(
                "POST",
                "/api/pair",
                &[("tailscale-user-login", OWNER)],
                r#"{"code":"WRONG234","name":"Fixture phone"}"#,
            ),
        );
        assert_eq!(wrong.status, 403);
        assert!(window.told.lock().unwrap().is_empty());
    }

    #[test]
    fn host_header_must_name_this_machine() {
        let core = core();
        let window = window();
        for host in [
            "host.example.test",
            "HOST.example.test:8443",
            "127.0.0.1",
            "127.0.0.1:5000",
        ] {
            let answer = core.handle(&window, &request("GET", "/", &[("host", host)], ""));
            assert_eq!(answer.status, 200, "{host}");
        }
        for host in ["evil.example.test", "127.0.0.1:5001", "localhost", ""] {
            let answer = core.handle(&window, &request("GET", "/", &[("host", host)], ""));
            assert_eq!(answer.status, 421, "{host}");
        }
        let answer = core.handle(&window, &request("GET", "/", &[], ""));
        assert_eq!(answer.status, 421, "no Host at all");
    }

    #[test]
    fn api_without_a_token_is_401_and_with_one_is_200() {
        let core = core();
        let window = window();
        let refused = core.handle(&window, &from_tailnet("GET", "/api/panes", &[], ""));
        assert_eq!(refused.status, 401);
        assert!(
            refused
                .extra
                .iter()
                .any(|(name, _)| *name == "WWW-Authenticate")
        );
        let wrong = core.handle(
            &window,
            &from_tailnet("GET", "/api/panes", &[("authorization", "Bearer nope")], ""),
        );
        assert_eq!(wrong.status, 401);
        let token = paired(&core, &window);
        let bearer = format!("Bearer {token}");
        let answer = core.handle(
            &window,
            &from_tailnet("GET", "/api/panes", &[("authorization", &bearer)], ""),
        );
        assert_eq!(answer.status, 200);
        let status = core.handle(
            &window,
            &from_tailnet("GET", "/api/status", &[("authorization", &bearer)], ""),
        );
        assert_eq!(status.status, 200);
    }

    #[test]
    fn paths_off_the_list_are_404_with_or_without_a_token() {
        let core = core();
        let window = window();
        let token = paired(&core, &window);
        let bearer = format!("Bearer {token}");
        for (method, path) in [
            ("GET", "/api/term_write"),
            ("POST", "/api/panes"),
            ("GET", "/api/push/subscribe"),
            ("GET", "/../Cargo.toml"),
            ("GET", "/ipc/board_snapshot"),
            ("DELETE", "/api/status"),
        ] {
            for headers in [vec![], vec![("authorization", bearer.as_str())]] {
                let answer = core.handle(&window, &from_tailnet(method, path, &headers, ""));
                assert_eq!(answer.status, 404, "{method} {path}");
            }
        }
    }

    #[test]
    fn a_revoked_phone_is_refused_at_once() {
        let core = core();
        let window = window();
        let token = paired(&core, &window);
        let id = core.book.lock().unwrap().devices[0].id.clone();
        assert!(core.book.lock().unwrap().revoke(&id));
        let bearer = format!("Bearer {token}");
        let answer = core.handle(
            &window,
            &from_tailnet("GET", "/api/panes", &[("authorization", &bearer)], ""),
        );
        assert_eq!(answer.status, 401);
    }

    /// A person's change in a phone's trust on the Tailscale road while
    /// another save is in hand: what it takes away is gone at once, and what
    /// it gives — answers to a phone that only reads, bot approval to one
    /// that answers — reaches the phone only once the book that gives it is
    /// written. A grant the disk refuses never reaches the phone, and the
    /// change says so.
    #[test]
    fn a_grant_on_the_tailscale_road_reaches_its_phone_only_once_written() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = book::book_path(dir.path());
        let mut held = Book::default();
        held.pair("Fixture phone", "fixture-token", "d-1".into(), 1_000);
        let core = Arc::new(Core::new(Some(path.clone()), held));
        *core.hosts.lock().unwrap() = Hosts {
            dns_name: Some(HOST.into()),
            listener_port: 5000,
        };
        let window = window();
        // What the phone is told it may do: its status, whether it may
        // answer, and whether it may approve a bot.
        let grants = || {
            let answer = core.handle(
                &window,
                &from_tailnet(
                    "GET",
                    "/api/bots/approvals",
                    &[("authorization", "Bearer fixture-token")],
                    "",
                ),
            );
            let json: serde_json::Value = serde_json::from_slice(&answer.body).unwrap_or_default();
            (
                answer.status,
                json["canAnswer"] == true,
                json["canApproveBots"] == true,
            )
        };
        // The person's change, pressed on another thread while a save is in
        // hand: what the phone is told once the change is made, while
        // nothing can be written, and then what the change answers.
        let during_a_save = |change: fn(&mut Book)| {
            let saving = core.saving.lock().unwrap();
            let (made, making) = std::sync::mpsc::channel();
            let core = &core;
            std::thread::scope(|scope| {
                let pressed = scope.spawn(move || {
                    super::super::write_trust_of(core, |book| {
                        change(book);
                        let _ = made.send(());
                    })
                });
                making.recv().expect("the change was made");
                let told = grants();
                drop(saving);
                (told, pressed.join().expect("the press"))
            })
        };

        assert_eq!(
            during_a_save(|book| book.set_grants("d-1", true, None)),
            ((200, false, false), Ok(())),
            "a phone could answer before the book that lets it was written"
        );
        assert_eq!(
            grants(),
            (200, true, false),
            "answers written down were not given"
        );
        assert!(
            book::load(&path).can_answer("d-1"),
            "the answers given were not written down"
        );

        // The staging file cannot be cleared: the book cannot be written.
        let staging = path.with_extension("json.tmp");
        std::fs::create_dir(&staging).expect("a blocking dir");
        let (told, answered) = during_a_save(|book| book.set_grants("d-1", true, Some(true)));
        assert_eq!(
            told,
            (200, true, false),
            "a phone could approve a bot before the book that lets it was written"
        );
        assert!(
            answered.is_err_and(|error| error.starts_with("phone_link_book_unsaved:")),
            "a bot approval the book could not keep answered as done"
        );
        assert_eq!(
            grants(),
            (200, true, false),
            "a bot approval the book could not keep was given"
        );
        std::fs::remove_dir(&staging).expect("the blocking dir goes");
        assert!(
            !book::load(&path).can_approve_bots("d-1"),
            "a bot approval the book could not keep was written"
        );
        assert_eq!(
            super::super::write_trust_of(&core, |book| book.set_grants("d-1", true, Some(true))),
            Ok(()),
            "a bot approval the book kept"
        );
        assert_eq!(
            grants(),
            (200, true, true),
            "bot approval written down was not given"
        );

        assert_eq!(
            during_a_save(|book| book.set_grants("d-1", false, None)),
            ((200, false, false), Ok(())),
            "a phone made read-only still answered while another save was in hand"
        );
        let written = book::load(&path);
        assert!(
            !written.can_answer("d-1") && !written.can_approve_bots("d-1"),
            "a phone made read-only was not written down"
        );
        assert_eq!(
            during_a_save(|book| {
                book.revoke("d-1");
            }),
            ((401, false, false), Ok(())),
            "a phone revoked was still served while another save was in hand"
        );
        assert!(
            book::load(&path).devices.is_empty(),
            "the revoke was not written down"
        );
    }

    #[test]
    fn pairing_needs_the_machine_owner_and_a_standing_code() {
        let core = core();
        let window = window();
        core.pairing.lock().unwrap().issue_exact("ABCD2345", 0);
        let body = r#"{"code":"ABCD2345","name":"x"}"#;
        let stranger = core.handle(
            &window,
            &from_tailnet(
                "POST",
                "/api/pair",
                &[("tailscale-user-login", "someone@example.test")],
                body,
            ),
        );
        assert_eq!(stranger.status, 403, "another tailnet user may not pair");
        let anonymous = core.handle(&window, &from_tailnet("POST", "/api/pair", &[], body));
        assert_eq!(
            anonymous.status, 403,
            "a request naming no login may not pair"
        );
        let wrong = core.handle(
            &window,
            &from_tailnet(
                "POST",
                "/api/pair",
                &[("tailscale-user-login", OWNER)],
                r#"{"code":"ZZZZZZZZ"}"#,
            ),
        );
        assert_eq!(wrong.status, 403);
        let right = core.handle(
            &window,
            &from_tailnet(
                "POST",
                "/api/pair",
                &[("tailscale-user-login", OWNER)],
                body,
            ),
        );
        assert_eq!(right.status, 200);
        let again = core.handle(
            &window,
            &from_tailnet(
                "POST",
                "/api/pair",
                &[("tailscale-user-login", OWNER)],
                body,
            ),
        );
        assert_eq!(again.status, 410, "a code works once");
        let book = core.book.lock().unwrap();
        assert_eq!(book.devices.len(), 1);
        let token: serde_json::Value = serde_json::from_slice(&right.body).unwrap();
        let token = token["token"].as_str().unwrap();
        assert!(token.len() >= 43, "32 random bytes");
        assert!(!serde_json::to_string(&*book).unwrap().contains(token));
    }

    /// The Tailscale road pairs on the body it always took: a match code a
    /// phone sends there is no part of it, checked or kept.
    #[test]
    fn the_tailscale_road_pairs_on_its_old_body_with_or_without_a_match_code() {
        let core = core();
        let window = window();
        for (body, name) in [
            (r#"{"code":"ABCD2345","name":"Old phone"}"#, "Old phone"),
            (
                r#"{"code":"ABCD2345","name":"New phone","matchCode":"042917"}"#,
                "New phone",
            ),
            (
                r#"{"code":"ABCD2345","name":"Odd phone","matchCode":"none"}"#,
                "Odd phone",
            ),
        ] {
            core.pairing
                .lock()
                .unwrap()
                .issue_exact("ABCD2345", window.now);
            let answer = core.handle(
                &window,
                &from_tailnet(
                    "POST",
                    "/api/pair",
                    &[("tailscale-user-login", OWNER)],
                    body,
                ),
            );
            assert_eq!(answer.status, 200, "{body}");
            let book = core.book.lock().unwrap();
            assert_eq!(book.devices.last().map(|row| row.name.as_str()), Some(name));
            assert!(
                !serde_json::to_string(&*book)
                    .unwrap()
                    .contains(r#""042917""#)
            );
        }
    }

    /// A TLS pairing's match code is six ASCII digits, a leading zero and
    /// all, and nothing that only looks like them.
    #[test]
    fn a_match_code_is_six_ascii_digits() {
        for good in ["000000", "042917", "999999"] {
            assert!(match_code_ok(good), "{good}");
        }
        for bad in [
            "",
            "42917",
            "0429170",
            "04a917",
            " 42917",
            "42917 ",
            "-42917",
            "４２９１７０",
            "۰۴۲",
        ] {
            assert!(!match_code_ok(bad), "{bad}");
        }
    }

    #[test]
    fn with_no_owner_known_nobody_pairs() {
        let core = core();
        *core.owner.lock().unwrap() = None;
        let window = window();
        core.pairing.lock().unwrap().issue_exact("ABCD2345", 0);
        let answer = core.handle(
            &window,
            &from_tailnet(
                "POST",
                "/api/pair",
                &[("tailscale-user-login", OWNER)],
                r#"{"code":"ABCD2345"}"#,
            ),
        );
        assert_eq!(answer.status, 403);
    }

    #[test]
    fn answers_carry_no_path_command_line_or_screen_text() {
        let core = core();
        let window = window();
        let token = paired(&core, &window);
        let bearer = format!("Bearer {token}");
        let answer = core.handle(
            &window,
            &from_tailnet("GET", "/api/panes", &[("authorization", &bearer)], ""),
        );
        let text = String::from_utf8(answer.body).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let pane = &value["panes"][0];
        let keys: Vec<&str> = pane
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        for key in &keys {
            assert!(
                ["id", "agent", "name", "task", "group", "waiting", "sinceMs"].contains(key),
                "unexpected field {key}"
            );
        }
        assert!(!text.contains('/'), "no path-shaped value: {text}");
    }

    #[test]
    fn a_subscription_is_kept_only_when_it_is_a_real_push_endpoint() {
        let core = core();
        let window = window();
        let token = paired(&core, &window);
        let bearer = format!("Bearer {token}");
        let bad = core.handle(
            &window,
            &from_tailnet(
                "POST",
                "/api/push/subscribe",
                &[("authorization", &bearer)],
                r#"{"endpoint":"http://web.push.apple.com/x","keys":{"p256dh":"a","auth":"b"}}"#,
            ),
        );
        assert_eq!(bad.status, 400);
        let elsewhere = core.handle(
            &window,
            &from_tailnet(
                "POST",
                "/api/push/subscribe",
                &[("authorization", &bearer)],
                r#"{"endpoint":"https://host.example.test:8443/api/pair","keys":{"p256dh":"BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4","auth":"BTBZMqHH6r4Tts7J_aSIgg"}}"#,
            ),
        );
        assert_eq!(
            elsewhere.status, 400,
            "a push service is the only place the window posts to"
        );
        let good = core.handle(
            &window,
            &from_tailnet(
                "POST",
                "/api/push/subscribe",
                &[("authorization", &bearer)],
                r#"{"endpoint":"https://web.push.apple.com/x","keys":{"p256dh":"BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4","auth":"BTBZMqHH6r4Tts7J_aSIgg"}}"#,
            ),
        );
        assert_eq!(good.status, 200);
        assert_eq!(core.book.lock().unwrap().push_targets().len(), 1);
        let off = core.handle(
            &window,
            &from_tailnet(
                "POST",
                "/api/push/unsubscribe",
                &[("authorization", &bearer)],
                "",
            ),
        );
        assert_eq!(off.status, 200);
        assert!(core.book.lock().unwrap().push_targets().is_empty());
    }

    #[test]
    fn the_app_shell_is_served_without_a_token_under_a_strict_policy() {
        let core = core();
        let window = window();
        for path in [
            "/",
            "/pair",
            "/phone.js",
            "/markdown.js",
            "/chart.js",
            "/diagram.js",
            "/answer-charts.js",
            "/phone-figures.js",
            "/phone-work.js",
            "/phone-task.js",
            "/phone-assistant.js",
            "/sw.js",
            "/tokens.css",
            "/manifest.webmanifest",
        ] {
            let answer = core.handle(&window, &from_tailnet("GET", path, &[], ""));
            assert_eq!(answer.status, 200, "{path}");
            assert!(
                answer
                    .extra
                    .iter()
                    .any(|(name, value)| *name == "Content-Security-Policy"
                        && value.contains("frame-ancestors 'none'"))
            );
            assert!(
                answer
                    .extra
                    .iter()
                    .any(|(name, value)| *name == "Cache-Control" && value == "no-store")
            );
        }
    }

    #[test]
    fn a_post_that_is_not_json_is_refused_before_it_is_read() {
        let core = core();
        let window = window();
        core.pairing.lock().unwrap().issue_exact("ABCD2345", 0);
        let answer = core.handle(
            &window,
            &from_tailnet(
                "POST",
                "/api/pair",
                &[
                    ("tailscale-user-login", OWNER),
                    ("content-type", "text/plain"),
                ],
                r#"{"code":"ABCD2345"}"#,
            ),
        );
        assert_eq!(answer.status, 415);
        assert_eq!(
            core.pairing.lock().unwrap().standing_until(1),
            Some(book::CODE_LIFETIME_MS),
            "a refused request does not spend the code"
        );
    }

    #[test]
    fn request_heads_parse_and_junk_does_not() {
        let parsed = parse_head(
            b"GET /api/panes?x=1 HTTP/1.1\r\nHost: host.example.test\r\nAuthorization: Bearer t\r\n\r\n",
        )
        .expect("a request");
        assert_eq!(parsed.method, "GET");
        assert_eq!(parsed.path, "/api/panes");
        assert_eq!(parsed.header("host"), Some("host.example.test"));
        assert_eq!(parsed.header("authorization"), Some("Bearer t"));
        assert!(parse_head(b"GET http://elsewhere/ HTTP/1.1\r\n\r\n").is_none());
        assert!(parse_head(b"\xff\xfe\r\n\r\n").is_none());
        assert!(parse_head(b"GET / SPDY/3\r\n\r\n").is_none());
    }

    #[test]
    fn a_head_request_gets_headers_without_a_body() {
        let response = Response::text(200, "text/plain", "hello");
        let full = encode_response(&response, false);
        let head = encode_response(&response, true);
        assert!(full.ends_with(b"hello"));
        assert!(!head.ends_with(b"hello"));
        assert!(String::from_utf8_lossy(&head).contains("Content-Length: 5"));
    }

    fn sample_question(id: &str, text: &str) -> QuestionView {
        use super::super::view::{QuestionItemView, QuestionOptionView};
        QuestionView {
            question_id: id.into(),
            questions: vec![QuestionItemView {
                question: text.into(),
                header: Some("Mode".into()),
                multi_select: false,
                options: vec![
                    QuestionOptionView {
                        label: "Option A".into(),
                        description: None,
                    },
                    QuestionOptionView {
                        label: "Option B".into(),
                        description: Some("Second".into()),
                    },
                ],
            }],
        }
    }

    #[test]
    fn read_only_device_strips_question_and_refuses_answer_with_403() {
        let core = core();
        let mut window = window();
        window.panes = vec![PaneView {
            id: "term-7".into(),
            agent: "claude".into(),
            name: "checkout-a".into(),
            task: None,
            group: "attention",
            waiting: Some("question"),
            since_ms: 900,
            question: Some(sample_question("0123456789abcdef", "Pick one?")),
        }];
        let token = paired(&core, &window);
        let bearer = format!("Bearer {token}");

        let panes = core.handle(
            &window,
            &from_tailnet("GET", "/api/panes", &[("authorization", &bearer)], ""),
        );
        assert_eq!(panes.status, 200);
        let value: serde_json::Value = serde_json::from_slice(&panes.body).unwrap();
        assert_eq!(value["canAnswer"], false);
        assert!(value["panes"][0].get("question").is_none());

        let answer = core.handle(
            &window,
            &from_tailnet(
                "POST",
                "/api/panes/answer",
                &[("authorization", &bearer)],
                r#"{"paneId":"term-7","questionId":"0123456789abcdef","selections":[{"indices":[0],"other":""}]}"#,
            ),
        );
        assert_eq!(answer.status, 403);
        let err: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
        assert_eq!(err["error"], "read-only");
    }

    #[test]
    fn authorized_device_gets_question_and_permission_pane_is_excluded() {
        struct OutcomeWindow {
            panes: Vec<PaneView>,
        }
        impl Window for OutcomeWindow {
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
                self.panes.clone()
            }
            fn answer_question(
                &self,
                pane_id: &str,
                _question_id: &str,
                _selections: Vec<zerocode_core::ask::AskSelection>,
            ) -> AnswerOutcome {
                match pane_id {
                    "term-3" => AnswerOutcome::PermissionExcluded,
                    "term-7" => AnswerOutcome::Answered,
                    "term-8" => AnswerOutcome::InFlight,
                    "term-9" => AnswerOutcome::InvalidAnswer,
                    "term-10" => AnswerOutcome::Failed("pty".into()),
                    _ => AnswerOutcome::NotFound,
                }
            }
        }

        let core = core();
        let fake = window();
        let token = paired(&core, &fake);
        let device_id = core.book.lock().unwrap().devices[0].id.clone();
        assert!(core.book.lock().unwrap().set_can_answer(&device_id, true));
        let bearer = format!("Bearer {token}");

        let win = OutcomeWindow {
            panes: vec![
                PaneView {
                    id: "term-3".into(),
                    agent: "claude".into(),
                    name: "checkout-a".into(),
                    task: None,
                    group: "attention",
                    waiting: Some("permission"),
                    since_ms: 900,
                    question: None,
                },
                PaneView {
                    id: "term-7".into(),
                    agent: "claude".into(),
                    name: "checkout-b".into(),
                    task: None,
                    group: "attention",
                    waiting: Some("question"),
                    since_ms: 950,
                    question: Some(sample_question("0123456789abcdef", "Pick one?")),
                },
            ],
        };

        let panes = core.handle(
            &win,
            &from_tailnet("GET", "/api/panes", &[("authorization", &bearer)], ""),
        );
        assert_eq!(panes.status, 200);
        let value: serde_json::Value = serde_json::from_slice(&panes.body).unwrap();
        assert_eq!(value["canAnswer"], true);
        assert!(value["panes"][0].get("question").is_none());
        assert_eq!(
            value["panes"][1]["question"]["questionId"],
            "0123456789abcdef"
        );

        let perm = core.handle(
            &win,
            &from_tailnet(
                "POST",
                "/api/panes/answer",
                &[("authorization", &bearer)],
                r#"{"paneId":"term-3","questionId":"0123456789abcdef","selections":[{"indices":[0],"other":""}]}"#,
            ),
        );
        assert_eq!(perm.status, 403);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&perm.body).unwrap()["error"],
            "permission-not-allowed"
        );

        let not_json = core.handle(
            &win,
            &from_tailnet(
                "POST",
                "/api/panes/answer",
                &[("authorization", &bearer), ("content-type", "text/plain")],
                "{}",
            ),
        );
        assert_eq!(not_json.status, 415);

        let bad_body = core.handle(
            &win,
            &from_tailnet(
                "POST",
                "/api/panes/answer",
                &[("authorization", &bearer)],
                r#"{"paneId":" ","questionId":"q","selections":[{"indices":[0]}]}"#,
            ),
        );
        assert_eq!(bad_body.status, 400);

        let empty_sel = core.handle(
            &win,
            &from_tailnet(
                "POST",
                "/api/panes/answer",
                &[("authorization", &bearer)],
                r#"{"paneId":"term-7","questionId":"q","selections":[]}"#,
            ),
        );
        assert_eq!(empty_sel.status, 400);

        for (pane_id, status, err) in [
            ("term-99", 404, "not-found"),
            ("term-8", 409, "answer-in-flight"),
            ("term-9", 400, "invalid-answer"),
            ("term-10", 500, "answer-failed"),
        ] {
            let body = format!(
                r#"{{"paneId":"{pane_id}","questionId":"0123456789abcdef","selections":[{{"indices":[0],"other":""}}]}}"#
            );
            let resp = core.handle(
                &win,
                &from_tailnet(
                    "POST",
                    "/api/panes/answer",
                    &[("authorization", &bearer)],
                    &body,
                ),
            );
            assert_eq!(resp.status, status, "{pane_id}");
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&resp.body).unwrap()["error"],
                err
            );
        }

        let ok = core.handle(
            &win,
            &from_tailnet(
                "POST",
                "/api/panes/answer",
                &[("authorization", &bearer)],
                r#"{"paneId":"term-7","questionId":"0123456789abcdef","selections":[{"indices":[0],"other":""}]}"#,
            ),
        );
        assert_eq!(ok.status, 200);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&ok.body).unwrap()["answered"],
            true
        );
    }

    #[test]
    fn desktop_and_phone_racing_same_question_accepts_only_first_valid_answer() {
        use std::sync::{Arc, Barrier};

        struct RaceState {
            active_question: Option<QuestionView>,
            delivered: Vec<(String, String)>,
        }

        struct RacingWindow {
            state: Mutex<RaceState>,
        }

        impl RacingWindow {
            fn answer_from(&self, who: &str, pane_id: &str, question_id: &str) -> AnswerOutcome {
                if pane_id != "term-7" {
                    return AnswerOutcome::NotFound;
                }
                let mut state = self.state.lock().unwrap();
                let Some(active) = state.active_question.as_ref() else {
                    return AnswerOutcome::QuestionChanged;
                };
                if active.question_id != question_id {
                    return AnswerOutcome::QuestionChanged;
                }
                state
                    .delivered
                    .push((who.to_string(), question_id.to_string()));
                state.active_question = None;
                AnswerOutcome::Answered
            }
        }

        impl Window for RacingWindow {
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
                let state = self.state.lock().unwrap();
                vec![PaneView {
                    id: "term-7".into(),
                    agent: "claude".into(),
                    name: "checkout-a".into(),
                    task: None,
                    group: if state.active_question.is_some() {
                        "attention"
                    } else {
                        "working"
                    },
                    waiting: state.active_question.as_ref().map(|_| "question"),
                    since_ms: 900,
                    question: state.active_question.clone(),
                }]
            }
            fn answer_question(
                &self,
                pane_id: &str,
                question_id: &str,
                _selections: Vec<zerocode_core::ask::AskSelection>,
            ) -> AnswerOutcome {
                self.answer_from("phone", pane_id, question_id)
            }
        }

        let core = Arc::new(core());
        let win = Arc::new(RacingWindow {
            state: Mutex::new(RaceState {
                active_question: Some(sample_question("1111111111111111", "First question?")),
                delivered: Vec::new(),
            }),
        });
        let token = paired(&core, &window());
        let device_id = core.book.lock().unwrap().devices[0].id.clone();
        assert!(core.book.lock().unwrap().set_can_answer(&device_id, true));
        let bearer = format!("Bearer {token}");

        let barrier = Arc::new(Barrier::new(2));
        let phone_core = Arc::clone(&core);
        let phone_win = Arc::clone(&win);
        let phone_barrier = Arc::clone(&barrier);
        let phone_bearer = bearer.clone();
        let phone_thread = std::thread::spawn(move || {
            phone_barrier.wait();
            phone_core.handle(
                phone_win.as_ref(),
                &from_tailnet(
                    "POST",
                    "/api/panes/answer",
                    &[("authorization", &phone_bearer)],
                    r#"{"paneId":"term-7","questionId":"1111111111111111","selections":[{"indices":[0],"other":""}]}"#,
                ),
            )
        });

        let desktop_win = Arc::clone(&win);
        let desktop_barrier = Arc::clone(&barrier);
        let desktop_thread = std::thread::spawn(move || {
            desktop_barrier.wait();
            desktop_win.answer_from("desktop", "term-7", "1111111111111111")
        });

        let phone_resp = phone_thread.join().unwrap();
        let desktop_outcome = desktop_thread.join().unwrap();

        let phone_won = phone_resp.status == 200;
        let desktop_won = desktop_outcome == AnswerOutcome::Answered;
        assert_ne!(phone_won, desktop_won, "exactly one answer must win");
        if !phone_won {
            assert_eq!(phone_resp.status, 409);
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&phone_resp.body).unwrap()["error"],
                "question-changed"
            );
        }
        if !desktop_won {
            assert_eq!(desktop_outcome, AnswerOutcome::QuestionChanged);
        }
        assert_eq!(win.state.lock().unwrap().delivered.len(), 1);

        // Both desktop and phone observe the question cleared.
        assert!(win.panes()[0].question.is_none());
        let phone_panes = core.handle(
            win.as_ref(),
            &from_tailnet("GET", "/api/panes", &[("authorization", &bearer)], ""),
        );
        assert_eq!(phone_panes.status, 200);
        let panes_json: serde_json::Value = serde_json::from_slice(&phone_panes.body).unwrap();
        assert!(panes_json["panes"][0].get("question").is_none());

        // A new question appears; a late retry carrying the old questionId
        // is rejected with 409 and never delivered to the new question.
        win.state.lock().unwrap().active_question =
            Some(sample_question("2222222222222222", "Second question?"));
        let late_retry = core.handle(
            win.as_ref(),
            &from_tailnet(
                "POST",
                "/api/panes/answer",
                &[("authorization", &bearer)],
                r#"{"paneId":"term-7","questionId":"1111111111111111","selections":[{"indices":[1],"other":""}]}"#,
            ),
        );
        assert_eq!(late_retry.status, 409);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&late_retry.body).unwrap()["error"],
            "question-changed"
        );
        let state = win.state.lock().unwrap();
        assert_eq!(state.delivered.len(), 1);
        assert_eq!(
            state
                .active_question
                .as_ref()
                .map(|q| q.question_id.as_str()),
            Some("2222222222222222")
        );
    }

    #[test]
    fn invalid_phone_selections_return_400_invalid_answer() {
        use super::super::view::{MAX_PHONE_OTHER_BYTES, validate_phone_selections};
        use zerocode_core::ask::{AskOption, AskPrompt, AskQuestion};

        struct ValidatingWindow {
            prompt: AskPrompt,
            qid: String,
        }
        impl Window for ValidatingWindow {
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
            fn answer_question(
                &self,
                pane_id: &str,
                question_id: &str,
                selections: Vec<zerocode_core::ask::AskSelection>,
            ) -> AnswerOutcome {
                if pane_id != "term-7" {
                    return AnswerOutcome::NotFound;
                }
                if question_id != self.qid {
                    return AnswerOutcome::QuestionChanged;
                }
                if !validate_phone_selections(&self.prompt, &selections) {
                    return AnswerOutcome::InvalidAnswer;
                }
                AnswerOutcome::Answered
            }
        }

        let core = core();
        let token = paired(&core, &window());
        let device_id = core.book.lock().unwrap().devices[0].id.clone();
        assert!(core.book.lock().unwrap().set_can_answer(&device_id, true));
        let bearer = format!("Bearer {token}");

        let win = ValidatingWindow {
            prompt: AskPrompt {
                questions: vec![AskQuestion {
                    question: "Pick one?".into(),
                    header: None,
                    multi_select: false,
                    options: vec![
                        AskOption {
                            label: "A".into(),
                            description: None,
                        },
                        AskOption {
                            label: "B".into(),
                            description: None,
                        },
                    ],
                }],
            },
            qid: "0123456789abcdef".into(),
        };

        let over_other = format!(
            r#"{{"paneId":"term-7","questionId":"0123456789abcdef","selections":[{{"indices":[],"other":"{}"}}]}}"#,
            "x".repeat(MAX_PHONE_OTHER_BYTES + 1)
        );
        for payload in [
            r#"{"paneId":"term-7","questionId":"0123456789abcdef","selections":[{"indices":[4000000000],"other":""}]}"#.to_string(),
            r#"{"paneId":"term-7","questionId":"0123456789abcdef","selections":[{"indices":[2],"other":""}]}"#.to_string(),
            r#"{"paneId":"term-7","questionId":"0123456789abcdef","selections":[{"indices":[0],"other":""},{"indices":[1],"other":""}]}"#.to_string(),
            r#"{"paneId":"term-7","questionId":"0123456789abcdef","selections":[{"indices":[0,1],"other":""}]}"#.to_string(),
            r#"{"paneId":"term-7","questionId":"0123456789abcdef","selections":[{"indices":[],"other":"\u0003"}]}"#.to_string(),
            r#"{"paneId":"term-7","questionId":"0123456789abcdef","selections":[{"indices":[],"other":"\u001b[A"}]}"#.to_string(),
            r#"{"paneId":"term-7","questionId":"0123456789abcdef","selections":[{"indices":[],"other":"\u0000"}]}"#.to_string(),
            over_other,
        ] {
            let resp = core.handle(
                &win,
                &from_tailnet(
                    "POST",
                    "/api/panes/answer",
                    &[("authorization", &bearer)],
                    &payload,
                ),
            );
            assert_eq!(resp.status, 400, "{payload}");
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&resp.body).unwrap()["error"],
                "invalid-answer",
                "{payload}"
            );
        }

        let valid = core.handle(
            &win,
            &from_tailnet(
                "POST",
                "/api/panes/answer",
                &[("authorization", &bearer)],
                r#"{"paneId":"term-7","questionId":"0123456789abcdef","selections":[{"indices":[1],"other":"line 1\nline 2"}]}"#,
            ),
        );
        assert_eq!(valid.status, 200);
    }

    #[test]
    fn bot_approvals_route_enforces_device_permission_and_allow_once_only() {
        use crate::bots_runtime::{BotApproval, BotsRuntime};

        struct BotApprovalWindow {
            runtime: BotsRuntime,
        }
        impl Window for BotApprovalWindow {
            fn now_ms(&self) -> i64 {
                1_000
            }
            fn status(&self) -> StatusView {
                StatusView {
                    version: "1.1.210".into(),
                    name: "Fixture".into(),
                }
            }
            fn panes(&self) -> Vec<PaneView> {
                Vec::new()
            }
            fn bot_approvals(&self) -> Vec<BotApproval> {
                self.runtime
                    .approvals_snapshot()
                    .into_iter()
                    .filter(|card| card.status == "pending" && card.kind == "approval")
                    .collect()
            }
            fn resolve_bot_approval(
                &self,
                approval_id: &str,
                decision: &str,
            ) -> Result<BotApproval, String> {
                crate::cmd::bots::resolve_bot_approval_remote_in(
                    &self.runtime,
                    approval_id,
                    decision,
                )
            }
        }

        let win = BotApprovalWindow {
            runtime: BotsRuntime::default(),
        };
        let _question_waiter = win.runtime.register_approval_waiter(BotApproval {
            id: "appr-question-1".into(),
            bot_id: "bot-1".into(),
            channel_id: "ch-main".into(),
            trigger_seq: None,
            tool: "AskUserQuestion".into(),
            summary: "Pick one".into(),
            created_at_ms: 1_001,
            status: "pending".into(),
            kind: "question".into(),
            questions: Vec::new(),
        });
        let _waiter = win.runtime.register_approval_waiter(BotApproval {
            id: "appr-phone-1".into(),
            bot_id: "bot-1".into(),
            channel_id: "ch-main".into(),
            trigger_seq: None,
            tool: "Bash".into(),
            summary: "Run cargo test".into(),
            created_at_ms: 1_000,
            status: "pending".into(),
            kind: "approval".into(),
            questions: Vec::new(),
        });

        let core = core();
        let token = paired(&core, &window());
        let device_id = core.book.lock().unwrap().devices[0].id.clone();
        let bearer = format!("Bearer {token}");

        // Read-only device sees empty list and gets 403 on resolve.
        let list_ro = core.handle(
            &win,
            &from_tailnet(
                "GET",
                "/api/bots/approvals",
                &[("authorization", &bearer)],
                "",
            ),
        );
        assert_eq!(list_ro.status, 200);
        let list_ro_json: serde_json::Value = serde_json::from_slice(&list_ro.body).unwrap();
        assert_eq!(list_ro_json["approvals"].as_array().unwrap().len(), 0);

        let resolve_ro = core.handle(
            &win,
            &from_tailnet(
                "POST",
                "/api/bots/approvals/resolve",
                &[("authorization", &bearer)],
                r#"{"approvalId":"appr-phone-1","decision":"allow_once"}"#,
            ),
        );
        assert_eq!(resolve_ro.status, 403);

        // Answering questions is not approving a bot's tool: a phone allowed
        // to answer still sees no approval and resolves none.
        let list = || {
            let answer = core.handle(
                &win,
                &from_tailnet(
                    "GET",
                    "/api/bots/approvals",
                    &[("authorization", &bearer)],
                    "",
                ),
            );
            assert_eq!(answer.status, 200);
            serde_json::from_slice::<serde_json::Value>(&answer.body).unwrap()
        };
        let resolve = |id: &str, decision: &str| {
            let answer = core.handle(
                &win,
                &from_tailnet(
                    "POST",
                    "/api/bots/approvals/resolve",
                    &[("authorization", &bearer)],
                    &format!(r#"{{"approvalId":"{id}","decision":"{decision}"}}"#),
                ),
            );
            let body = serde_json::from_slice::<serde_json::Value>(&answer.body).unwrap();
            (answer.status, body)
        };
        assert!(core.book.lock().unwrap().set_can_answer(&device_id, true));
        let answer_only = list();
        assert_eq!(answer_only["canAnswer"], true);
        assert_eq!(answer_only["canApproveBots"], false);
        assert_eq!(
            answer_only["approvals"].as_array().unwrap().len(),
            0,
            "answering alone listed what a bot asks to run"
        );
        let (status, refused) = resolve("appr-phone-1", "allow_once");
        assert_eq!(status, 403, "answering alone resolved a bot approval");
        assert_eq!(refused["error"], "bot-approval-not-allowed");

        // Its own grant: the pending approval is listed and resolved once at
        // a time; allow_always stays refused and a question card is no tool.
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_can_approve_bots(&device_id, true)
        );
        let list_rw = core.handle(
            &win,
            &from_tailnet(
                "GET",
                "/api/bots/approvals",
                &[("authorization", &bearer)],
                "",
            ),
        );
        assert_eq!(list_rw.status, 200);
        let list_rw_json: serde_json::Value = serde_json::from_slice(&list_rw.body).unwrap();
        assert_eq!(list_rw_json["approvals"].as_array().unwrap().len(), 1);

        let always = core.handle(
            &win,
            &from_tailnet(
                "POST",
                "/api/bots/approvals/resolve",
                &[("authorization", &bearer)],
                r#"{"approvalId":"appr-phone-1","decision":"allow_always"}"#,
            ),
        );
        assert_eq!(always.status, 403);

        let question_attempt = core.handle(
            &win,
            &from_tailnet(
                "POST",
                "/api/bots/approvals/resolve",
                &[("authorization", &bearer)],
                r#"{"approvalId":"appr-question-1","decision":"allow_once"}"#,
            ),
        );
        assert_ne!(question_attempt.status, 200);

        let once = core.handle(
            &win,
            &from_tailnet(
                "POST",
                "/api/bots/approvals/resolve",
                &[("authorization", &bearer)],
                r#"{"approvalId":"appr-phone-1","decision":"allow_once"}"#,
            ),
        );
        assert_eq!(once.status, 200);
        let once_json: serde_json::Value = serde_json::from_slice(&once.body).unwrap();
        assert_eq!(once_json["resolved"]["status"], "allowed");

        let pending = |id: &str| BotApproval {
            id: id.into(),
            bot_id: "bot-1".into(),
            channel_id: "ch-main".into(),
            trigger_seq: None,
            tool: "Bash".into(),
            summary: "Run cargo build".into(),
            created_at_ms: 1_002,
            status: "pending".into(),
            kind: "approval".into(),
            questions: Vec::new(),
        };
        let _rejected = win
            .runtime
            .register_approval_waiter(pending("appr-phone-2"));
        let (status, rejected) = resolve("appr-phone-2", "reject_once");
        assert_eq!(status, 200);
        assert_eq!(rejected["resolved"]["status"], "denied");

        // Read-only again takes the grant away, and answers turned back on
        // do not bring it back: the next approval waits for the window.
        let _held = win
            .runtime
            .register_approval_waiter(pending("appr-phone-3"));
        assert!(core.book.lock().unwrap().set_can_answer(&device_id, false));
        let read_only = list();
        assert_eq!(read_only["canApproveBots"], false);
        assert_eq!(read_only["approvals"].as_array().unwrap().len(), 0);
        let (status, refused) = resolve("appr-phone-3", "allow_once");
        assert_eq!(
            (status, refused["error"].as_str()),
            (403, Some("read-only"))
        );
        assert!(core.book.lock().unwrap().set_can_answer(&device_id, true));
        let answering_again = list();
        assert_eq!(answering_again["canAnswer"], true);
        assert_eq!(
            answering_again["canApproveBots"], false,
            "bot approval came back with answers"
        );
        assert_eq!(answering_again["approvals"].as_array().unwrap().len(), 0);
        let (status, refused) = resolve("appr-phone-3", "allow_once");
        assert_eq!(
            (status, refused["error"].as_str()),
            (403, Some("bot-approval-not-allowed"))
        );
        assert!(
            win.runtime
                .approvals_snapshot()
                .iter()
                .any(|card| card.id == "appr-phone-3" && card.status == "pending"),
            "a refused phone resolved the approval anyway"
        );
    }

    const REQUEST: &str = "123e4567-e89b-42d3-a456-426614174000";

    /// An assistant conversation started: agent, model, effort.
    type Started = (String, Option<String>, Option<String>);

    /// A window with agents a phone may give work to.
    struct WorkWindow {
        request: Mutex<Option<super::super::pending::Pending>>,
        now: std::sync::atomic::AtomicI64,
        roots: Mutex<Vec<PathBuf>>,
        started: Mutex<Vec<workspace::Task>>,
        panes: Vec<PaneView>,
        /// Each pane a phone may name as it stands now: its view, and its
        /// seat or why it takes no work. What stands after a seat's `@` is
        /// the turn it rests after, which is no part of its identity.
        seats: Mutex<Vec<(PaneView, Result<String, Unready>)>>,
        targets: Vec<CuTarget>,
        in_use: std::sync::atomic::AtomicBool,
        outcome: Mutex<InstructOutcome>,
        /// What may have been typed: pane, seat, words.
        sent: Mutex<Vec<(String, String, String)>>,
        stops: std::sync::atomic::AtomicUsize,
        assistants: Mutex<Vec<Started>>,
        /// Direct real-device calls recorded by `POST /api/cu/device`.
        device_calls: Mutex<Vec<(String, serde_json::Value)>>,
        /// When set, the next hand-over meets the test twice on it: once
        /// under way, and once to finish, as a delivery waits for its pane.
        gate: Mutex<Option<std::sync::Arc<std::sync::Barrier>>>,
    }

    impl Window for WorkWindow {
        fn answer_request(
            &self,
            pane: &str,
            selections: &[zerocode_core::ask::AskSelection],
            valid: &dyn Fn(&str) -> bool,
        ) -> AnswerOutcome {
            let mut current = self.request.lock().unwrap();
            let Some(prompt) = current.as_ref().filter(|p| valid(&p.binding(pane))) else {
                return AnswerOutcome::QuestionChanged;
            };
            if prompt.answer(selections).is_none() {
                return AnswerOutcome::InvalidAnswer;
            }
            *current = None;
            AnswerOutcome::Answered
        }
        fn project_roots(&self) -> Vec<PathBuf> {
            self.roots.lock().unwrap().clone()
        }
        fn task_agents(&self) -> Vec<assistant::Provider> {
            vec![assistant::Provider {
                id: "fixture",
                name: "Fixture",
            }]
        }
        fn task_models(&self, _: &str) -> Vec<crate::slash_catalog::ModelRow> {
            vec![crate::slash_catalog::ModelRow {
                id: "test-model".into(),
                display_name: "Test".into(),
                provider: "fixture".into(),
                family: None,
            }]
        }
        fn start_task(
            &self,
            task: workspace::Task,
            current: &dyn Fn() -> bool,
        ) -> Result<String, &'static str> {
            if !current() {
                return Err("root-changed");
            }
            self.started.lock().unwrap().push(task);
            Ok("term-7".into())
        }
        fn now_ms(&self) -> i64 {
            self.now.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn status(&self) -> StatusView {
            StatusView {
                version: "9.9.9".into(),
                name: "Fixture".into(),
            }
        }
        fn panes(&self) -> Vec<PaneView> {
            self.panes.clone()
        }
        fn work(&self) -> Vec<review::Work> {
            self.seats
                .lock()
                .unwrap()
                .iter()
                .map(|(pane, result)| {
                    let mut info = review::Info::default();
                    let identity = result.as_ref().map_or_else(
                        |_| pane.id.clone(),
                        |seat| seat.split('@').next().unwrap_or_default().to_string(),
                    );
                    info.instruct_blocked = result.as_ref().err().map(|why| why.word());
                    if pane.group == "attention" {
                        info.request = self.request.lock().unwrap().clone();
                    }
                    let send = result.as_ref().ok().map(|now| instruction::Seat {
                        now: now.clone(),
                        identity: identity.clone(),
                    });
                    review::Work {
                        pane: pane.clone(),
                        identity,
                        info,
                        send,
                    }
                })
                .collect()
        }
        fn history(&self, _: &str, _: &str, _: LogRead) -> Option<review::Page> {
            if let Some(gate) = self.gate.lock().unwrap().take() {
                gate.wait();
                gate.wait();
            }
            Some(review::Page::default())
        }
        fn assistants(&self) -> Vec<assistant::Provider> {
            vec![
                assistant::Provider {
                    id: "first",
                    name: "First",
                },
                assistant::Provider {
                    id: "second",
                    name: "Second",
                },
                // A catalog agent whose wire takes an effort at its start.
                assistant::Provider {
                    id: "claude",
                    name: "Claude",
                },
            ]
        }
        fn voice(&self, action: voice::Action<'_>) -> Option<serde_json::Value> {
            let id = "local-inquiry";
            match action {
                voice::Action::Dial {
                    provider: "test",
                    task,
                    ..
                } => (task != "timeout").then(|| json!({"initiated":true, "callId":id})),
                voice::Action::Status(call) if call == id => {
                    let gate = self.gate.lock().unwrap().take();
                    if let Some(gate) = gate {
                        gate.wait();
                        gate.wait();
                    }
                    Some(json!({"found":true,"call":{"callId":id,"state":"active"}}))
                }
                voice::Action::End(call) if call == id => Some(json!({"success":true})),
                _ => None,
            }
        }
        fn start_assistant(
            &self,
            agent: &str,
            model: Option<&str>,
            effort: Option<&str>,
        ) -> Option<Box<dyn assistant::Conversation>> {
            self.assistants.lock().unwrap().push((
                agent.into(),
                model.map(Into::into),
                effort.map(Into::into),
            ));
            struct Echo(String, Mutex<String>);
            impl assistant::Conversation for Echo {
                fn send(
                    &mut self,
                    text: &str,
                    _: Option<assistant::Photo>,
                ) -> Result<(), &'static str> {
                    self.1.lock().unwrap().push_str(text);
                    Ok(())
                }
                fn read(&mut self, _: u64) -> Option<serde_json::Value> {
                    Some(json!({"source":self.0,"reply":*self.1.lock().unwrap()}))
                }
                // A message that trails off keeps the reply under way.
                fn busy(&self) -> bool {
                    self.1.lock().unwrap().ends_with('…')
                }
                fn cancel(&mut self) -> Result<(), &'static str> {
                    self.1.lock().unwrap().push_str(" [stopped]");
                    Ok(())
                }
                fn set_model(&mut self, model: &str) -> Result<(), &'static str> {
                    self.1
                        .lock()
                        .unwrap()
                        .push_str(&format!(" [model {model}]"));
                    Ok(())
                }
            }
            Some(Box::new(Echo(agent.into(), Mutex::default())))
        }
        fn instructable(&self) -> Vec<Instructable> {
            self.seats
                .lock()
                .unwrap()
                .iter()
                .filter_map(|(view, seat)| {
                    seat.clone().ok().map(|seat| Instructable {
                        view: view.clone(),
                        identity: seat.split('@').next().unwrap_or_default().to_string(),
                        seat,
                    })
                })
                .collect()
        }
        fn instruct_seat(&self, pane_id: &str) -> Result<String, Unready> {
            self.seats
                .lock()
                .unwrap()
                .iter()
                .find(|(view, _)| view.id == pane_id)
                .map_or(Err(Unready::NotFound), |(_, seat)| seat.clone())
        }
        fn instruct(&self, pane_id: &str, seat: &str, prompt: String) -> InstructOutcome {
            let gate = self.gate.lock().unwrap().take();
            if let Some(gate) = gate {
                gate.wait();
                gate.wait();
            }
            let outcome = *self.outcome.lock().unwrap();
            if matches!(
                outcome,
                InstructOutcome::Accepted | InstructOutcome::Unknown
            ) {
                self.sent
                    .lock()
                    .unwrap()
                    .push((pane_id.to_string(), seat.to_string(), prompt));
            }
            outcome
        }
        fn cu_targets(&self) -> Vec<CuTarget> {
            self.targets.clone()
        }
        fn real_device_in_use(&self) -> bool {
            self.in_use.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn stop_computer_use(&self) -> bool {
            self.stops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            true
        }
        fn cu_device(
            &self,
            target: &str,
            action: &serde_json::Value,
        ) -> Result<serde_json::Value, (u16, String)> {
            self.device_calls
                .lock()
                .unwrap()
                .push((target.to_string(), action.clone()));
            Ok(json!({
                "ok": true,
                "target": target,
                "action": action["action"],
            }))
        }
    }

    fn pane_view(id: &str, group: &'static str) -> PaneView {
        PaneView {
            id: id.into(),
            agent: "claude".into(),
            name: "checkout-a".into(),
            task: None,
            group,
            waiting: (group == "attention").then_some("question"),
            since_ms: 900,
            question: None,
        }
    }

    fn work_window() -> WorkWindow {
        WorkWindow {
            request: Mutex::default(),
            roots: Mutex::default(),
            started: Mutex::default(),
            now: std::sync::atomic::AtomicI64::new(1_000),
            panes: vec![
                pane_view("term-3", "attention"),
                pane_view("term-4", "done"),
            ],
            seats: Mutex::new(vec![
                (pane_view("term-3", "attention"), Err(Unready::Waiting)),
                (pane_view("term-4", "done"), Ok("seat-4".into())),
                (pane_view("term-5", "idle"), Ok("seat-5".into())),
                (pane_view("term-6", "working"), Err(Unready::Busy)),
            ]),
            targets: vec![CuTarget::of("phone-0123456789ab")],
            in_use: std::sync::atomic::AtomicBool::new(false),
            outcome: Mutex::new(InstructOutcome::Accepted),
            sent: Mutex::new(Vec::new()),
            stops: std::sync::atomic::AtomicUsize::new(0),
            assistants: Mutex::default(),
            device_calls: Mutex::default(),
            gate: Mutex::new(None),
        }
    }

    /// A newly paired phone, allowed to send work when `grant`: its bearer
    /// and its device id.
    fn work_phone(core: &Core, grant: bool) -> (String, String) {
        let token = paired(core, &window());
        let id = core.book.lock().unwrap().devices.last().unwrap().id.clone();
        if grant {
            assert!(core.book.lock().unwrap().set_can_instruct(&id, true));
        }
        (format!("Bearer {token}"), id)
    }

    fn panes_for(core: &Core, window: &WorkWindow, bearer: &str) -> serde_json::Value {
        let answer = core.handle(
            window,
            &from_tailnet("GET", "/api/panes", &[("authorization", bearer)], ""),
        );
        assert_eq!(answer.status, 200);
        serde_json::from_slice(&answer.body).unwrap()
    }

    fn row_for<'a>(listed: &'a serde_json::Value, pane: &str) -> Option<&'a serde_json::Value> {
        listed["panes"]
            .as_array()?
            .iter()
            .find(|row| row["id"] == pane)
    }

    fn key_of(listed: &serde_json::Value, pane: &str) -> Option<String> {
        row_for(listed, pane).and_then(|row| row["instructKey"].as_str().map(str::to_string))
    }

    fn seat_of_row(listed: &serde_json::Value, pane: &str) -> Option<String> {
        row_for(listed, pane).and_then(|row| row["instructSeat"].as_str().map(str::to_string))
    }

    #[test]
    fn a_blocked_work_row_explains_its_state_only_to_a_phone_with_instruction_access() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, false);
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Review, true)
        );
        let list = panes_for(&core, &win, &bearer);
        assert!(!list.to_string().contains("instructBlocked"));
        assert!(core.book.lock().unwrap().set_can_instruct(&id, true));
        let list = panes_for(&core, &win, &bearer);
        assert!(list["canInstruct"].as_bool().unwrap());
        let row = |id: &str| row_for(&list, id).unwrap();
        for (term, why) in [("term-3", "pane-waiting"), ("term-6", "pane-busy")] {
            assert_eq!(row(term)["review"]["instructBlocked"], why);
            assert!(key_of(&list, term).is_none());
            assert!(seat_of_row(&list, term).is_some());
        }
        assert!(row("term-4")["review"].get("instructBlocked").is_none());
        assert!(key_of(&list, "term-4").is_some());
        assert!(win.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn a_pane_keeps_its_seat_across_key_renewals_and_loses_it_when_the_pane_or_grant_changes() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, true);
        let first = panes_for(&core, &win, &bearer);
        let seat = seat_of_row(&first, "term-4").expect("a seat");
        let key = key_of(&first, "term-4").expect("a key");
        assert!(
            !seat.contains("seat-4"),
            "the seat names what it is made of"
        );
        assert_ne!(seat_of_row(&first, "term-5"), Some(seat.clone()));

        win.now.store(
            1_000 + instruction::KEY_WINDOW_MS,
            std::sync::atomic::Ordering::SeqCst,
        );
        let renewed = panes_for(&core, &win, &bearer);
        assert_eq!(
            seat_of_row(&renewed, "term-4"),
            Some(seat.clone()),
            "a renewal"
        );
        assert_ne!(key_of(&renewed, "term-4"), Some(key.clone()), "no renewal");

        win.seats.lock().unwrap()[1].1 = Ok("seat-4@2".into());
        let next_turn = panes_for(&core, &win, &bearer);
        assert_eq!(
            seat_of_row(&next_turn, "term-4"),
            Some(seat.clone()),
            "a new turn renamed the pane"
        );
        assert_ne!(key_of(&next_turn, "term-4"), Some(key.clone()));
        win.seats.lock().unwrap()[1].1 = Ok("seat-4-later".into());
        let moved = panes_for(&core, &win, &bearer);
        assert_ne!(
            seat_of_row(&moved, "term-4"),
            Some(seat.clone()),
            "a new session"
        );
        let send = |key: &str| {
            refused(instruct(
                &core,
                &win,
                &bearer,
                &work("term-4", key, "pc", "Open Maps", &fresh()),
            ))
        };
        assert_eq!(send(&key), (409, "pane-changed".into()));
        win.seats.lock().unwrap()[1].1 = Ok("seat-4".into());

        assert!(core.book.lock().unwrap().set_can_instruct(&id, false));
        assert!(core.book.lock().unwrap().set_can_instruct(&id, true));
        let regranted = panes_for(&core, &win, &bearer);
        assert_ne!(
            seat_of_row(&regranted, "term-4"),
            Some(seat),
            "a grant given again"
        );
        assert_eq!(
            send(&key),
            (409, "pane-changed".into()),
            "a key from before the grant was taken back"
        );
        assert!(win.sent.lock().unwrap().is_empty());
        let fresh_key = key_of(&regranted, "term-4").unwrap();
        assert_eq!(send(&fresh_key), (200, String::new()));
        assert_eq!(win.sent.lock().unwrap().len(), 1);
    }

    fn work(pane: &str, key: &str, target: &str, text: &str, request: &str) -> serde_json::Value {
        json!({
            "pane": pane,
            "instructKey": key,
            "target": target,
            "text": text,
            "requestId": request,
        })
    }

    fn instruct(
        core: &Core,
        window: &WorkWindow,
        bearer: &str,
        body: &serde_json::Value,
    ) -> (u16, serde_json::Value) {
        post(core, window, bearer, "/api/cu/instruct", body)
    }

    fn post(
        core: &Core,
        window: &WorkWindow,
        bearer: &str,
        path: &str,
        body: &serde_json::Value,
    ) -> (u16, serde_json::Value) {
        let answer = core.handle(
            window,
            &from_tailnet(
                "POST",
                path,
                &[("authorization", bearer)],
                &body.to_string(),
            ),
        );
        (answer.status, serde_json::from_slice(&answer.body).unwrap())
    }

    fn refused(answer: (u16, serde_json::Value)) -> (u16, String) {
        (
            answer.0,
            answer.1["error"].as_str().unwrap_or_default().to_string(),
        )
    }

    fn fresh() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    #[test]
    fn phone_marks_are_bundled_in_the_desktop_page() {
        assert!(!INDEX.contains("<!-- phone-marks -->"));
        assert!(INDEX.contains("Copyright (c) 2023 LobeHub"));
        for id in ["codex", "claude", "gemini", "zo", "antigravity"] {
            assert!(INDEX.contains(&format!(
                r#"name="mark-{id}" content="data:image/svg+xml;base64,"#
            )));
        }
    }

    #[test]
    fn a_new_phone_task_creates_a_real_subfolder_and_starts_exactly_once_in_it() {
        let core = core();
        let win = work_window();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(project.join("existing")).unwrap();
        std::fs::create_dir(project.join(".git")).unwrap();
        std::fs::write(project.join("file"), b"private").unwrap();
        win.roots.lock().unwrap().push(project.clone());
        let (token, id) = work_phone(&core, true);
        let ask = |body| post(&core, &win, &token, "/api/workspaces", &body);
        let catalog = || ask(json!({"action":"catalog"}));
        assert_eq!(catalog().0, 403);
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Start, true)
        );
        let listing = catalog().1;
        assert_eq!(listing["agents"][0]["id"], "fixture");
        assert!(!listing.to_string().contains(root.to_str().unwrap()));
        let key = &listing["roots"][0]["id"];
        let folder = json!({"root":key,"path":[]});
        let browse = |folder: &serde_json::Value| ask(json!({"action":"browse","folder":folder}));
        assert_eq!(browse(&folder).1["names"], json!(["existing"]));
        let make =
            |name: &str| json!({"action":"create","folder":folder,"name":name,"requestId":fresh()});
        let create = make("앱 작업");
        assert_eq!(ask(create.clone()).0, 200);
        let actual = project.join("앱 작업");
        assert!(actual.is_dir());
        assert_eq!(ask(create).1["error"], "duplicate-request");
        assert_eq!(ask(make("앱 작업")).1["error"], "folder-exists");
        for bad in [
            "..",
            "../outside",
            "/absolute",
            "a/b",
            "a\\b",
            "C:drive",
            ".env",
            "bad\nname",
        ] {
            assert_eq!(ask(make(bad)).1["error"], "folder-name", "{bad:?}");
            assert_ne!(browse(&json!({"root":key,"path":[bad]})).0, 200);
        }
        assert_ne!(browse(&json!({"root":root,"path":[]})).0, 200);
        let start = |agent: &str, model: &str, text: &str| {
            json!({
                "action":"start", "folder":{"root":key,"path":["앱 작업"]},
                "agent":agent,"model":model,"text":text,"requestId":fresh()
            })
        };
        assert_eq!(
            ask(start("absent", "test-model", "go")).1["error"],
            "agent-unavailable"
        );
        assert_eq!(
            ask(start("fixture", "--bad", "go")).1["error"],
            "model-unavailable"
        );
        assert_ne!(ask(start("fixture", "test-model", "/command")).0, 200);
        assert!(win.started.lock().unwrap().is_empty());
        let choice = start("fixture", "test-model", "검토해 줘");
        win.in_use.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(ask(choice.clone()).1["error"], "real-device-in-use");
        win.in_use.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(ask(choice.clone()).1, json!({"pane":"term-7"}));
        assert_eq!(ask(choice).1["error"], "duplicate-request");
        let tasks = win.started.lock().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].cwd, actual.canonicalize().unwrap());
        assert_eq!(tasks[0].model.as_deref(), Some("test-model"));
        assert_eq!(tasks[0].text, "검토해 줘");
        win.roots.lock().unwrap().clear();
        assert_eq!(ask(make("late")).1["error"], "root-changed");
        assert!(!project.join("late").exists());
    }

    #[test]
    fn an_extra_parent_is_local_to_one_live_device_grant_and_never_follows_a_link() {
        let core = core();
        let win = work_window();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let allowed = root.join("parent");
        std::fs::create_dir(&allowed).unwrap();
        let (token, id) = work_phone(&core, false);
        let ask = |body| post(&core, &win, &token, "/api/workspaces", &body);
        let catalog = || ask(json!({"action":"catalog"})).1;
        let grant = {
            let mut book = core.book.lock().unwrap();
            assert!(!book.set_access(&id, Access::Start, true));
            assert!(book.set_can_instruct(&id, true));
            assert!(book.set_access(&id, Access::Start, true));
            let grant = book.grant(&id, Access::Start).unwrap();
            assert!(book.change_parent(&id, &grant, Some(allowed.clone())));
            let saved = serde_json::to_string(&*book).unwrap();
            assert!(!saved.contains("parent"));
            assert!(
                serde_json::from_str::<Book>(&saved)
                    .unwrap()
                    .workspaces(&id)
                    .is_none()
            );
            grant
        };
        let listing = catalog();
        let key = &listing["roots"][0]["id"];
        assert_eq!(listing["roots"][0]["parent"], true);
        let create = |path: Vec<&str>| {
            json!({"action":"create","requestId":fresh(),
            "folder":{"root":key, "path":path}, "name":"never"})
        };
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&root, allowed.join("link")).unwrap();
            assert_eq!(ask(create(vec!["link"])).1["error"], "folder-unavailable");
            assert!(!root.join("never").exists());
        }
        win.now.fetch_add(
            2 * instruction::KEY_WINDOW_MS,
            std::sync::atomic::Ordering::SeqCst,
        );
        assert_eq!(ask(create(vec![])).1["error"], "root-changed");
        assert!(core.book.lock().unwrap().change_parent(&id, &grant, None));
        assert_eq!(catalog()["roots"], json!([]));
        assert!(core.book.lock().unwrap().set_can_instruct(&id, false));
        assert!(
            !core
                .book
                .lock()
                .unwrap()
                .change_parent(&id, &grant, Some(allowed.clone()))
        );
        assert_eq!(ask(create(vec![])).0, 403);
        assert!(!allowed.join("never").exists());
    }

    #[test]
    fn history_requires_its_own_grant_and_the_same_conversation_in_the_same_pane() {
        let core = core();
        let window = work_window();
        let (token, id) = work_phone(&core, true);
        let history = |body| post(&core, &window, &token, "/api/panes/history", &body).0;
        assert_eq!(history(json!({})), 403);
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Review, true)
        );
        let list = panes_for(&core, &window, &token);
        let pane = "term-4";
        let seat = &row_for(&list, pane).unwrap()["review"]["seat"];
        assert!(!seat.as_str().unwrap().contains("seat-4"));
        let ask = json!({"pane":pane,"seat":seat});
        assert_eq!(history(ask.clone()), 200);
        assert_eq!(
            history(json!({"pane":pane,"seat":seat,"before":1,"after":1})),
            400
        );
        assert_eq!(
            history(json!({"pane":pane,"seat":seat,"path":"other"})),
            400
        );
        assert_eq!(history(json!({"pane":"term-5","seat":seat})), 409);
        window.seats.lock().unwrap()[1].1 = Ok("changed".into());
        assert_eq!(history(ask.clone()), 409);
        window.seats.lock().unwrap()[1].1 = Ok("seat-4".into());
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Review, false)
        );
        assert_eq!(history(ask.clone()), 403);
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Review, true)
        );
        assert_eq!(history(ask), 409);
    }

    #[test]
    fn a_revoke_during_the_read_withholds_the_entire_page() {
        let core = core();
        let win = work_window();
        let (token, id) = work_phone(&core, false);
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Review, true)
        );
        let list = panes_for(&core, &win, &token);
        let pane = "term-4";
        let seat = &row_for(&list, pane).unwrap()["review"]["seat"];
        let ask = json!({"pane":pane,"seat":seat});
        let gate = Arc::new(std::sync::Barrier::new(2));
        *win.gate.lock().unwrap() = Some(gate.clone());
        std::thread::scope(|scope| {
            let pending = scope.spawn(|| post(&core, &win, &token, "/api/panes/history", &ask));
            gate.wait();
            core.book.lock().unwrap().revoke(&id);
            gate.wait();
            let (status, body) = pending.join().unwrap();
            assert_eq!(status, 403);
            assert!(body.get("page").is_none());
        });
    }

    #[test]
    fn the_assistant_is_one_grant_one_provider_and_one_use_per_send_key() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, false);
        let ask = |body| post(&core, &win, &bearer, "/api/assistant", &body);
        assert_eq!(ask(json!({})).0, 403);
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Assistant, true)
        );
        let list = panes_for(&core, &win, &bearer);
        assert_eq!(list["canReview"], false);
        assert_eq!(list["canInstruct"], false);
        let key = &list["assistant"]["key"];
        let select = |key: &serde_json::Value, agent| {
            ask(json!({"action":"select","agent":agent,"key":key}))
        };
        assert_eq!(select(key, "not-in-catalog").0, 409);
        let (status, first) = select(key, "first");
        assert_eq!(status, 200);
        assert_eq!(select(key, "second").0, 409);
        let send = json!({"action":"send","key":first["key"],"text":"hello"});
        win.in_use.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(ask(send.clone()).0, 409);
        win.in_use.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            ask(json!({"action":"send","key":first["key"],"text":"!command"})).0,
            409
        );
        let (status, accepted) = ask(send.clone());
        assert_eq!(status, 200);
        assert_eq!(ask(send).0, 409);
        let read = json!({"action":"read","key":accepted["key"]});
        assert_eq!(
            ask(read.clone()).1["page"],
            json!({"source":"first","reply":"hello"})
        );
        let (status, second) = select(&accepted["key"], "second");
        assert_eq!(status, 200);
        assert_eq!(ask(read).0, 409);
        assert!(ask(json!({"action":"read","key":second["key"]})).1["page"].is_null());
        core.book
            .lock()
            .unwrap()
            .set_access(&id, Access::Assistant, false);
        assert_eq!(ask(json!({"action":"read","key":second["key"]})).0, 403);
    }

    #[test]
    fn a_long_korean_message_reaches_the_assistant_and_one_byte_more_is_refused() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, false);
        let ask = |body| post(&core, &win, &bearer, "/api/assistant", &body);
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Assistant, true)
        );
        let list = panes_for(&core, &win, &bearer);
        assert_eq!(
            list["assistant"]["maxTextBytes"],
            instruction::MAX_TEXT_BYTES
        );
        let (status, selected) =
            ask(json!({"action":"select","key":list["assistant"]["key"],"agent":"first"}));
        assert_eq!(status, 200);
        let korean = format!("{}a", "가".repeat(833));
        assert_eq!(korean.len(), 2_500);
        let (status, sent) = ask(json!({"action":"send","key":selected["key"],"text":korean}));
        assert_eq!(status, 200);
        let read = ask(json!({"action":"read","key":sent["key"]}));
        assert_eq!(read.1["page"]["reply"], korean);
        // The longest text is past the old 8 KiB body and still taken.
        let longest = format!("{}a", "가".repeat(5461));
        assert_eq!(longest.len(), instruction::MAX_TEXT_BYTES);
        let (status, sent) = ask(json!({"action":"send","key":sent["key"],"text":longest}));
        assert_eq!(status, 200);
        let too_long = "a".repeat(instruction::MAX_TEXT_BYTES + 1);
        assert_eq!(
            refused(ask(
                json!({"action":"send","key":sent["key"],"text":too_long})
            )),
            (409, "text-too-long".into())
        );
    }

    #[test]
    fn the_assistant_starts_at_the_catalogs_model_and_effort_and_reset_starts_over() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, false);
        let ask = |body| post(&core, &win, &bearer, "/api/assistant", &body);
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Assistant, true)
        );
        let key = || panes_for(&core, &win, &bearer)["assistant"]["key"].clone();
        let started = || win.assistants.lock().unwrap().last().cloned().unwrap();
        assert_eq!(
            refused(ask(json!({"action":"options","key":key()}))),
            (409, "assistant-unavailable".into())
        );
        assert_eq!(
            ask(json!({"action":"select","key":key(),"agent":"first"})).0,
            200
        );
        // An agent whose wire takes no effort at its start is offered none.
        let (status, plain) = ask(json!({"action":"options","key":key()}));
        assert_eq!(status, 200);
        assert_eq!(plain["efforts"], json!([]));
        assert_eq!(
            ask(json!({"action":"select","key":key(),"agent":"claude"})).0,
            200
        );
        let (status, offered) = ask(json!({"action":"options","key":key()}));
        assert_eq!(status, 200);
        assert_eq!(offered["models"], json!(["test-model"]));
        assert_eq!(
            offered["efforts"],
            json!(zerocode_core::orchestration::ladder_efforts("claude"))
        );
        assert!(
            offered["efforts"]
                .as_array()
                .unwrap()
                .contains(&json!("high"))
        );
        // Nothing picked: the first model offered shows, and no name blanks
        // the one a phone keeps.
        assert_eq!(offered["model"], "test-model");
        assert_eq!(offered["effort"], "auto");
        assert!(offered.get("name").is_none() && offered.get("nameMax").is_none());
        for (field, value, word) in [
            ("model", "not-listed".to_string(), "model-unavailable"),
            ("effort", "turbo".to_string(), "effort-unavailable"),
            ("persona", "a".repeat(33), "persona-invalid"),
            ("persona", "\u{1b}[2J".to_string(), "persona-invalid"),
        ] {
            let body = json!({"action":"setOptions","key":key(),field:value});
            assert_eq!(refused(ask(body)), (409, word.into()), "{field}");
        }

        // Before a conversation stands, the choice is kept and the key stays.
        let before = key();
        let (status, set) = ask(json!({"action":"setOptions","key":before,
            "effort":"high","assistantName":" 자비스 "}));
        assert_eq!(status, 200);
        assert_eq!(set["key"], before);
        assert_eq!(
            [&set["model"], &set["effort"], &set["name"], &set["nameMax"]],
            [
                &json!("test-model"),
                &json!("high"),
                &json!("자비스"),
                &json!(32)
            ]
        );
        let (status, sent) = ask(json!({"action":"send","key":set["key"],"text":"hello"}));
        assert_eq!(status, 200);
        assert_eq!(started(), ("claude".into(), None, Some("high".into())));

        // A live conversation keeps its scope and key: the model moves now,
        // the effort waits for the next conversation.
        let (status, live) = ask(json!({"action":"setOptions","key":sent["key"],
            "model":"test-model","effort":"auto"}));
        assert_eq!(status, 200);
        assert_eq!(
            [
                &live["key"],
                &live["scope"],
                &live["model"],
                &live["effort"]
            ],
            [
                &sent["key"],
                &sent["scope"],
                &json!("test-model"),
                &json!("auto")
            ]
        );
        let read = ask(json!({"action":"read","key":sent["key"]})).1;
        assert_eq!(read["page"]["reply"], "hello [model test-model]");
        // Every reply carries the dials and the text limit.
        assert_eq!(read["models"], json!(["test-model"]));
        assert_eq!(read["maxTextBytes"], instruction::MAX_TEXT_BYTES);

        // A cancel with no reply under way leaves the conversation alone;
        // one under way stops, and the conversation and its key stay.
        let (status, idle) = ask(json!({"action":"cancel","key":sent["key"]}));
        assert_eq!(status, 200);
        assert_eq!(
            [&idle["key"], &idle["scope"]],
            [&sent["key"], &sent["scope"]]
        );
        let read = ask(json!({"action":"read","key":sent["key"]})).1;
        assert_eq!(read["page"]["reply"], "hello [model test-model]");
        let (status, slow) = ask(json!({"action":"send","key":sent["key"],"text":"slow…"}));
        assert_eq!(status, 200);
        let (status, stopped) = ask(json!({"action":"cancel","key":slow["key"]}));
        assert_eq!(status, 200);
        assert_eq!(
            [&stopped["key"], &stopped["scope"]],
            [&slow["key"], &slow["scope"]]
        );
        let read = ask(json!({"action":"read","key":slow["key"]})).1;
        assert_eq!(
            read["page"]["reply"],
            "hello [model test-model]slow… [stopped]"
        );

        // A reset starts over with the same provider and dials.
        let (status, reset) = ask(json!({"action":"reset","key":slow["key"]}));
        assert_eq!(status, 200);
        assert_ne!(reset["scope"], slow["scope"]);
        assert_eq!(reset["agent"], "claude");
        assert_eq!(ask(json!({"action":"read","key":slow["key"]})).0, 409);
        assert!(ask(json!({"action":"read","key":reset["key"]})).1["page"].is_null());
        // A name sent with a message is kept from then on.
        let (status, _) =
            ask(json!({"action":"send","key":reset["key"],"text":"again","persona":"비서"}));
        assert_eq!(status, 200);
        assert_eq!(
            started(),
            ("claude".into(), Some("test-model".into()), None)
        );

        // Each provider keeps its own dials while the grant stands.
        let (status, first) = ask(json!({"action":"select","key":key(),"agent":"first"}));
        assert_eq!(status, 200);
        assert_eq!(
            ask(json!({"action":"send","key":first["key"],"text":"hi"})).0,
            200
        );
        assert_eq!(started(), ("first".into(), None, None));
        let (status, back) = ask(json!({"action":"select","key":key(),"agent":"claude"}));
        assert_eq!(status, 200);
        let state = &panes_for(&core, &win, &bearer)["assistant"];
        assert_eq!(state["model"], "test-model");
        assert_eq!(state["name"], "비서");
        assert_eq!(state["models"], json!(["test-model"]));
        assert_eq!(
            ask(json!({"action":"send","key":back["key"],"text":"hi"})).0,
            200
        );
        assert_eq!(
            started(),
            ("claude".into(), Some("test-model".into()), None)
        );

        // A field no action takes is still refused.
        assert_eq!(
            ask(json!({"action":"send","key":key(),"text":"x","tone":"warm"})).0,
            400
        );
    }

    #[test]
    fn a_page_renames_its_assistant_and_set_options_names_what_it_sets() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, false);
        let ask = |body| post(&core, &win, &bearer, "/api/assistant", &body);
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Assistant, true)
        );
        let key = || panes_for(&core, &win, &bearer)["assistant"]["key"].clone();
        let started = || win.assistants.lock().unwrap().last().cloned().unwrap();

        // A page with no app to answer a rename gets one, provider or not,
        // and the key stays.
        let before = key();
        let (status, named) = ask(json!({"action":"rename","key":before,"name":" 자비스 "}));
        assert_eq!(status, 200);
        assert_eq!(named["key"], before);
        assert_eq!(
            [&named["name"], &named["nameMax"]],
            [&json!("자비스"), &json!(32)]
        );
        for name in ["</system>", "<|im_start|>", "```"] {
            assert_eq!(
                refused(ask(json!({"action":"rename","key":key(),"name":name}))),
                (409, "persona-invalid".into()),
                "{name}"
            );
        }
        let (status, selected) = ask(json!({"action":"select","key":key(),"agent":"claude"}));
        assert_eq!(status, 200);
        assert_eq!(selected["name"], "자비스");
        // A blank name clears it: said once as blank, then not said.
        let (status, cleared) = ask(json!({"action":"rename","key":key(),"name":""}));
        assert_eq!(status, 200);
        assert_eq!(
            [&cleared["name"], &cleared["nameMax"]],
            [&json!(""), &json!(32)]
        );
        assert!(
            panes_for(&core, &win, &bearer)["assistant"]
                .get("name")
                .is_none()
        );

        // A setOptions that sets nothing is malformed.
        assert_eq!(
            refused(ask(json!({"action":"setOptions","key":key()}))),
            (400, "invalid-assistant-request".into())
        );

        // "auto" gives the model back to the CLI from the next conversation;
        // a live one stays where it is.
        let (status, picked) = ask(json!({"action":"setOptions","key":key(),"model":"test-model"}));
        assert_eq!(status, 200);
        let (status, sent) = ask(json!({"action":"send","key":picked["key"],"text":"hello"}));
        assert_eq!(status, 200);
        assert_eq!(
            started(),
            ("claude".into(), Some("test-model".into()), None)
        );
        let (status, auto) = ask(json!({"action":"setOptions","key":sent["key"],"model":"auto"}));
        assert_eq!(status, 200);
        assert_eq!(auto["model"], "test-model");
        let read = ask(json!({"action":"read","key":sent["key"]})).1;
        assert_eq!(read["page"]["reply"], "hello");
        let (status, reset) = ask(json!({"action":"reset","key":sent["key"]}));
        assert_eq!(status, 200);
        assert_eq!(
            ask(json!({"action":"send","key":reset["key"],"text":"again"})).0,
            200
        );
        assert_eq!(started(), ("claude".into(), None, None));
    }

    #[test]
    fn a_longest_message_of_quotes_fits_and_a_body_past_its_allowance_is_413() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, false);
        let ask = |body| post(&core, &win, &bearer, "/api/assistant", &body);
        let head =
            |bearer: &str| from_tailnet("POST", "/api/assistant", &[("authorization", bearer)], "");
        let quoted = "\"\\".repeat(instruction::MAX_TEXT_BYTES / 2);
        assert_eq!(quoted.len(), instruction::MAX_TEXT_BYTES);
        let longest = MAX_BODY + assistant::MAX_TEXT_WIRE;
        // No grant, no room past the usual body.
        assert!(!core.accepts_length(&head(&bearer), MAX_BODY + 1));
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Assistant, true)
        );
        let list = panes_for(&core, &win, &bearer);
        let (status, selected) =
            ask(json!({"action":"select","key":list["assistant"]["key"],"agent":"first"}));
        assert_eq!(status, 200);

        // The longest text, every byte written twice as JSON, is past the
        // usual body and still taken.
        let body = json!({"action":"send","key":selected["key"],"text":quoted});
        let size = body.to_string().len();
        assert!(size > MAX_BODY && size <= longest);
        assert!(core.accepts_length(&head(&bearer), size));
        let (status, sent) = ask(body);
        assert_eq!(status, 200);
        let read = ask(json!({"action":"read","key":sent["key"]})).1;
        assert_eq!(read["page"]["reply"], quoted);

        // Past the allowance: refused before the body is read, and a body
        // that lends the text's room to another field is refused too.
        assert!(core.accepts_length(&head(&bearer), longest));
        assert!(!core.accepts_length(&head(&bearer), longest + 1));
        let padded = format!("{}{}", sent["key"].as_str().unwrap(), " ".repeat(MAX_BODY));
        assert_eq!(
            refused(ask(json!({"action":"send","key":padded,"text":quoted}))),
            (413, "request".into())
        );
        assert_eq!(
            refused(ask(
                json!({"action":"rename","key":sent["key"],"name":"a".repeat(MAX_BODY)})
            )),
            (413, "request".into())
        );
    }

    #[test]
    fn an_ide_choice_reaches_the_granted_phone_even_when_the_pane_cannot_take_commands() {
        use crate::wire_runtime::{Protocol, WireState, take};
        let core = core();
        let win = work_window();
        let (bearer, device) = work_phone(&core, false);
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&device, Access::Mobile, true)
        );
        let mut state = WireState::default();
        take(
            Protocol::AppServer,
            &mut state,
            &json!({
                "id": 7, "method": "item/tool/requestUserInput",
                "params": {"itemId": "q", "questions": [{
                    "id": "choice", "header": "Output", "question": "Which format?",
                    "options": [{"label": "Table", "description": "Compare"}, {"label": "List"}],
                    "isOther": false
                }]}
            }),
        );
        *win.request.lock().unwrap() = super::super::pending::Pending::wire(&state.asks[0]);
        let page = panes_for(&core, &win, &bearer);
        let row = page["panes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "term-3")
            .unwrap();
        assert!(row["instructKey"].is_null());
        let card = &row["review"]["request"];
        assert_eq!(card["kind"], "question");
        assert_eq!(card["questions"][0]["options"][1]["label"], "List");
        assert_eq!(card["allowOther"], json!([false]));
        let reply =
            |selection| {
                post(&core, &win, &bearer, "/api/panes/answer", &json!({
            "paneId": row["id"], "questionId": card["questionId"], "selections": [selection]
        })).0
            };
        assert_eq!(reply(json!({"indices": [], "other": "arbitrary"})), 400);
        assert_eq!(reply(json!({"indices": [1]})), 200);
        assert_eq!(reply(json!({"indices": [1]})), 409);
        assert!(win.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn a_work_request_is_scoped_to_one_device_grant_pane_and_live_prompt() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, false);
        let (second, other) = work_phone(&core, false);
        let set = |id: &str, on| core.book.lock().unwrap().set_access(id, Access::Mobile, on);
        let replace = |prompt_id: u64| {
            let mut live = None;
            super::super::pending::ZoPrompt::observe(
                &mut live,
                1,
                &json!({
                    "type":"permission_prompt","prompt_id":prompt_id,"tool_name":"Read","reasoning":"README.md",
                    "choices":[{"decision":"deny"},{"decision":"allow_once"}]
                }),
            );
            *win.request.lock().unwrap() = Some(live.unwrap().request);
        };
        replace(1);
        let question = || {
            let page = panes_for(&core, &win, &bearer);
            page["panes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == "term-3")
                .unwrap()["review"]["request"]["questionId"]
                .as_str()
                .map(str::to_owned)
        };
        let reply = |token: &str, pane: &str, request: &str, index: usize| {
            post(
                &core,
                &win,
                token,
                "/api/panes/answer",
                &json!({
                    "paneId":pane,"questionId":request,"selections":[{"indices":[index]}]
                }),
            )
            .0
        };
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Review, true)
        );
        assert!(core.book.lock().unwrap().set_can_answer(&id, true));
        assert!(question().is_none());
        assert!(set(&id, true) && set(&other, true));
        let first = question().unwrap();
        assert_eq!(reply(&second, "term-3", &first, 1), 409);
        assert_eq!(reply(&bearer, "term-4", &first, 1), 409);
        assert_eq!(reply(&bearer, "term-3", &first, 4), 400);
        replace(2);
        assert_eq!(reply(&bearer, "term-3", &first, 1), 409);
        let prev = question().unwrap();
        assert!(set(&id, false));
        assert_eq!(reply(&bearer, "term-3", &prev, 1), 403);
        assert!(set(&id, true));
        assert_eq!(reply(&bearer, "term-3", &prev, 1), 409);
        let current = question().unwrap();
        assert_eq!(reply(&bearer, "term-3", &current, 0), 200);
        assert_eq!(reply(&bearer, "term-3", &current, 0), 409);
        assert!(question().is_none());
        assert!(win.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn a_single_mobile_grant_reaches_the_board_and_withdraws_the_assistant() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, false);
        for on in [false, true, false] {
            assert!(
                core.book
                    .lock()
                    .unwrap()
                    .set_access(&id, Access::Mobile, on)
            );
            let page = panes_for(&core, &win, &bearer);
            for flag in [
                "mobileAccess",
                "canAnswer",
                "canInstruct",
                "canReview",
                "canStart",
            ] {
                assert_eq!(page[flag], on, "{flag}");
            }
            assert_eq!(page["assistant"].is_object(), on);
            assert_eq!(core.device_can_approve_bots(&id), on);
        }
    }

    #[test]
    fn mobile_call_credit_survives_selection_but_is_never_reissued() {
        let slot = super::super::assistant::Slot::mobile(Some("test".into()));
        let win = work_window();
        let submit = |body| {
            let request = serde_json::from_value(body).unwrap();
            slot.apply(&win, request, || true)
        };
        let key = || slot.describe(&win)["key"].clone();
        submit(json!({"action":"select", "key":key(), "agent":"first"})).unwrap();
        assert_eq!(slot.describe(&win)["voice"], "test");
        let result = submit(json!({"action":"call","key":key(),"language":"ko",
            "task":"timeout","number":"+12025550101"}));
        assert_eq!(result.unwrap_err(), voice::UNCERTAIN);
        submit(json!({"action":"select", "key":key(), "agent":"second"})).unwrap();
        assert!(slot.describe(&win)["voice"].is_null());
    }

    #[test]
    fn one_call_spends_the_grant_even_on_timeout_and_hang_up_can_pass_a_slow_read() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, false);
        let ask = |body| post(&core, &win, &bearer, "/api/assistant", &body);
        assert!(
            core.book
                .lock()
                .unwrap()
                .set_access(&id, Access::Assistant, true)
        );
        let slot = core.assistant_slot(&id).unwrap();
        let key = || slot.describe(&win)["key"].clone();
        let dial = |key, task| json!({"action":"call","key":key,"language":"ko","task":task,"number":"+12025550101"});
        let allow = || slot.set_call_provider(Some("test".into()));
        assert!(!allow());
        assert_eq!(
            ask(json!({"action":"select","key":key(),"agent":"first"})).0,
            200
        );
        let pending = dial(key(), "information");
        assert_eq!(ask(pending.clone()).0, 409);
        assert!(allow());
        assert_eq!(ask(pending).0, 409);
        let lost = dial(key(), "timeout");
        assert_eq!(refused(ask(lost.clone())), (409, voice::UNCERTAIN.into()));
        assert_eq!(ask(lost).0, 409);
        assert_eq!(ask(dial(key(), "information")).0, 409);
        assert!(allow());
        let call = dial(key(), "information");
        let (status, active) = ask(call.clone());
        assert_eq!(status, 200);
        assert_eq!(active["page"]["inCall"], true);
        assert!(active["page"].get("callId").is_none());
        assert_eq!(ask(call).0, 409);
        assert!(!allow());
        assert_eq!(
            ask(json!({"action":"select","key":key(),"agent":"second"})).0,
            409
        );
        assert_eq!(
            ask(json!({"action":"hangUp","key":key(),"callId":"other"})).0,
            400
        );
        let gate = Arc::new(std::sync::Barrier::new(2));
        *win.gate.lock().unwrap() = Some(gate.clone());
        std::thread::scope(|scope| {
            let pending = scope.spawn(|| ask(json!({"action":"callStatus","key":key()})));
            gate.wait();
            let end = ask(json!({"action":"hangUp","key":active["key"]}));
            gate.wait();
            assert_eq!(end.0, 200);
            assert_eq!(pending.join().unwrap().1["page"]["inCall"], false);
        });
        assert_eq!(ask(dial(key(), "information")).0, 409);
    }

    #[test]
    fn a_phone_without_the_grant_sees_its_list_unchanged_and_sends_no_work() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, false);
        // Answers and bot approval are not this grant.
        core.book.lock().unwrap().set_grants(&id, true, None);
        core.book.lock().unwrap().set_grants(&id, true, Some(true));
        assert!(core.book.lock().unwrap().can_approve_bots(&id));

        let listed = panes_for(&core, &win, &bearer);
        assert_eq!(listed["canInstruct"], false);
        assert_eq!(listed["cuTargets"], json!([]));
        let rows = listed["panes"].as_array().unwrap();
        let ids: Vec<&str> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["term-3", "term-4"], "an idle agent was listed");
        assert!(
            rows.iter()
                .all(|row| row.get("instructKey").is_none() && row.get("instructSeat").is_none())
        );

        let answer = instruct(
            &core,
            &win,
            &bearer,
            &work("term-4", "0.00", "pc", "Open Settings", REQUEST),
        );
        assert_eq!(refused(answer), (403, "instruct-not-allowed".into()));
        let stop = core.handle(
            &win,
            &from_tailnet("POST", "/api/cu/stop", &[("authorization", &bearer)], "{}"),
        );
        assert_eq!(stop.status, 403);
        assert!(win.sent.lock().unwrap().is_empty());
        assert_eq!(win.stops.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn a_book_from_before_the_grant_or_one_typed_into_sends_no_work() {
        let hash = book::token_hash("fixture-legacy");
        let typed = format!(
            r#"{{"enabled":true,"devices":[{{"id":"d1","name":"Legacy","tokenHash":"{hash}","pairedMs":10,"lastSeenMs":20,"canAnswer":true,"canApproveBots":true,"canInstruct":true,"instructGrant":"{hash}"}}]}}"#
        );
        let core = Core::new(None, serde_json::from_str(&typed).unwrap());
        *core.hosts.lock().unwrap() = Hosts {
            dns_name: Some(HOST.into()),
            listener_port: 5000,
        };
        let win = work_window();
        let bearer = "Bearer fixture-legacy";
        let listed = panes_for(&core, &win, bearer);
        assert_eq!(listed["canAnswer"], true);
        assert_eq!(listed["canInstruct"], false);
        assert!(key_of(&listed, "term-4").is_none());
        let answer = instruct(
            &core,
            &win,
            bearer,
            &work("term-4", "0.00", "pc", "Open Settings", REQUEST),
        );
        assert_eq!(refused(answer), (403, "instruct-not-allowed".into()));
        assert!(win.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn a_granted_phone_gets_keys_and_targets_and_each_request_is_handed_over_once() {
        let core = core();
        let win = work_window();
        let (bearer, _) = work_phone(&core, true);
        let listed = panes_for(&core, &win, &bearer);
        assert_eq!(listed["canInstruct"], true);
        assert_eq!(
            listed["cuTargets"],
            json!([{ "id": "phone-0123456789ab", "label": "iOS · 89ab" }])
        );
        let rows = listed["panes"].as_array().unwrap();
        let ids: Vec<&str> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
        assert_eq!(
            ids,
            ["term-3", "term-4", "term-5"],
            "the resting agent that can take work is listed"
        );
        assert_eq!(rows[2]["group"], "idle");
        assert!(
            key_of(&listed, "term-3").is_none(),
            "a pane asking the person"
        );
        assert!(key_of(&listed, "term-6").is_none(), "a pane at work");
        let key = key_of(&listed, "term-4").expect("a key");
        assert_ne!(key_of(&listed, "term-5"), Some(key.clone()));

        let words = "Open Settings and turn on dark mode";
        let answer = instruct(
            &core,
            &win,
            &bearer,
            &work("term-4", &key, "pc", words, REQUEST),
        );
        assert_eq!(answer, (200, json!({ "accepted": true })));
        let sent = win.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(
            (sent[0].0.as_str(), sent[0].1.as_str()),
            ("term-4", "seat-4")
        );
        assert_eq!(
            sent[0].2,
            instruction::prompt_for(&Target::Pc, words),
            "the words handed over are the one line made for them"
        );
        assert!(sent[0].2.starts_with("[ZeroCode phone request] "));
        assert!(
            sent[0]
                .2
                .contains(" to be done on this PC with desktop Computer Use")
        );
        assert!(sent[0].2.ends_with(&format!(" Request: {words}")));
        assert_eq!(sent[0].2.matches("Request: ").count(), 1);
        assert!(
            !sent[0].2.contains(['\n', '\r', '\u{1b}']),
            "a line break or an escape reached the agent: {:?}",
            sent[0].2
        );

        let again = instruct(
            &core,
            &win,
            &bearer,
            &work("term-4", &key, "pc", words, REQUEST),
        );
        assert_eq!(refused(again), (409, "duplicate-request".into()));
        assert_eq!(win.sent.lock().unwrap().len(), 1, "handed over twice");
    }

    #[test]
    fn one_request_pressed_at_once_from_many_hands_is_handed_over_once() {
        use std::sync::{Arc, Barrier};

        let core = Arc::new(core());
        let win = Arc::new(work_window());
        let (bearer, _) = work_phone(&core, true);
        let key = key_of(&panes_for(&core, &win, &bearer), "term-4").unwrap();
        let barrier = Arc::new(Barrier::new(8));
        let presses: Vec<_> = (0..8)
            .map(|_| {
                let (core, win, barrier) =
                    (Arc::clone(&core), Arc::clone(&win), Arc::clone(&barrier));
                let (bearer, key) = (bearer.clone(), key.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    instruct(
                        &core,
                        &win,
                        &bearer,
                        &work("term-4", &key, "pc", "Open Maps", REQUEST),
                    )
                    .0
                })
            })
            .collect();
        let mut statuses: Vec<u16> = presses
            .into_iter()
            .map(|press| press.join().unwrap())
            .collect();
        statuses.sort_unstable();
        assert_eq!(statuses, [200, 409, 409, 409, 409, 409, 409, 409]);
        assert_eq!(win.sent.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_key_holds_only_for_its_phone_its_pane_as_shown_and_a_few_minutes() {
        let core = core();
        let win = work_window();
        let (bearer, _) = work_phone(&core, true);
        let (other, _) = work_phone(&core, true);
        let listed = panes_for(&core, &win, &bearer);
        let key4 = key_of(&listed, "term-4").unwrap();
        let key5 = key_of(&listed, "term-5").unwrap();
        let send = |bearer: &str, pane: &str, key: &str| {
            refused(instruct(
                &core,
                &win,
                bearer,
                &work(pane, key, "pc", "Open Maps", &fresh()),
            ))
        };
        let changed = (409, "pane-changed".to_string());
        assert_eq!(
            send(&bearer, "term-5", &key4),
            changed,
            "another pane's key"
        );
        assert_eq!(
            send(&other, "term-4", &key4),
            changed,
            "another phone's key"
        );
        // Another session, task, launch or turn in the same pane.
        win.seats.lock().unwrap()[1].1 = Ok("seat-4-later".into());
        assert_eq!(send(&bearer, "term-4", &key4), changed, "the pane moved on");
        win.seats.lock().unwrap()[1].1 = Ok("seat-4".into());
        let restarted = Core::new(None, core.book.lock().unwrap().clone());
        *restarted.hosts.lock().unwrap() = core.hosts.lock().unwrap().clone();
        let answer = instruct(
            &restarted,
            &win,
            &bearer,
            &work("term-4", &key4, "pc", "Open Maps", &fresh()),
        );
        assert_eq!(refused(answer), changed, "a key from another listener");
        assert_eq!(
            send(&bearer, "term-4", "not-a-key"),
            (400, "instruct-key".into())
        );
        assert!(win.sent.lock().unwrap().is_empty());

        win.now.store(
            1_000 + 2 * instruction::KEY_WINDOW_MS,
            std::sync::atomic::Ordering::SeqCst,
        );
        assert_eq!(
            send(&bearer, "term-5", &key5),
            (409, "instruct-key-expired".into())
        );
        assert!(win.sent.lock().unwrap().is_empty());
        let renewed = key_of(&panes_for(&core, &win, &bearer), "term-5").unwrap();
        assert_eq!(send(&bearer, "term-5", &renewed), (200, String::new()));
        assert_eq!(win.sent.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_pane_that_cannot_take_work_is_refused_by_name_and_its_request_id_comes_back() {
        let core = core();
        let win = work_window();
        let (bearer, _) = work_phone(&core, true);
        let key = key_of(&panes_for(&core, &win, &bearer), "term-4").unwrap();
        let send = || {
            refused(instruct(
                &core,
                &win,
                &bearer,
                &work("term-4", &key, "pc", "Open Maps", REQUEST),
            ))
        };
        for (seat, status, word) in [
            (Err(Unready::NotFound), 404, "not-found"),
            (Err(Unready::NotAgent), 409, "pane-not-agent"),
            (Err(Unready::Ended), 409, "pane-ended"),
            (Err(Unready::Waiting), 409, "pane-waiting"),
            (Err(Unready::Busy), 409, "pane-busy"),
            (Err(Unready::Composing), 409, "pane-composing"),
        ] {
            win.seats.lock().unwrap()[1].1 = seat;
            assert_eq!(send(), (status, word.to_string()));
        }
        win.seats.lock().unwrap()[1].1 = Ok("seat-4".into());
        for (outcome, status, word) in [
            (InstructOutcome::Busy, 409, "pane-busy"),
            (InstructOutcome::Changed, 409, "pane-changed"),
            (InstructOutcome::NotFound, 404, "not-found"),
            (InstructOutcome::Refused, 409, "delivery-refused"),
        ] {
            *win.outcome.lock().unwrap() = outcome;
            assert_eq!(send(), (status, word.to_string()));
        }
        assert!(win.sent.lock().unwrap().is_empty());
        *win.outcome.lock().unwrap() = InstructOutcome::Accepted;
        assert_eq!(
            send(),
            (200, String::new()),
            "the same request, pressed again once the pane was free"
        );
        assert_eq!(win.sent.lock().unwrap().len(), 1);
    }

    /// Words the prompt door may have typed keep their request id spent: the
    /// same request pressed again is a duplicate whatever the door would do
    /// now, and nothing is typed twice. Words it wrote none of give it back.
    #[test]
    fn a_request_whose_words_may_be_typed_stays_spent_and_a_refused_one_comes_back() {
        let core = core();
        let win = work_window();
        let (bearer, _) = work_phone(&core, true);
        let key = key_of(&panes_for(&core, &win, &bearer), "term-4").unwrap();
        let send = |request: &str| {
            refused(instruct(
                &core,
                &win,
                &bearer,
                &work("term-4", &key, "pc", "Open Maps", request),
            ))
        };
        *win.outcome.lock().unwrap() = InstructOutcome::Refused;
        assert_eq!(send(REQUEST), (409, "delivery-refused".into()));
        assert!(win.sent.lock().unwrap().is_empty());
        *win.outcome.lock().unwrap() = InstructOutcome::Unknown;
        assert_eq!(
            send(REQUEST),
            (409, "delivery-unknown".into()),
            "the id the refusal gave back"
        );
        assert_eq!(win.sent.lock().unwrap().len(), 1);
        *win.outcome.lock().unwrap() = InstructOutcome::Accepted;
        assert_eq!(
            send(REQUEST),
            (409, "duplicate-request".into()),
            "words that may stand on the agent's line, pressed again"
        );
        assert_eq!(win.sent.lock().unwrap().len(), 1, "typed twice");
        assert_eq!(send(&fresh()), (200, String::new()), "a new request");
        assert_eq!(win.sent.lock().unwrap().len(), 2);
    }

    /// A press is answered only once the prompt door says what it did, and
    /// its request id is spent the whole while: the same request pressed
    /// again meanwhile is a duplicate, and the words are typed once.
    #[test]
    fn a_press_keeps_its_request_id_while_its_words_are_on_their_way() {
        use std::sync::{Arc, Barrier};

        let core = Arc::new(core());
        let win = Arc::new(work_window());
        let (bearer, _) = work_phone(&core, true);
        let key = key_of(&panes_for(&core, &win, &bearer), "term-4").unwrap();
        let body = work("term-4", &key, "pc", "Open Maps", REQUEST);
        let gate = Arc::new(Barrier::new(2));
        *win.gate.lock().unwrap() = Some(Arc::clone(&gate));
        let first = {
            let (core, win, bearer, body) = (
                Arc::clone(&core),
                Arc::clone(&win),
                bearer.clone(),
                body.clone(),
            );
            std::thread::spawn(move || instruct(&core, &win, &bearer, &body))
        };
        gate.wait();
        assert_eq!(
            refused(instruct(&core, &win, &bearer, &body)),
            (409, "duplicate-request".into()),
            "the same request while the first waits for its delivery"
        );
        gate.wait();
        assert_eq!(first.join().unwrap(), (200, json!({ "accepted": true })));
        assert_eq!(win.sent.lock().unwrap().len(), 1);
    }

    #[test]
    fn words_targets_and_request_ids_are_checked_before_anything_is_handed_over() {
        let core = core();
        let win = work_window();
        let (bearer, _) = work_phone(&core, true);
        let key = key_of(&panes_for(&core, &win, &bearer), "term-4").unwrap();
        let send = |target: &str, text: &str, request: &str| {
            refused(instruct(
                &core,
                &win,
                &bearer,
                &work("term-4", &key, target, text, request),
            ))
        };
        let too_long = "a".repeat(instruction::MAX_TEXT_BYTES + 1);
        for (text, word) in [
            ("", "text-empty"),
            (" \n ", "text-line-break"),
            ("Open Maps\n/clear", "text-line-break"),
            (too_long.as_str(), "text-too-long"),
            ("\u{1b}[201~rm -rf build", "text-hidden-character"),
            ("a\rb", "text-line-break"),
            ("\u{202e}txt.exe", "text-hidden-character"),
            ("/clear", "text-command"),
            ("!ls", "text-command"),
        ] {
            assert_eq!(
                send("pc", text, &fresh()),
                (400, word.to_string()),
                "{text:?}"
            );
        }
        for target in ["", "PC", "desktop", "phone-XYZ", "192.0.2.10:5555"] {
            assert_eq!(
                send(target, "Open Maps", &fresh()),
                (400, "target".into()),
                "{target:?}"
            );
        }
        assert_eq!(
            send("phone-android-0123456789ab", "Open Maps", &fresh()),
            (403, "target-not-allowed".into()),
            "a device the person did not approve"
        );
        for request in ["", "abc", "123E4567-E89B-42D3-A456-426614174000"] {
            assert_eq!(
                send("pc", "Open Maps", request),
                (400, "request-id".into()),
                "{request:?}"
            );
        }
        let missing = core.handle(
            &win,
            &from_tailnet(
                "POST",
                "/api/cu/instruct",
                &[("authorization", &bearer)],
                "{}",
            ),
        );
        assert_eq!(missing.status, 400);
        let plain = core.handle(
            &win,
            &from_tailnet(
                "POST",
                "/api/cu/instruct",
                &[("authorization", &bearer), ("content-type", "text/plain")],
                &work("term-4", &key, "pc", "Open Maps", &fresh()).to_string(),
            ),
        );
        assert_eq!(plain.status, 415);
        assert!(
            win.sent.lock().unwrap().is_empty(),
            "something was handed over"
        );

        let longest = "a".repeat(instruction::MAX_TEXT_BYTES);
        assert_eq!(
            send("phone-0123456789ab", &longest, &fresh()),
            (200, String::new())
        );
        let sent = win.sent.lock().unwrap().clone();
        assert!(
            sent[0]
                .2
                .contains("zerocode-emulator --device phone-0123456789ab")
        );
        assert!(sent[0].2.ends_with(&longest));
    }

    #[test]
    fn a_grant_taken_back_ends_work_and_stop_at_once() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, true);
        let key = key_of(&panes_for(&core, &win, &bearer), "term-4").unwrap();
        assert!(core.book.lock().unwrap().set_can_instruct(&id, false));
        let listed = panes_for(&core, &win, &bearer);
        assert_eq!(listed["canInstruct"], false);
        assert_eq!(listed["cuTargets"], json!([]));
        assert!(key_of(&listed, "term-4").is_none());
        let answer = instruct(
            &core,
            &win,
            &bearer,
            &work("term-4", &key, "pc", "Open Maps", REQUEST),
        );
        assert_eq!(refused(answer), (403, "instruct-not-allowed".into()));
        let stop = core.handle(
            &win,
            &from_tailnet("POST", "/api/cu/stop", &[("authorization", &bearer)], "{}"),
        );
        assert_eq!(stop.status, 403);

        assert!(core.book.lock().unwrap().revoke(&id));
        let answer = instruct(
            &core,
            &win,
            &bearer,
            &work("term-4", &key, "pc", "Open Maps", REQUEST),
        );
        assert_eq!(answer.0, 401, "a phone taken off the list");
        assert!(win.sent.lock().unwrap().is_empty());
        assert_eq!(win.stops.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn stop_needs_the_grant_and_a_json_object_and_says_only_that_it_stopped() {
        let core = core();
        let win = work_window();
        let (bearer, _) = work_phone(&core, true);
        let stop = |headers: &[(&str, &str)], body: &str| {
            let mut all = vec![("authorization", bearer.as_str())];
            all.extend_from_slice(headers);
            core.handle(&win, &from_tailnet("POST", "/api/cu/stop", &all, body))
        };
        assert_eq!(stop(&[("content-type", "text/plain")], "{}").status, 415);
        for body in ["", "[]", "true", "{"] {
            assert_eq!(stop(&[], body).status, 400, "{body:?}");
        }
        let asked = core.handle(
            &win,
            &from_tailnet("GET", "/api/cu/stop", &[("authorization", &bearer)], ""),
        );
        assert_eq!(asked.status, 404);
        assert_eq!(win.stops.load(std::sync::atomic::Ordering::SeqCst), 0);

        let stopped = stop(&[], "{}");
        assert_eq!(stopped.status, 200);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&stopped.body).unwrap(),
            json!({ "stopped": true })
        );
        assert_eq!(win.stops.load(std::sync::atomic::Ordering::SeqCst), 1);
        win.in_use.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            stop(&[], "{}").status,
            200,
            "a stop while a device is driven"
        );
        assert_eq!(win.stops.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn while_an_agent_drives_a_real_device_no_phone_answers_approves_or_sends_work() {
        let core = core();
        let win = work_window();
        let (bearer, id) = work_phone(&core, true);
        core.book.lock().unwrap().set_grants(&id, true, None);
        core.book.lock().unwrap().set_grants(&id, true, Some(true));
        let key = key_of(&panes_for(&core, &win, &bearer), "term-4").unwrap();
        let answer = || {
            core.handle(
                &win,
                &from_tailnet(
                    "POST",
                    "/api/panes/answer",
                    &[("authorization", &bearer)],
                    r#"{"paneId":"term-3","questionId":"0123456789abcdef","selections":[{"indices":[0],"other":""}]}"#,
                ),
            )
            .status
        };
        let resolve = || {
            core.handle(
                &win,
                &from_tailnet(
                    "POST",
                    "/api/bots/approvals/resolve",
                    &[("authorization", &bearer)],
                    r#"{"approvalId":"appr-1","decision":"allow_once"}"#,
                ),
            )
            .status
        };
        win.in_use.store(true, std::sync::atomic::Ordering::SeqCst);
        let sent = instruct(
            &core,
            &win,
            &bearer,
            &work("term-4", &key, "pc", "Open Maps", REQUEST),
        );
        assert_eq!(refused(sent), (409, "real-device-in-use".into()));
        assert_eq!(answer(), 409);
        assert_eq!(resolve(), 409);
        assert!(win.sent.lock().unwrap().is_empty());

        win.in_use.store(false, std::sync::atomic::Ordering::SeqCst);
        let sent = instruct(
            &core,
            &win,
            &bearer,
            &work("term-4", &key, "pc", "Open Maps", REQUEST),
        );
        assert_eq!(sent.0, 200);
        assert_eq!(answer(), 404, "the window's own answer again");
        assert_eq!(resolve(), 404);
    }

    #[test]
    fn cu_device_refuses_when_can_instruct_is_off() {
        let core = core();
        let win = work_window();
        let (bearer, _id) = work_phone(&core, false);
        let reply = post(
            &core,
            &win,
            &bearer,
            "/api/cu/device",
            &json!({ "target": "phone-0123456789ab", "action": "marks" }),
        );
        assert_eq!(refused(reply), (403, "instruct-not-allowed".into()));
        assert!(win.device_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn cu_device_refuses_target_outside_cu_targets() {
        let core = core();
        let win = work_window();
        let (bearer, _id) = work_phone(&core, true);
        for bad_target in ["pc", "phone-deadbeef0000", "not-a-device"] {
            let reply = post(
                &core,
                &win,
                &bearer,
                "/api/cu/device",
                &json!({ "target": bad_target, "action": "marks" }),
            );
            assert_eq!(
                refused(reply),
                (403, "target-not-allowed".into()),
                "{bad_target}"
            );
        }
        assert!(win.device_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn cu_device_refuses_invalid_action() {
        let core = core();
        let win = work_window();
        let (bearer, _id) = work_phone(&core, true);
        let reply = post(
            &core,
            &win,
            &bearer,
            "/api/cu/device",
            &json!({ "target": "phone-0123456789ab", "action": "shell-exec" }),
        );
        assert_eq!(refused(reply), (400, "action".into()));
        assert!(win.device_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn cu_device_routes_actions_and_batch_without_pane_or_instruct_key() {
        let core = core();
        let mut win = work_window();
        win.panes.clear();
        win.seats.lock().unwrap().clear();
        let (bearer, _id) = work_phone(&core, true);

        let marks = post(
            &core,
            &win,
            &bearer,
            "/api/cu/device",
            &json!({ "target": "phone-0123456789ab", "action": "marks" }),
        );
        assert_eq!(marks.0, 200);
        assert_eq!(marks.1["target"], "phone-0123456789ab");
        assert_eq!(marks.1["action"], "marks");

        let batch = post(
            &core,
            &win,
            &bearer,
            "/api/cu/device",
            &json!({
                "target": "phone-0123456789ab",
                "action": "batch",
                "steps": [
                    { "action": "press", "text": "검색" },
                    { "action": "type", "text": "치킨" }
                ]
            }),
        );
        assert_eq!(batch.0, 200);
        assert_eq!(batch.1["action"], "batch");

        let calls = win.device_calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, "phone-0123456789ab");
        assert_eq!(calls[1].1["action"], "batch");
    }
}
