//! The paired phone shares the window's work over a private browser or app
//! connection. Conversation access, answers, instructions and the assistant
//! are separate decisions made on this PC.
//!
//! ```text
//! phone ──https──▶ Tailscale Serve (tailnet only, :10443)
//!                    └──http──▶ 127.0.0.1:<port>  phone listener (this module)
//!                                 └── reads the panes the board reads
//! window ──Web Push (RFC 8291/8292)──▶ Apple / Google push ──▶ phone
//! ```
//!
//! Off until a person turns it on in Settings › Remote link; while off no port
//! is open. The installed app also supports direct and relayed TLS.

mod app;
mod app_relay;
mod app_tailnet;
mod assistant;
mod book;
mod instruction;
#[cfg(target_os = "macos")]
mod keychain;
pub(crate) mod pending;
mod review;
mod road;
mod server;
mod tailscale;
mod tls;
mod view;
mod voice;
mod web_push;
mod workspace;

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Manager as _};
use zerocode_core::notify::Ring;
use zerocode_shell_state::AppState;
use zerocode_shell_state::credential_store::{VerifiedSecretError, VerifiedSecretStore};
use zeroize::Zeroizing;

use crate::ShellStateExt as _;
use book::{Book, DeviceView};
use server::{Core, PaneView, StatusView, Window};
use tailscale::{Cli, Exposure, Facts, Installed, Refusal, ServeConfig, Tailnet, Then};
use view::{Gate, Notice, RawPane, Verdict};

const CREDENTIAL_SERVICE: &str = "dev.zerocode.shell.phone-link";
const VAPID_ACCOUNT: &str = "vapid-p256";

/// Only an explicit start or pairing may create a push key. Neither an
/// unreadable key nor an invalid one is evidence that the key is missing.
fn vapid_key(secrets: &VerifiedSecretStore, create: bool) -> Option<p256::SecretKey> {
    match secrets.read(VAPID_ACCOUNT) {
        Ok(text) => p256::SecretKey::from_slice(&web_push::decode(&text)?).ok(),
        Err(VerifiedSecretError::Missing) if create => {
            let key = web_push::random_secret_key()?;
            let text = Zeroizing::new(web_push::encode(key.to_bytes().as_slice()));
            secrets.write(VAPID_ACCOUNT, text).ok()?;
            Some(key)
        }
        Err(_) => None,
    }
}

fn resume_push(book: &Book) -> bool {
    book.enabled && !book.devices.is_empty()
}

/// How often an enabled link re-reads the Serve configuration, so Funnel, a
/// second road to the listener or a hook-bridge mapping turned on behind its
/// back closes the listener and takes the window's mapping down.
const RECHECK: Duration = Duration::from_secs(60);
/// Connections one listener serves at once.
const MAX_CONNECTIONS: usize = 32;
const PUSH_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the accept loop rests after a failed accept, so a process out of
/// file handles does not spin a core asking again.
const ACCEPT_REST: Duration = Duration::from_millis(100);
/// Minute looks in a row that may fail to read Tailscale before the listener
/// closes: one is a hiccup, two is a link nobody can vouch for.
const MISSED_LOOKS_BEFORE_CLOSING: u32 = 2;
/// How long after an agent's last verb on a real device the phones answer,
/// approve and send work for nobody: the device may be a paired phone, and
/// what the agent taps there must not do any of it in the person's name.
const REAL_DEVICE_QUIET_MS: i64 = 60 * 1000;

/// When an agent's verb last reached a real device, epoch ms; zero for never.
static REAL_DEVICE_DRIVEN_MS: AtomicI64 = AtomicI64::new(0);

/// A phone is being driven as an input device now — an agent's verb on a
/// real device the person approved, or a mirrored phone's input: for
/// [`REAL_DEVICE_QUIET_MS`] after it, no phone answers, approves or sends
/// work.
pub(crate) fn mark_real_device_input() {
    REAL_DEVICE_DRIVEN_MS.store(crate::usage_runtime::epoch_ms_now(), Ordering::SeqCst);
}

/// Whether a verb at `driven_ms` still keeps the phones from writing at
/// `now_ms`. A clock that went back keeps them from it too.
fn driven_lately(driven_ms: i64, now_ms: i64) -> bool {
    driven_ms > 0 && now_ms.saturating_sub(driven_ms) < REAL_DEVICE_QUIET_MS
}

/// `count` bytes from the operating system's generator.
pub(crate) fn random_bytes<const N: usize>() -> Option<[u8; N]> {
    use rand::TryRng as _;
    let mut bytes = [0u8; N];
    rand::rngs::SysRng.try_fill_bytes(&mut bytes).ok()?;
    Some(bytes)
}

struct Link {
    app: AppHandle,
    core: Arc<Core>,
    /// The listener's loopback port, served or only held.
    seat: Mutex<Seat<tauri::async_runtime::JoinHandle<()>>>,
    gate: Mutex<Gate>,
    /// The VAPID signing key, read from the OS credential store once.
    vapid: Mutex<Option<p256::SecretKey>>,
    /// What the last look at Tailscale found.
    last: Mutex<Look>,
    /// Bumped by every on/off, so a recheck that started before it stands down.
    epoch: AtomicU64,
    /// Held by turning on, turning off, the minute's look, closing and a
    /// start's clean-up, so no two of them change the listener or the
    /// mappings at once.
    turn: Mutex<()>,
    /// The window is closing; a second close does not wait again.
    closing: AtomicBool,
}

#[derive(Debug, Clone, Default)]
struct Look {
    tailnet: Tailnet,
    exposure: Option<Exposure>,
    problem: Option<String>,
}

static LINK: OnceLock<Link> = OnceLock::new();

fn link() -> Option<&'static Link> {
    LINK.get()
}

fn hook_port() -> Option<u16> {
    crate::hooks::bridge().map(|bridge| bridge.port)
}

fn as_cli(cli: Option<&Installed>) -> Option<&dyn Cli> {
    cli.map(|cli| cli as &dyn Cli)
}

/// `serve --https=<port> off` for each port, stopping at the first refusal.
fn take_down(cli: &dyn Cli, ports: &[u16]) -> Result<(), String> {
    for https in ports {
        cli.run(&tailscale::serve_off_args(*https))?;
    }
    Ok(())
}

/// The mapping the book says the window made: HTTPS port, loopback port.
fn pair_of(book: &Book) -> (Option<u16>, Option<u16>) {
    (book.https_port, book.port)
}

/// Take down every Serve mapping of the window's. With nothing to take down
/// nothing is asked. With something to take down, a CLI, status, name or
/// Serve configuration that cannot be read is an error, never "done" — the
/// book keeps naming the mapping until it is known gone.
fn take_down_own(
    cli: Option<&dyn Cli>,
    remembered: (Option<u16>, Option<u16>),
    listening: Option<u16>,
) -> Result<(), String> {
    if remembered.0.is_none() && listening.is_none() {
        return Ok(());
    }
    let cli = cli.ok_or("tailscale")?;
    let name = cli.status()?.dns_name.ok_or("tailscale-name")?;
    let serve = cli.serve()?;
    take_down(
        cli,
        &tailscale::own_mappings(&serve, &name, remembered, listening),
    )
}

/// Forget the pair a take-down was for once its mappings are known gone,
/// and only while the book still names that pair: a press that wrote a new
/// one in between keeps it.
fn forget_when_gone(
    book: &mut Book,
    taken: (Option<u16>, Option<u16>),
    outcome: &Result<(), String>,
) {
    if outcome.is_ok() && pair_of(book) == taken {
        book.https_port = None;
        book.port = None;
    }
}

fn book_of(core: &Core) -> Book {
    core.book
        .lock()
        .map(|book| book.clone())
        .unwrap_or_default()
}

fn write_book_of(core: &Core, change: impl FnOnce(&mut Book)) {
    {
        let Ok(mut book) = core.book.lock() else {
            return;
        };
        change(&mut book);
    }
    core.save();
}

/// What a person's change in a phone's trust answers when the Tailscale
/// road's book could not keep it. The book on disk, which the next start
/// reads, still holds the trust from before the change.
const TRUST_UNSAVED: &str = "phone_link_book_unsaved: this PC could not write that change down. \
    What it took away holds until a restart, which may give the phone its earlier access back; \
    what it gave was not kept. Try the change again.";

/// A person's change in a phone's trust, answered as the book's write went
/// ([`Core::try_save_change`]); a memory book writes nothing and answers
/// done. What the change takes away goes at once and stays taken while the
/// window runs, written or not; the answers and bot approval it gives reach
/// the phone only once the book that gives them is written, so a change the
/// book could not keep never gave them.
fn write_trust_of(core: &Core, change: impl Fn(&mut Book)) -> Result<(), String> {
    core.try_save_change(change)
        .map_err(|_| TRUST_UNSAVED.to_string())
}

/// The book's half of turning off: the window's mappings taken down, the
/// link marked off, and the pair forgotten only when they went.
fn turn_off(core: &Core, cli: Option<&dyn Cli>, listening: Option<u16>) -> Result<(), String> {
    let pair = pair_of(&book_of(core));
    let outcome = take_down_own(cli, pair, listening);
    write_book_of(core, |book| {
        book.enabled = false;
        forget_when_gone(book, pair, &outcome);
    });
    outcome
}

/// The Tailscale road shut to phones at once, its port still held: every
/// request refused, new or in hand, its code gone, every grant to send work
/// taken back, and nothing accepted. Its phones stay in the book.
fn shut<T: Stop>(core: &Core, seat: &Mutex<Seat<T>>) {
    core.close();
    seat.lock().unwrap_or_else(PoisonError::into_inner).pause();
}

/// Turning the Tailscale road off under its turn: shut again — a turn-on
/// that held the turn may have opened it — and only then `cli` asked to take
/// the window's mappings down, the port let go once they are known gone.
fn turn_road_off<T: Stop>(
    core: &Core,
    seat: &Mutex<Seat<T>>,
    cli: Option<&dyn Cli>,
) -> Result<(), String> {
    shut(core, seat);
    let held = seat.lock().unwrap_or_else(PoisonError::into_inner).port();
    let outcome = turn_off(core, cli, held);
    if outcome.is_ok() {
        seat.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .release();
    }
    outcome
}

/// More than a held port's listen queue holds — std listens with a backlog
/// of 128 — so a drain that gets this far is meeting new arrivals.
const QUEUED_AT_MOST: usize = 256;

/// Close, unread, what waits in a held socket's listen queue. The socket
/// does not block, so this ends at the first accept that finds nothing.
fn drop_queued(socket: &std::net::TcpListener) {
    for _ in 0..QUEUED_AT_MOST {
        if socket.accept().is_err() {
            return;
        }
    }
}

/// A start with the link off still owns the mapping its book names — an off
/// whose take-down failed, a press that failed after mapping — and takes it
/// down without opening anything. `None` when the book names none.
fn sweep_off(core: &Core, cli: Option<&dyn Cli>, held: Option<u16>) -> Option<Result<(), String>> {
    let book = book_of(core);
    if book.enabled || book.https_port.is_none() {
        return None;
    }
    let pair = pair_of(&book);
    let outcome = take_down_own(cli, pair, held);
    write_book_of(core, |book| {
        if !book.enabled {
            forget_when_gone(book, pair, &outcome);
        }
    });
    Some(outcome)
}

/// The window is closing: the mapping it made comes down with it, so no
/// tailnet name points at a loopback port somebody else may take before the
/// next start. The book keeps the link on and its port, and the next start
/// maps it again. The whole close waits [`tailscale::EXIT_CLI_TIMEOUT`] at
/// most: the CLI runs on a thread of its own, and a close that outlives it
/// is finished by the next start. A TLS road stops here too, and the phone
/// app's book is sealed for its phones to come back as they were only at
/// the window's clean exit ([`clean_exit`]).
pub(crate) fn shutdown() {
    let _ = road::ROADS.shut_for_exit();
    let Some(link) = link() else {
        return;
    };
    if link.held_port().is_none() || link.closing.swap(true, Ordering::SeqCst) {
        return;
    }
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        link.close();
        let _ = done.send(());
    });
    let _ = finished.recv_timeout(tailscale::EXIT_CLI_TIMEOUT);
}

/// The window's clean exit, its very last step: the phone app's book the
/// close left ([`shutdown`]) is sealed as one its phones come back under as
/// they were. An exit cut short before this brings each of them back
/// waiting for the person at this PC.
pub(crate) fn clean_exit() {
    road::ROADS.seal_at_clean_exit();
}

/// Read the book and, when a person had turned the link on, bring it back up
/// off the boot path; when they had turned it off and the book still names a
/// mapping, take that down.
pub(crate) fn boot(app: &AppHandle, local_data_root: &std::path::Path) {
    let path = book::book_path(local_data_root);
    let held = book::load(&path);
    let start = start_of(&held);
    // The phone app's road comes back only while the Tailscale road stays
    // off: one road serves at a time.
    let resume_app = app::boot(local_data_root) && start != Start::BringUp;
    // The loopback port the book's mapping points at is bound first, before
    // the hook bridge binds, so nothing this process starts is handed it.
    let reserved = held
        .https_port
        .and(held.port)
        .and_then(|port| std::net::TcpListener::bind((tailscale::LOOPBACK, port)).ok());
    let core = Arc::new(Core::new(Some(path), held));
    let made = LINK.set(Link {
        app: app.clone(),
        core,
        seat: Mutex::new(Seat::new(reserved)),
        gate: Mutex::new(Gate::default()),
        vapid: Mutex::new(None),
        last: Mutex::new(Look::default()),
        epoch: AtomicU64::new(0),
        turn: Mutex::new(()),
        closing: AtomicBool::new(false),
    });
    if made.is_ok() && resume_app {
        let window: Arc<dyn Window> = Arc::new(AppWindow { app: app.clone() });
        std::thread::spawn(move || {
            #[cfg(target_os = "macos")]
            if !app::keychain_ready() {
                eprintln!(
                    "zerocode-shell: phone link paused. Turn it on in Settings to authorize Keychain access for this build."
                );
                return;
            }
            let _ = app_start(window, false);
        });
    }
    if made.is_err() || start == Start::Nothing {
        return;
    }
    std::thread::spawn(move || {
        let Some(link) = link() else {
            return;
        };
        if start == Start::Sweep {
            link.sweep();
        } else if let Err(word) = link.bring_up(false)
            && let Ok(mut look) = link.last.lock()
        {
            look.problem = Some(word);
        }
    });
}

/// What a start does with the book it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    Nothing,
    /// A person had turned the link on.
    BringUp,
    /// The link is off, and the book still names a mapping of the window's.
    Sweep,
}

fn start_of(book: &Book) -> Start {
    if book.enabled {
        Start::BringUp
    } else if book.https_port.is_some() {
        Start::Sweep
    } else {
        Start::Nothing
    }
}

/// A task that can be told to stop: the accept loop, or a test's stand-in.
trait Stop {
    fn stop(self);
}

impl Stop for tauri::async_runtime::JoinHandle<()> {
    fn stop(self) {
        self.abort();
    }
}

/// The listener's loopback port, served or only held. Holding keeps it bound
/// and accepts nothing: no byte goes out, and no other program can take it.
/// The port is let go only by [`Seat::release`], once the window knows no
/// mapping of its points there — a mapping that may stand never points at a
/// port somebody else can bind.
struct Seat<T: Stop> {
    serving: Option<Serving<T>>,
    held: Option<std::net::TcpListener>,
}

struct Serving<T> {
    port: u16,
    task: T,
    /// The socket the task accepts on, kept so stopping the task keeps the port.
    socket: std::net::TcpListener,
}

impl<T: Stop> Seat<T> {
    fn new(held: Option<std::net::TcpListener>) -> Self {
        Self {
            serving: None,
            held,
        }
    }

    fn serving_port(&self) -> Option<u16> {
        self.serving.as_ref().map(|serving| serving.port)
    }

    /// The port the window holds, served or not.
    fn port(&self) -> Option<u16> {
        self.serving_port().or_else(|| {
            self.held
                .as_ref()
                .and_then(|socket| socket.local_addr().ok())
                .map(|address| address.port())
        })
    }

    fn take_held(&mut self) -> Option<std::net::TcpListener> {
        self.held.take()
    }

    fn hold(&mut self, socket: std::net::TcpListener) {
        self.held = Some(socket);
    }

    fn serve(&mut self, port: u16, task: T, socket: std::net::TcpListener) {
        self.serving = Some(Serving { port, task, socket });
    }

    /// Stop accepting and keep the port.
    fn pause(&mut self) {
        if let Some(serving) = self.serving.take() {
            serving.task.stop();
            self.held = Some(serving.socket);
        }
    }

    /// Let the port go: no mapping of the window's points at it any more.
    fn release(&mut self) {
        self.pause();
        self.held = None;
    }
}

/// One more minute look that could not read Tailscale; whether the listener
/// now stops accepting.
fn missed_look(missed: &mut u32) -> bool {
    *missed += 1;
    *missed >= MISSED_LOOKS_BEFORE_CLOSING
}

/// The listener's socket: one already serving, or a fresh one that accepts
/// nothing until the judgment says to serve.
enum Socket {
    Serving(u16),
    Bound(std::net::TcpListener, u16),
}

impl Socket {
    fn port(&self) -> u16 {
        match self {
            Self::Serving(port) | Self::Bound(_, port) => *port,
        }
    }
}

/// The pane's whole picture.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkStatus {
    /// Which road serves: `tailscale`, a TLS road's `lan` or `relay`, or the
    /// phone app's `app`.
    mode: &'static str,
    enabled: bool,
    listening: bool,
    tailscale: Tailnet,
    #[serde(skip_serializing_if = "Option::is_none")]
    exposure: Option<Exposure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    push_ready: bool,
    devices: Vec<DeviceView>,
    /// The HTTPS ports the link may use, for the pane's words about them.
    phone_ports: [u16; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    code_expires_ms: Option<i64>,
    /// The phone app's road only: its relay reaches the relay server now.
    #[serde(skip_serializing_if = "Option::is_none")]
    app_relay: Option<bool>,
    /// The phone app's road only: its direct seat is bound on a private
    /// address now.
    #[serde(skip_serializing_if = "Option::is_none")]
    app_direct: Option<bool>,
    /// The phone app's road only: its tailnet seat is bound on this
    /// machine's own Tailscale address now. That it is there says nothing of
    /// who gets through: a pairing through it still waits on Tailscale
    /// naming the phone this PC's owner's.
    #[serde(skip_serializing_if = "Option::is_none")]
    app_tailnet: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PairingCode {
    code: String,
    url: String,
    expires_ms: i64,
    /// The QR of `url`, as an SVG drawn in `currentColor`.
    qr_svg: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TestPush {
    sent: usize,
    gone: usize,
    failed: usize,
}

impl Link {
    fn book(&self) -> Book {
        book_of(&self.core)
    }

    fn write_book(&self, change: impl FnOnce(&mut Book)) {
        write_book_of(&self.core, change);
    }

    fn turn(&self) -> MutexGuard<'_, ()> {
        self.turn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn seat(&self) -> MutexGuard<'_, Seat<tauri::async_runtime::JoinHandle<()>>> {
        self.seat.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The port the listener accepts on, while it does.
    fn listening_port(&self) -> Option<u16> {
        self.seat().serving_port()
    }

    /// The port the window holds, accepting or not.
    fn held_port(&self) -> Option<u16> {
        self.seat().port()
    }

    fn status(&self) -> LinkStatus {
        let book = self.book();
        let look = self
            .last
            .lock()
            .map(|look| look.clone())
            .unwrap_or_default();
        let listening = self.listening_port().is_some();
        let url = match (&look.tailnet.dns_name, book.https_port, look.exposure) {
            (Some(name), Some(port), Some(Exposure::Ours)) if listening => {
                Some(format!("https://{name}:{port}/"))
            }
            _ => None,
        };
        let now = crate::usage_runtime::epoch_ms_now();
        LinkStatus {
            mode: "tailscale",
            enabled: book.enabled,
            listening,
            tailscale: look.tailnet,
            exposure: look.exposure,
            problem: look.problem,
            url,
            push_ready: self.vapid.lock().map(|key| key.is_some()).unwrap_or(false),
            devices: book.views(),
            phone_ports: tailscale::HTTPS_PORTS,
            code_expires_ms: self
                .core
                .pairing
                .lock()
                .ok()
                .and_then(|pairing| pairing.standing_until(now)),
            app_relay: None,
            app_direct: None,
            app_tailnet: None,
        }
    }

    /// Look at Tailscale without changing anything.
    fn look(&self) -> Look {
        let cli = Installed::find();
        self.read(as_cli(cli.as_ref())).0
    }

    /// One read of Tailscale — status, then Serve — that the pane and a
    /// judgment share: what the pane shows, and this machine's name and the
    /// Serve configuration, or why they could not be read.
    fn read(&self, cli: Option<&dyn Cli>) -> (Look, Result<(String, ServeConfig), String>) {
        let Some(cli) = cli else {
            return (Look::default(), Err("tailscale".into()));
        };
        let tailnet = match cli.status() {
            Ok(tailnet) => tailnet,
            Err(error) => {
                let look = Look {
                    tailnet: Tailnet::unread(),
                    ..Look::default()
                };
                return (look, Err(error));
            }
        };
        let mut look = Look {
            tailnet,
            exposure: None,
            problem: None,
        };
        let (Some(name), true) = (look.tailnet.dns_name.clone(), look.tailnet.running) else {
            return (look, Err("tailscale-stopped".into()));
        };
        match cli.serve() {
            Ok(serve) => {
                let https = self.book().https_port.unwrap_or(tailscale::HTTPS_PORTS[0]);
                look.exposure = Some(tailscale::exposure_of(
                    &serve,
                    &name,
                    https,
                    self.listening_port(),
                    hook_port(),
                ));
                (look, Ok((name, serve)))
            }
            Err(error) => {
                look.problem = Some(error.clone());
                (look, Err(error))
            }
        }
    }

    fn remember(&self, look: Look) {
        if let Ok(mut held) = self.last.lock() {
            *held = look.clone();
        }
        if let Ok(mut hosts) = self.core.hosts.lock() {
            hosts.dns_name = look.tailnet.dns_name.clone();
        }
        if let Ok(mut owner) = self.core.owner.lock() {
            owner.clone_from(&look.tailnet.owner_login);
        }
    }

    /// Turn the link on: listener, then the Serve mapping. `asked` is a
    /// person's press; a start serves only behind the phone port it had.
    /// Whatever stops it stops the listener accepting again.
    fn bring_up(&'static self, asked: bool) -> Result<(), String> {
        let outcome = {
            let _turn = self.turn();
            // One road at a time: the TLS road goes off before this one comes up.
            if road::ROADS.engaged() {
                return Err(road::BUSY.to_string());
            }
            let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
            let outcome = self.bring_up_at(asked);
            match outcome {
                Ok(()) => {
                    // Only a turn-on opens a road a turn-off closed, never a
                    // minute's look serving again, and only once it serves.
                    self.core.reopen();
                    self.watch(epoch);
                }
                Err(_) => self.stop_listener(),
            }
            outcome
        };
        // The keychain and the pane's look need no lock.
        if outcome.is_ok() {
            if asked {
                self.load_vapid(true);
            } else if resume_push(&self.book()) {
                #[cfg(target_os = "macos")]
                let resume = keychain::may_resume(&[VAPID_ACCOUNT]);
                #[cfg(not(target_os = "macos"))]
                let resume = true;
                if resume {
                    self.load_vapid(false);
                }
            }
            let look = self.look();
            self.remember(look);
        }
        outcome
    }

    fn bring_up_at(&'static self, asked: bool) -> Result<(), String> {
        let cli = Installed::find().ok_or("tailscale")?;
        let tailnet = cli.status().unwrap_or_else(|_| Tailnet::unread());
        let refused_before = |word: &str| {
            self.remember(Look {
                tailnet: tailnet.clone(),
                ..Look::default()
            });
            Err(word.to_string())
        };
        if !tailnet.running {
            return refused_before("tailscale-stopped");
        }
        let Some(name) = tailnet.dns_name.clone() else {
            return refused_before("tailscale-name");
        };
        if !tailnet.https_ready {
            return refused_before("tailscale-https");
        }
        let book = self.book();
        let socket = self.bind(book.port)?;
        let listener = socket.port();
        let https = match self.judge(&cli, &tailnet, &name, &book, listener, asked) {
            Ok(https) => https,
            Err(word) => {
                // A mapping of the window's may still point here.
                self.hold(socket);
                return Err(word);
            }
        };
        self.serve(socket)?;
        self.write_book(|book| {
            book.enabled = true;
            book.port = Some(listener);
            book.https_port = Some(https);
        });
        Ok(())
    }

    /// Read Serve, take down what the judgment says, and map the phone port
    /// when it says to: the HTTPS port to serve behind, or why not.
    fn judge(
        &self,
        cli: &Installed,
        tailnet: &Tailnet,
        name: &str,
        book: &Book,
        listener: u16,
        asked: bool,
    ) -> Result<u16, String> {
        let serve = cli.serve()?;
        let facts = Facts {
            config: &serve,
            dns_name: name,
            remembered: pair_of(book),
            listener,
            hook: hook_port(),
            asked,
        };
        let mut decision = tailscale::decide(&facts);
        take_down(cli, &decision.remove)?;
        if !decision.remove.is_empty() && matches!(decision.then, Then::Serve { .. }) {
            // What the CLI left is read again rather than assumed.
            let left = cli.serve()?;
            decision = tailscale::decide(&Facts {
                config: &left,
                ..facts
            });
            if !decision.remove.is_empty() {
                decision.then = Then::Refuse(Refusal::Shared);
            }
        }
        match decision.then {
            Then::Serve { https, map } => {
                if map {
                    // The book names the mapping before it exists, so one a
                    // failure leaves behind is still the window's to take down.
                    self.write_book(|book| {
                        book.port = Some(listener);
                        book.https_port = Some(https);
                    });
                    cli.run(&tailscale::serve_on_args(https, listener))?;
                }
                Ok(https)
            }
            Then::Refuse(refusal) => {
                self.remember(Look {
                    tailnet: tailnet.clone(),
                    exposure: Some(refusal.exposure()),
                    problem: None,
                });
                Err(refusal.word().into())
            }
        }
    }

    /// The close's half of [`shutdown`]: the window's mappings, then the
    /// listener. The process ends right after, port and all.
    fn close(&self) {
        let _turn = self.turn();
        self.epoch.fetch_add(1, Ordering::SeqCst);
        let cli = Installed::find_within(tailscale::EXIT_CLI_TIMEOUT);
        let _ = take_down_own(
            as_cli(cli.as_ref()),
            pair_of(&self.book()),
            self.held_port(),
        );
        self.stop_listener();
    }

    /// A start with the link off: [`sweep_off`], and the held port let go
    /// once nothing of the window's points at it.
    fn sweep(&self) {
        let _turn = self.turn();
        let cli = Installed::find();
        if let Some(Ok(())) = sweep_off(&self.core, as_cli(cli.as_ref()), self.held_port()) {
            self.release_port();
        }
    }

    fn release_port(&self) {
        self.seat().release();
    }

    /// Turn the link off: shut to phones first — no request, new or in
    /// hand, answers, approves, sends work or pairs, the code and every grant
    /// to send work are gone, and nothing is accepted, the port still held —
    /// then the Serve mappings this window made, and the port. A mapping
    /// that could not be taken down stays named in the book and its port
    /// stays held, and the next start takes it down.
    fn bring_down(&self) -> Result<(), String> {
        // Before the turn: a minute's look may hold it while the CLI answers.
        shut(&self.core, &self.seat);
        let outcome = {
            let _turn = self.turn();
            self.epoch.fetch_add(1, Ordering::SeqCst);
            let cli = Installed::find();
            turn_road_off(&self.core, &self.seat, as_cli(cli.as_ref()))
        };
        let look = self.look();
        self.remember(look);
        outcome
    }

    /// The socket a turn-on judges with: the serving one, the port the
    /// window holds, the port the book remembers, or any.
    fn bind(&self, remembered: Option<u16>) -> Result<Socket, String> {
        if let Some(port) = self.listening_port() {
            return Ok(Socket::Serving(port));
        }
        let held = self.seat().take_held();
        let bound = match held {
            Some(socket) => socket,
            None => remembered
                .and_then(|port| std::net::TcpListener::bind((tailscale::LOOPBACK, port)).ok())
                .map_or_else(|| std::net::TcpListener::bind((tailscale::LOOPBACK, 0)), Ok)
                .map_err(|error| format!("listen: {error}"))?,
        };
        let port = bound
            .local_addr()
            .map_err(|error| format!("listen: {error}"))?
            .port();
        if let Err(error) = bound.set_nonblocking(true) {
            self.seat().hold(bound);
            return Err(format!("listen: {error}"));
        }
        Ok(Socket::Bound(bound, port))
    }

    /// Keep a socket a turn-on bound but did not serve.
    fn hold(&self, socket: Socket) {
        if let Socket::Bound(socket, _) = socket {
            self.seat().hold(socket);
        }
    }

    /// Start accepting on a socket the judgment said to serve.
    fn serve(&'static self, socket: Socket) -> Result<(), String> {
        let Socket::Bound(bound, port) = socket else {
            return Ok(());
        };
        // What queued at a held port since a turn-off closed the road was
        // sent to the road that was off: it is closed unread, not served by
        // the turn-on that opens it.
        if self.core.closed() {
            drop_queued(&bound);
        }
        let kept = match bound.try_clone() {
            Ok(kept) => kept,
            Err(error) => {
                self.seat().hold(bound);
                return Err(format!("listen: {error}"));
            }
        };
        if let Ok(mut hosts) = self.core.hosts.lock() {
            hosts.listener_port = port;
        }
        let core = Arc::clone(&self.core);
        let window: Arc<dyn Window> = Arc::new(AppWindow {
            app: self.app.clone(),
        });
        let task = tauri::async_runtime::spawn(async move {
            let Ok(listener) = tokio::net::TcpListener::from_std(bound) else {
                return;
            };
            let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    tokio::time::sleep(ACCEPT_REST).await;
                    continue;
                };
                let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let core = Arc::clone(&core);
                let window = Arc::clone(&window);
                tauri::async_runtime::spawn(async move {
                    server::serve_seat(stream, core, window).await;
                    drop(permit);
                });
            }
        });
        self.seat().serve(port, task, kept);
        Ok(())
    }

    /// Stop accepting; the port stays the window's.
    fn stop_listener(&self) {
        self.seat().pause();
    }

    /// Re-read Tailscale every minute while on, once for the pane and the
    /// judgment both, and judge it as a start would: a refusal takes the
    /// window's mappings down and stops the listener. Two looks in a row
    /// that cannot read Tailscale stop it accepting too, port still held,
    /// and the next look that can judges it as a start would and serves it
    /// again.
    fn watch(&'static self, epoch: u64) {
        std::thread::spawn(move || {
            let mut missed = 0;
            loop {
                std::thread::sleep(RECHECK);
                let _turn = self.turn();
                if self.epoch.load(Ordering::SeqCst) != epoch {
                    return;
                }
                let Some(listener) = self.listening_port() else {
                    match self.bring_up_at(false) {
                        Ok(()) => {
                            missed = 0;
                            let look = self.look();
                            self.remember(look);
                        }
                        Err(word) => {
                            self.stop_listener();
                            if let Ok(mut look) = self.last.lock() {
                                look.problem = Some(word);
                            }
                        }
                    }
                    continue;
                };
                let cli = Installed::find();
                let (mut look, read) = self.read(as_cli(cli.as_ref()));
                let refused = match (read, as_cli(cli.as_ref())) {
                    (Ok((name, serve)), Some(cli)) => {
                        missed = 0;
                        let refusal = self.refusal_of(cli, &name, &serve, listener);
                        if let Some(refusal) = refusal {
                            look.exposure = Some(refusal.exposure());
                            look.problem = Some(refusal.word().into());
                        }
                        refusal.is_some()
                    }
                    (Ok(_), None) => false,
                    (Err(error), _) => {
                        if missed_look(&mut missed) {
                            self.stop_listener();
                            look.problem = Some(error);
                        }
                        false
                    }
                };
                self.remember(look);
                if refused {
                    return;
                }
            }
        });
    }

    /// Judge the running link on one read; when refused, take its mappings
    /// down and stop the listener.
    fn refusal_of(
        &self,
        cli: &dyn Cli,
        name: &str,
        serve: &ServeConfig,
        listener: u16,
    ) -> Option<Refusal> {
        let book = self.book();
        let decision = tailscale::decide(&Facts {
            config: serve,
            dns_name: name,
            remembered: pair_of(&book),
            listener,
            hook: hook_port(),
            asked: false,
        });
        let Then::Refuse(refusal) = decision.then else {
            return None;
        };
        let _ = take_down(cli, &decision.remove);
        self.stop_listener();
        Some(refusal)
    }

    /// Read the VAPID key, making one when `create` and none is kept.
    fn load_vapid(&self, create: bool) {
        if self.vapid.lock().map(|key| key.is_some()).unwrap_or(true) {
            return;
        }
        let secrets = VerifiedSecretStore::new(CREDENTIAL_SERVICE);
        let Some(key) = vapid_key(&secrets, create) else {
            return;
        };
        let public = web_push::encode(&web_push::public_bytes(&key.public_key()));
        if let Ok(mut held) = self.vapid.lock() {
            *held = Some(key);
        }
        if let Ok(mut held) = self.core.vapid_public.lock() {
            *held = Some(public);
        }
    }

    /// Send one notice to every subscribed phone; forget the ones the push
    /// service calls gone.
    async fn deliver(&self, notice: &Notice) -> TestPush {
        let mut outcome = TestPush {
            sent: 0,
            gone: 0,
            failed: 0,
        };
        let key = self.vapid.lock().ok().and_then(|key| key.clone());
        let Some(key) = key else {
            return outcome;
        };
        let targets = self.book().push_targets();
        if targets.is_empty() {
            return outcome;
        }
        let Ok(client) = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(PUSH_TIMEOUT)
            .build()
        else {
            outcome.failed = targets.len();
            return outcome;
        };
        let payload = serde_json::to_vec(notice).unwrap_or_default();
        let now_secs = u64::try_from(crate::usage_runtime::epoch_ms_now() / 1000).unwrap_or(0);
        for target in targets {
            let sealed = web_push::Receiver::from_keys(&target.p256dh, &target.auth)
                .ok()
                .and_then(|receiver| {
                    let sender = web_push::random_secret_key()?;
                    let salt = random_bytes::<16>()?;
                    web_push::encrypt(&payload, &receiver, &sender, salt).ok()
                });
            let authorization = web_push::vapid_authorization(
                &key,
                &target.endpoint,
                zerocode_core::skill::SKILLS_REPOSITORY_URL,
                now_secs,
            );
            let (Some(body), Some(authorization)) = (sealed, authorization) else {
                outcome.failed += 1;
                continue;
            };
            let answer = client
                .post(&target.endpoint)
                .header("TTL", web_push::PUSH_TTL_SECS.to_string())
                .header("Content-Encoding", "aes128gcm")
                .header("Content-Type", "application/octet-stream")
                .header("Urgency", "high")
                .header("Topic", notice.topic())
                .header("Authorization", authorization)
                .body(body)
                .send()
                .await;
            match answer.map(|answer| web_push::delivery_of(answer.status().as_u16())) {
                Ok(web_push::Delivery::Sent) => outcome.sent += 1,
                Ok(web_push::Delivery::Gone) => {
                    outcome.gone += 1;
                    self.write_book(|book| {
                        book.forget_push(&target.endpoint);
                    });
                }
                Ok(web_push::Delivery::Failed) | Err(_) => outcome.failed += 1,
            }
        }
        outcome
    }
}

/// The window, as the listener reads it.
struct AppWindow {
    app: AppHandle,
}

impl Window for AppWindow {
    fn now_ms(&self) -> i64 {
        crate::usage_runtime::epoch_ms_now()
    }

    fn status(&self) -> StatusView {
        StatusView {
            version: env!("CARGO_PKG_VERSION").to_string(),
            name: machine_name(),
        }
    }

    fn panes(&self) -> Vec<PaneView> {
        panes_of(&self.app)
    }

    fn chat_panes(&self) -> Vec<PaneView> {
        review::chat_panes(&self.app.state::<AppState>())
    }

    fn work(&self) -> Vec<review::Work> {
        review::list(&self.app)
    }

    fn project_roots(&self) -> Vec<std::path::PathBuf> {
        workspace::open_projects(&self.app.state::<AppState>())
    }

    fn task_agents(&self) -> Vec<assistant::Provider> {
        assistant::providers(|id| zerocode_core::agent::agent_spec(id).is_some())
    }

    fn task_models(&self, agent: &str) -> Vec<crate::slash_catalog::ModelRow> {
        workspace::models_for(&self.app.state::<AppState>(), agent)
    }

    fn start_task(
        &self,
        task: workspace::Task,
        current: &dyn Fn() -> bool,
    ) -> Result<String, &'static str> {
        task.start(&self.app, current)
    }

    fn work_identity(&self, pane: &str) -> Option<String> {
        review::identity_of(&self.app, pane)
    }

    fn assistants(&self) -> Vec<assistant::Provider> {
        assistant::available()
    }

    fn start_assistant(
        &self,
        agent: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Option<Box<dyn assistant::Conversation>> {
        let state = self.app.state::<AppState>();
        assistant::start(state.config_root(), agent, model, effort).ok()
    }

    fn voice(&self, action: voice::Action<'_>) -> Option<serde_json::Value> {
        voice::invoke(action)
    }

    fn history(
        &self,
        pane: &str,
        identity: &str,
        read: crate::cmd::terminal::LogRead,
    ) -> Option<review::Page> {
        review::history(&self.app, pane, identity, read)
    }

    fn paired(&self, name: &str, at_ms: i64) {
        use tauri::Emitter as _;
        let _ = self.app.emit_to(
            crate::MAIN_WINDOW_LABEL,
            PAIRED_EVENT,
            Paired {
                name: name.to_string(),
                at_ms,
            },
        );
    }

    fn pair_request(&self, id: &str, name: &str, mode: &str, match_code: &str) {
        use tauri::Emitter as _;
        let _ = self.app.emit_to(
            crate::MAIN_WINDOW_LABEL,
            PAIR_REQUEST_EVENT,
            serde_json::json!({ "id": id, "name": name, "mode": mode, "matchCode": match_code }),
        );
    }

    fn pair_closed(&self, id: &str) {
        pair_closed(&self.app, id);
    }

    fn answer_question(
        &self,
        pane_id: &str,
        question_id: &str,
        selections: Vec<zerocode_core::ask::AskSelection>,
    ) -> server::AnswerOutcome {
        let Some(term) = pane_id
            .strip_prefix("term-")
            .and_then(|digits| digits.parse::<u32>().ok())
        else {
            return server::AnswerOutcome::NotFound;
        };
        let agents = crate::cmd::board::pane_agents(self.app.state::<AppState>());
        let agent = agents.into_iter().find(|row| row.term == term);
        let (prompt, agent_name) =
            match validate_answer_target(agent, term, question_id, &selections) {
                Ok(ready) => ready,
                Err(refusal) => return refusal,
            };
        match crate::cmd::terminal::answer_ask(
            self.app.clone(),
            term,
            agent_name.to_string(),
            prompt,
            selections,
        ) {
            Ok(()) => server::AnswerOutcome::Answered,
            Err(error) if crate::cmd::terminal::refused_as_passed(&error) => {
                server::AnswerOutcome::QuestionChanged
            }
            Err(error) if crate::cmd::terminal::refused_in_flight(&error) => {
                server::AnswerOutcome::InFlight
            }
            Err(error) => server::AnswerOutcome::Failed(error),
        }
    }

    fn answer_request(
        &self,
        pane_id: &str,
        selections: &[zerocode_core::ask::AskSelection],
        valid: &dyn Fn(&str) -> bool,
    ) -> server::AnswerOutcome {
        review::answer_request(&self.app, pane_id, selections, valid)
    }

    fn bot_approvals(&self) -> Vec<crate::bots_runtime::BotApproval> {
        self.app
            .state::<AppState>()
            .bots()
            .approvals_snapshot()
            .into_iter()
            .filter(|card| {
                card.status == "pending" && card.kind == crate::bots_runtime::APPROVAL_CARD
            })
            .map(|mut card| {
                card.tool = zerocode_core::private_data::mask(&card.tool).text;
                card.summary = zerocode_core::private_data::mask(&card.summary).text;
                card
            })
            .collect()
    }

    fn resolve_bot_approval(
        &self,
        approval_id: &str,
        decision: &str,
    ) -> Result<crate::bots_runtime::BotApproval, String> {
        let state = self.app.state::<AppState>();
        crate::cmd::bots::resolve_bot_approval_remote(
            &self.app,
            state.inner(),
            approval_id,
            decision,
        )
    }

    fn instructable(&self) -> Vec<server::Instructable> {
        let state = self.app.state::<AppState>();
        agent_rows(&self.app)
            .into_iter()
            .filter_map(|row| {
                let heard = heard_of(&state, row.agent.term);
                let seat = seat_now(&state, &row.agent, row.task.as_deref(), heard).ok()?;
                let raw = raw_of(&row.agent, row.worktree.as_deref(), row.task.as_deref());
                let view = view::project(&raw).unwrap_or_else(|| view::resting(&raw));
                Some(server::Instructable {
                    view,
                    seat: seat.now,
                    identity: seat.identity,
                })
            })
            .collect()
    }

    fn instruct_seat(&self, pane_id: &str) -> Result<String, instruction::Unready> {
        if pane_id.starts_with("wire-") {
            return review::wire_seat(&self.app, pane_id);
        }
        let state = self.app.state::<AppState>();
        let row = agent_row_of(&self.app, pane_id)?;
        if let Some(steer) = review::current_steer(&state, &row) {
            return Ok(steer.now);
        }
        let heard = heard_of(&state, row.agent.term);
        seat_now(&state, &row.agent, row.task.as_deref(), heard).map(|seat| seat.now)
    }

    fn instruct(&self, pane_id: &str, seat: &str, prompt: String) -> server::InstructOutcome {
        if pane_id.starts_with("wire-") {
            return review::send_wire(&self.app, pane_id, seat, &prompt);
        }
        use instruction::Unready;
        use server::InstructOutcome;
        let state = self.app.state::<AppState>();
        let Ok(row) = agent_row_of(&self.app, pane_id) else {
            return InstructOutcome::NotFound;
        };
        if let Some(steer) = review::current_steer(&state, &row) {
            if steer.now != seat {
                return InstructOutcome::Changed;
            }
            return match crate::cmd::terminal::pane_steer(
                self.app.clone(),
                state,
                row.agent.term,
                prompt,
            ) {
                Ok(()) => InstructOutcome::Accepted,
                Err(error)
                    if matches!(
                        error.as_str(),
                        zerocode_core::agent::turn_refusal::LANDED
                            | zerocode_core::agent::turn_refusal::UNKNOWN
                    ) =>
                {
                    InstructOutcome::Unknown
                }
                Err(_) => InstructOutcome::Refused,
            };
        }
        let heard = heard_of(&state, row.agent.term);
        match seat_now(&state, &row.agent, row.task.as_deref(), heard) {
            Ok(standing) if standing.now == seat => {}
            Err(Unready::Busy | Unready::Composing) => return InstructOutcome::Busy,
            _ => return InstructOutcome::Changed,
        }
        type_at_rest(&state, row.agent.term, row.agent.agent, heard, prompt)
    }

    fn cu_targets(&self) -> Vec<instruction::CuTarget> {
        let state = self.app.state::<AppState>();
        let document = crate::settings_runtime::load_settings_resilient(state.settings()).document;
        let seal = crate::emulator::real_phone_seal();
        document
            .emulator_real_phone_consent
            .keys()
            .filter(|handle| {
                matches!(
                    instruction::Target::parse(handle),
                    Some(instruction::Target::Device(_))
                ) && seal.allows(&document, handle)
            })
            .map(|handle| instruction::CuTarget::of(handle.as_str()))
            .collect()
    }

    fn real_device_in_use(&self) -> bool {
        driven_lately(
            REAL_DEVICE_DRIVEN_MS.load(Ordering::SeqCst),
            crate::usage_runtime::epoch_ms_now(),
        )
    }

    fn stop_computer_use(&self) -> bool {
        crate::cmd::settings::computer_stop(self.app.clone())
            .get("stopped")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }

    fn cu_device(
        &self,
        target: &str,
        action: &serde_json::Value,
    ) -> Result<serde_json::Value, (u16, String)> {
        tauri::async_runtime::block_on(cu_device_async(target, action))
    }
}

/// Maximum number of marks items returned to mobile callers.
const CU_DEVICE_MARKS_MAX: usize = 60;
/// Maximum number of interactive elements included in the compact LLM digest.
const CU_DEVICE_DIGEST_MAX: usize = 40;
/// Maximum number of sequential actions allowed in one `batch` request.
const CU_DEVICE_BATCH_MAX: usize = 6;

const CU_DEVICE_BATCH_ACTIONS: &[&str] =
    &["press", "click", "tap", "type", "scroll", "swipe", "button"];

struct CompactObservation {
    digest: String,
    look: String,
    app: Option<String>,
}

/// Format a compact 1-line-per-element screen digest for mobile LLMs:
/// header `app: <bundle> | look: <id>` followed by up to 40 lines of
/// `[1] label (0.50,0.12)`.
fn format_compact_digest(
    app: Option<&str>,
    look: &str,
    items: &[serde_json::Value],
    screen: (f64, f64),
) -> String {
    let bundle = app.filter(|s| !s.trim().is_empty()).unwrap_or("unknown");
    let mut lines = Vec::with_capacity(1 + items.len().min(CU_DEVICE_DIGEST_MAX));
    lines.push(format!("app: {bundle} | look: {look}"));
    let (sw, sh) = screen;
    for item in items.iter().take(CU_DEVICE_DIGEST_MAX) {
        let Some(mark) = item.get("mark").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        let raw_label = item
            .get("label")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                item.get("role")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("element");
        let label = raw_label.replace(['\r', '\n'], " ");
        let cx = item
            .get("centerX")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0);
        let cy = item
            .get("centerY")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0);
        let nx = if sw > 0.0 {
            (cx / sw).clamp(0.0, 1.0)
        } else {
            cx.clamp(0.0, 1.0)
        };
        let ny = if sh > 0.0 {
            (cy / sh).clamp(0.0, 1.0)
        } else {
            cy.clamp(0.0, 1.0)
        };
        lines.push(format!("[{mark}] {label} ({nx:.2},{ny:.2})"));
    }
    lines.join("\n")
}

fn validate_batch_steps(steps: &[serde_json::Value]) -> Result<(), (u16, String)> {
    if steps.is_empty() || steps.len() > CU_DEVICE_BATCH_MAX {
        return Err((
            400,
            format!("steps must contain between 1 and {CU_DEVICE_BATCH_MAX} actions"),
        ));
    }
    for (idx, step) in steps.iter().enumerate() {
        let Some(action) = step
            .as_object()
            .and_then(|obj| obj.get("action"))
            .and_then(serde_json::Value::as_str)
        else {
            return Err((400, format!("step {idx} missing action")));
        };
        if !CU_DEVICE_BATCH_ACTIONS.contains(&action) {
            return Err((400, format!("step {idx} invalid action '{action}'")));
        }
    }
    Ok(())
}

fn map_provider_error(error: zerocode_core::computer_use_protocol::ProviderError) -> (u16, String) {
    use zerocode_core::agent_emulator::real_android::{
        PHONE_COMMAND_REFUSED, PHONE_EMULATOR_ONLY, PHONE_INSTALL_REFUSED, PHONE_POWER_REFUSED,
        PHONE_SETTINGS_REFUSED, PHONE_UNAUTHORIZED,
    };
    use zerocode_core::agent_emulator::real_phone::{
        PHONE_LOCK_UNREAD, PHONE_LOCKED, PHONE_NOT_ALLOWED, PHONE_NOT_INSTALLED,
        PHONE_SECURE_FIELD, PHONE_UNREACHABLE,
    };
    use zerocode_core::computer_use_protocol::error_code;

    let status = match error.code.as_str() {
        PHONE_LOCKED
        | PHONE_LOCK_UNREAD
        | PHONE_SECURE_FIELD
        | PHONE_NOT_ALLOWED
        | PHONE_NOT_INSTALLED
        | PHONE_UNREACHABLE
        | PHONE_UNAUTHORIZED
        | PHONE_EMULATOR_ONLY
        | PHONE_SETTINGS_REFUSED
        | PHONE_POWER_REFUSED
        | PHONE_INSTALL_REFUSED
        | PHONE_COMMAND_REFUSED
        | error_code::CONFIRMATION_REQUIRED
        | error_code::CONFIRMATION_REFUSED
        | error_code::CONFIRMATION_TIMEOUT
        | error_code::SECURE_INPUT
        | error_code::STOPPED
        | error_code::PIN_BROKEN
        | error_code::AMBIGUOUS_TARGET
        | error_code::ELEMENT_NOT_FOUND => 409,
        error_code::INVALID_ARGUMENT => 400,
        error_code::UNSUPPORTED_CAPABILITY | error_code::ACTION_NOT_SUPPORTED => 501,
        _ => 500,
    };
    let message = if error.message.starts_with(&error.code) {
        error.message
    } else {
        format!("{}: {}", error.code, error.message)
    };
    (status, message)
}

fn point_pair(
    step: &serde_json::Value,
    tuple_key: &str,
    x_key: &str,
    y_key: &str,
) -> Option<(f64, f64)> {
    if let Some(arr) = step.get(tuple_key).and_then(serde_json::Value::as_array)
        && arr.len() == 2
        && let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64())
    {
        return Some((x, y));
    }
    let x = step.get(x_key).and_then(serde_json::Value::as_f64)?;
    let y = step.get(y_key).and_then(serde_json::Value::as_f64)?;
    Some((x, y))
}

async fn observe_compact(
    platform: zerocode_core::computer_use::EmulatorPlatform,
    target: &str,
) -> Result<CompactObservation, (u16, String)> {
    let device = crate::emulator::marks::Device {
        identity: target.to_string(),
        address: target.to_string(),
    };
    let (answer, seen) = crate::emulator::marks::observe_seen(platform, device, None)
        .await
        .map_err(map_provider_error)?;
    let look = answer
        .get("lookId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let app = seen.foreground_app(platform);
    let items = answer
        .get("items")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let digest = format_compact_digest(app.as_deref(), &look, items, seen.screen_size());
    Ok(CompactObservation { digest, look, app })
}

async fn attach_observation(
    platform: zerocode_core::computer_use::EmulatorPlatform,
    target: &str,
    result: &mut serde_json::Value,
) {
    if let Ok(obs) = observe_compact(platform, target).await
        && let Some(obj) = result.as_object_mut()
    {
        obj.insert("digest".to_string(), serde_json::json!(obs.digest));
        obj.insert("look".to_string(), serde_json::json!(obs.look));
        obj.insert("app".to_string(), serde_json::json!(obs.app));
    }
}

async fn execute_device_step(
    platform: zerocode_core::computer_use::EmulatorPlatform,
    is_android: bool,
    target: &str,
    step: &serde_json::Value,
) -> Result<serde_json::Value, (u16, String)> {
    use zerocode_core::computer_use::EmulatorDirection;

    let action = step
        .get("action")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| (400, "missing action".to_string()))?;
    let device = crate::emulator::marks::Device {
        identity: target.to_string(),
        address: target.to_string(),
    };

    let result = match action {
        "press" => {
            let text = step
                .get("text")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| (400, "missing text".to_string()))?;
            let nth = step
                .get("nth")
                .and_then(serde_json::Value::as_u64)
                .and_then(|n| usize::try_from(n).ok());
            crate::emulator::marks::press(platform, device, text, nth, false, None).await
        }
        "click" => {
            let mark = step
                .get("mark")
                .and_then(serde_json::Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| (400, "missing mark".to_string()))?;
            let look = step
                .get("look")
                .or_else(|| step.get("lookId"))
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| (400, "missing look".to_string()))?;
            crate::emulator::marks::click(platform, device, mark, look, None, false).await
        }
        "tap" => {
            let x = step
                .get("x")
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| (400, "missing x".to_string()))?;
            let y = step
                .get("y")
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| (400, "missing y".to_string()))?;
            if is_android {
                crate::emulator::android_phone_door::tap(target, x, y).await
            } else {
                crate::emulator::real_phone_door::tap(target, x, y).await
            }
        }
        "type" => {
            let text = step
                .get("text")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| (400, "missing text".to_string()))?;
            if is_android {
                crate::emulator::android_phone_door::text(target, text).await
            } else {
                crate::emulator::real_phone_door::text(target, text).await
            }
        }
        "scroll" => {
            if let (Some(from), Some(to)) = (
                point_pair(step, "from", "fromX", "fromY"),
                point_pair(step, "to", "toX", "toY"),
            ) {
                if is_android {
                    crate::emulator::android_phone_door::scroll(target, from, to).await
                } else {
                    crate::emulator::real_phone_door::scroll(target, from, to).await
                }
            } else {
                let raw_dir = step
                    .get("direction")
                    .or_else(|| step.get("dir"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("down");
                let direction: EmulatorDirection = raw_dir.parse().map_err(|msg| (400, msg))?;
                let amount = step.get("amount").and_then(serde_json::Value::as_f64);
                let centre = step
                    .get("x")
                    .and_then(serde_json::Value::as_f64)
                    .zip(step.get("y").and_then(serde_json::Value::as_f64));
                crate::emulator::lists::scroll(platform, &device, direction, amount, centre).await
            }
        }
        "swipe" => {
            let from = point_pair(step, "from", "fromX", "fromY")
                .ok_or_else(|| (400, "missing from coordinates".to_string()))?;
            let to = point_pair(step, "to", "toX", "toY")
                .ok_or_else(|| (400, "missing to coordinates".to_string()))?;
            let ms = step
                .get("ms")
                .or_else(|| step.get("durationMs"))
                .and_then(serde_json::Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            if is_android {
                crate::emulator::android_phone_door::swipe(target, from, to, ms).await
            } else {
                crate::emulator::real_phone_door::swipe(target, from, to, ms).await
            }
        }
        "button" => {
            let name = step
                .get("name")
                .or_else(|| step.get("button"))
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| (400, "missing button name".to_string()))?;
            if is_android {
                crate::emulator::android_phone_door::button(target, name).await
            } else {
                crate::emulator::real_phone_door::button(target, name).await
            }
        }
        other => return Err((400, format!("unsupported action '{other}'"))),
    };

    result.map_err(map_provider_error)
}

async fn cu_device_async(
    target: &str,
    body: &serde_json::Value,
) -> Result<serde_json::Value, (u16, String)> {
    use zerocode_core::agent_emulator::real_android::is_android_phone;
    use zerocode_core::computer_use::EmulatorPlatform;

    let is_android = is_android_phone(target);
    let platform = if is_android {
        EmulatorPlatform::Android
    } else {
        EmulatorPlatform::Ios
    };
    let action = body
        .get("action")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| (400, "action".to_string()))?;

    match action {
        "marks" => {
            let filter = body
                .get("filter")
                .or_else(|| body.get("text"))
                .and_then(serde_json::Value::as_str);
            let device = crate::emulator::marks::Device {
                identity: target.to_string(),
                address: target.to_string(),
            };
            let (mut answer, seen) = crate::emulator::marks::observe_seen(platform, device, filter)
                .await
                .map_err(map_provider_error)?;
            let look = answer
                .get("lookId")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            let app = seen.foreground_app(platform);
            let screen = seen.screen_size();
            let digest = {
                let items = answer
                    .get("items")
                    .and_then(serde_json::Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                format_compact_digest(app.as_deref(), &look, items, screen)
            };
            if let Some(items) = answer
                .get_mut("items")
                .and_then(serde_json::Value::as_array_mut)
            {
                items.truncate(CU_DEVICE_MARKS_MAX);
            }
            if let Some(obj) = answer.as_object_mut() {
                obj.insert("digest".to_string(), serde_json::json!(digest));
                obj.insert("look".to_string(), serde_json::json!(look));
                obj.insert("app".to_string(), serde_json::json!(app));
            }
            Ok(answer)
        }
        "apps" => {
            if is_android {
                return Ok(serde_json::json!({ "apps": [], "unsupported": true }));
            }
            let query = body.get("query").and_then(serde_json::Value::as_str);
            crate::emulator::real_phone_door::list_apps(target, query)
                .await
                .map_err(map_provider_error)
        }
        "launch" => {
            if is_android {
                return Err((
                    501,
                    "launch is not supported on real Android phones".to_string(),
                ));
            }
            let app = body
                .get("app")
                .or_else(|| body.get("bundleId"))
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| (400, "missing app".to_string()))?;
            let mut answer = crate::emulator::real_phone_door::launch_app(target, app)
                .await
                .map_err(map_provider_error)?;
            attach_observation(platform, target, &mut answer).await;
            Ok(answer)
        }
        "batch" => {
            let steps = body
                .get("steps")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| (400, "missing steps".to_string()))?;
            validate_batch_steps(steps)?;
            let mut completed = 0usize;
            for step in steps {
                execute_device_step(platform, is_android, target, step).await?;
                completed += 1;
            }
            let mut answer = serde_json::json!({ "completed": completed });
            attach_observation(platform, target, &mut answer).await;
            Ok(answer)
        }
        "press" | "click" | "tap" | "type" | "scroll" | "swipe" | "button" => {
            let mut answer = execute_device_step(platform, is_android, target, body).await?;
            attach_observation(platform, target, &mut answer).await;
            Ok(answer)
        }
        _ => Err((400, "action".to_string())),
    }
}

/// What a pane's agent last reported of itself: its state and when it
/// entered it.
type Heard = (zerocode_core::hook::HookState, i64);

fn heard_of(state: &AppState, term: u32) -> Option<Heard> {
    state
        .pane_states()
        .get(&term)
        .map(|pane| (pane.state, pane.state_started_at))
}

/// The pane a phone names and its agent, or why it holds none.
fn agent_row_of(app: &AppHandle, pane_id: &str) -> Result<AgentRow, instruction::Unready> {
    let term = pane_id
        .strip_prefix("term-")
        .and_then(|digits| digits.parse::<u32>().ok())
        .filter(|term| format!("term-{term}") == pane_id)
        .ok_or(instruction::Unready::NotFound)?;
    if !app.state::<AppState>().terminals().contains_key(&term) {
        return Err(instruction::Unready::NotFound);
    }
    agent_rows(app)
        .into_iter()
        .find(|row| row.agent.term == term)
        .ok_or(instruction::Unready::NotAgent)
}

/// Whether `agent`'s pane takes a phone's work now, read off the window's
/// own records, and the seat that names it.
fn seat_now(
    state: &AppState,
    agent: &crate::window_runtime::PaneAgent,
    task: Option<&str>,
    heard: Option<Heard>,
) -> Result<instruction::Seat, instruction::Unready> {
    let term = agent.term;
    let shell_pane = state.shell_panes().contains(&term);
    let session = state
        .pane_sessions()
        .get(&term)
        .map(|session| session.id.clone());
    let pane = instruction::Pane {
        term,
        agent: agent.agent,
        state: &agent.state,
        ledger: &agent.ledger,
        autonomy: agent.autonomy.as_ref(),
        asking: agent.approval.is_some() || agent.ask_prompt.is_some() || agent.ask.is_some(),
        heard_since: heard.map(|(_, since)| since),
        shell_pane,
        launch: crate::cmd::terminal::launch_of(state, term),
        session: session.as_deref(),
        task,
        line_taken: line_taken(state, term),
        draft: crate::human_input::line_of(term).0,
    };
    instruction::checked_seat(pane, || {
        // A cancelled edit can leave a hand mark until a delivery checks
        // the screen. A phone cannot start that delivery without a key.
        // Never stall the work list behind a busy terminal.
        if let Some(held) = state.terminals().handle(term)
            && let Some(pty) = crate::terminal_registry::lock_pty_within(&held, Duration::ZERO)
        {
            crate::human_input::recheck_pty(term, agent.agent, &pty);
        }
    })
}

/// A delivery holds the pane's line or waits behind one, or an account move
/// holds it.
fn line_taken(state: &AppState, term: u32) -> bool {
    let held = crate::prompt_transaction::line_is_taken(
        &state.deliveries(),
        &state.shell_runtime().moving_terms,
        term,
    );
    held || state
        .prompt_queue()
        .get(&term)
        .is_some_and(|queued| !queued.is_empty())
}

/// Type a phone's words at `term`'s agent through the window's one prompt
/// door, the way the ledger's mail pointer types between turns: only while
/// no prompt holds the line, and only while the agent's own report still says
/// what it said when the pane was judged — at rest — held still from the look
/// to the registration. The delivery then yields at the write itself to the
/// person's draft or hand, a parked question and a relaunch, and clears
/// nothing on the line. Its answer is waited for once every hold is let go,
/// so this blocks: the listener calls it off its async threads.
fn type_at_rest(
    state: &AppState,
    term: u32,
    agent: &'static str,
    heard: Option<Heard>,
    prompt: String,
) -> server::InstructOutcome {
    use server::InstructOutcome;
    use zerocode_core::hook::HookState;
    let at_rest = heard.is_some_and(|(word, _)| matches!(word, HookState::Done | HookState::Idle));
    if !at_rest {
        return InstructOutcome::Changed;
    }
    let readiness = crate::cmd::terminal::PromptReadiness::RestingBesideADraft;
    let runtime = state.shell_runtime();
    let lines = crate::prompt_transaction::PromptLines {
        deliveries: &runtime.deliveries,
        waiters: &runtime.delivery_waiters,
        queue: &runtime.prompt_queue,
        moving: &runtime.moving_terms,
    };
    let looked = std::cell::Cell::new(false);
    let mut words = Some(prompt);
    let mut handed = None;
    crate::prompt_transaction::with_no_prompt_in_flight(&lines, term, &mut || {
        crate::prompt_transaction::observed_then_committed(
            &runtime.pane_states,
            &runtime.pane_holds,
            term,
            &|states| {
                looked.set(true);
                states
                    .get(&term)
                    .map(|pane| (pane.state, pane.state_started_at))
                    == heard
            },
            &mut || {
                if let Some(text) = words.take() {
                    handed = Some(crate::cmd::terminal::type_prompt_at_term(
                        state,
                        term,
                        text,
                        true,
                        Some(agent),
                        readiness,
                    ));
                }
            },
        );
    });
    // The prompt the hold queued, and the bytes the pump left for the hold.
    state.cadence().wake();
    match handed {
        // The delivery's own wait — its door's, and the pane's receipt after
        // it — and no less, as the ledger's paste waits: a shorter one calls
        // words still on their way unknown.
        Some(Ok(waiting)) => heard_within(
            &waiting,
            readiness.door_deadline(Some(agent)) + crate::agent_tools_runtime::RECEIPT_WAIT,
        ),
        Some(Err(_)) => InstructOutcome::NotFound,
        None if looked.get() => InstructOutcome::Changed,
        None => InstructOutcome::Busy,
    }
}

/// What the prompt door did with a phone's words, heard within `wait`.
fn heard_within(
    waiting: &std::sync::mpsc::Receiver<zerocode_pty::DeliveryOutcome>,
    wait: Duration,
) -> server::InstructOutcome {
    use server::InstructOutcome;
    use zerocode_pty::DeliveryOutcome;
    match waiting.recv_timeout(wait) {
        Ok(DeliveryOutcome::Delivered) => InstructOutcome::Accepted,
        // Settled having written nothing: the agent never said it was ready,
        // or the line was not the delivery's when the paste came due.
        Ok(DeliveryOutcome::TimedOut | DeliveryOutcome::Refused(_)) => InstructOutcome::Refused,
        // The words went in without their Enter, or the delivery has not
        // answered — it may still write — or never will.
        Ok(DeliveryOutcome::Unsubmitted(_)) | Err(_) => InstructOutcome::Unknown,
    }
}

fn validate_answer_target(
    agent: Option<crate::window_runtime::PaneAgent>,
    term: u32,
    question_id: &str,
    selections: &[zerocode_core::ask::AskSelection],
) -> Result<(zerocode_core::ask::AskPrompt, &'static str), server::AnswerOutcome> {
    let Some(agent) = agent else {
        return Err(server::AnswerOutcome::NotFound);
    };
    if agent.approval.is_some() {
        return Err(server::AnswerOutcome::PermissionExcluded);
    }
    if zerocode_core::board::Bucket::of_pane(&agent.state, &agent.ledger, agent.autonomy.as_ref())
        != zerocode_core::board::Bucket::Attention
    {
        return Err(server::AnswerOutcome::QuestionChanged);
    }
    let Some(prompt) = agent.ask_prompt else {
        return Err(server::AnswerOutcome::QuestionChanged);
    };
    if !agent.ask_from_hook {
        return Err(server::AnswerOutcome::PermissionExcluded);
    }
    let since_ms = view::waiting_since_ms(agent.state_started_at, agent.at);
    if prompt.questions.is_empty()
        || view::question_id(term, agent.agent, &prompt, since_ms) != question_id
    {
        return Err(server::AnswerOutcome::QuestionChanged);
    }
    if !view::validate_phone_selections(&prompt, selections) {
        return Err(server::AnswerOutcome::InvalidAnswer);
    }
    Ok((prompt, agent.agent))
}

fn project_agent(
    agent: &crate::window_runtime::PaneAgent,
    worktree: Option<&str>,
    task_id: Option<&str>,
) -> Option<PaneView> {
    view::project(&raw_of(agent, worktree, task_id))
}

fn raw_of<'a>(
    agent: &'a crate::window_runtime::PaneAgent,
    worktree: Option<&'a str>,
    task_id: Option<&'a str>,
) -> RawPane<'a> {
    RawPane {
        term: agent.term,
        agent: agent.agent,
        state: &agent.state,
        ledger: &agent.ledger,
        autonomy: agent.autonomy.as_ref(),
        at: agent.at,
        state_started_at: agent.state_started_at,
        worktree,
        task_id,
        approval: agent.approval.is_some(),
        ask_from_hook: agent.ask_from_hook,
        ask: (agent.ask_from_hook && agent.approval.is_none())
            .then_some(agent.ask_prompt.as_ref())
            .flatten(),
    }
}

/// What the window hears when a phone pairs (`ui/shell-remote.js`).
const PAIRED_EVENT: &str = "phone-link:paired";
/// What the main window hears when a phone asks to pair on a TLS road, and
/// when that ask no longer waits; `phone_link_confirm_pairing` answers it.
const PAIR_REQUEST_EVENT: &str = "phone-link:pair-request";
const PAIR_CLOSED_EVENT: &str = "phone-link:pair-closed";

fn pair_closed(app: &AppHandle, id: &str) {
    use tauri::Emitter as _;
    let _ = app.emit_to(
        crate::MAIN_WINDOW_LABEL,
        PAIR_CLOSED_EVENT,
        serde_json::json!({ "id": id }),
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Paired {
    name: String,
    at_ms: i64,
}

/// An agent pane, the checkout it stands in and the task the ledger gave it:
/// what the phone's rows are drawn from.
struct AgentRow {
    agent: crate::window_runtime::PaneAgent,
    worktree: Option<String>,
    task: Option<String>,
    model: Option<String>,
}

fn agent_rows(app: &AppHandle) -> Vec<AgentRow> {
    let state = app.state::<AppState>();
    let agents = crate::cmd::board::pane_agents(app.state::<AppState>());
    let ledger = crate::orchestration::board_ledger_snapshot();
    // Where each pane stands, from the cwd sweep — the checkout's folder name
    // when the folder is inside one. Only its last segment leaves this file.
    let cwds = state.pane_cwds().clone();
    agents
        .into_iter()
        .map(|agent| {
            let worktree = crate::pane_runtime::seated_worktree(&state, agent.term).or_else(|| {
                cwds.get(&agent.term).map(|cwd| {
                    crate::pane_cwd_runtime::checkout_of(cwd).unwrap_or_else(|| cwd.clone())
                })
            });
            let worker = ledger
                .agents
                .iter()
                .find(|row| row.term == Some(agent.term));
            AgentRow {
                agent,
                worktree,
                task: worker.map(|row| row.task_id.clone()),
                model: worker.and_then(|row| row.model.clone()),
            }
        })
        .collect()
}

fn panes_of(app: &AppHandle) -> Vec<PaneView> {
    agent_rows(app)
        .iter()
        .filter_map(|row| project_agent(&row.agent, row.worktree.as_deref(), row.task.as_deref()))
        .collect()
}

/// This computer's short name, for the phone's header.
fn machine_name() -> String {
    #[cfg(unix)]
    {
        let mut buffer = [0u8; 256];
        // SAFETY: the buffer is valid for its length and gethostname writes at
        // most that many bytes.
        let named = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } == 0;
        if named {
            let end = buffer
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(buffer.len());
            let name = String::from_utf8_lossy(&buffer[..end]);
            let short = name.split('.').next().unwrap_or_default().trim();
            if !short.is_empty() {
                return short.to_string();
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(name) = std::env::var_os("COMPUTERNAME") {
            return name.to_string_lossy().into_owned();
        }
    }
    "ZeroCode".to_string()
}

/// A bell rang (`pane_runtime::ring_now`). When it asks for the person and
/// the person is not at the window, the paired phones are told.
pub(crate) fn ring(app: &AppHandle, term: Option<u32>, ring: Ring) {
    let Some(link) = link() else {
        return;
    };
    if !matches!(ring, Ring::Attention) {
        return;
    }
    let Some(term) = term else {
        return;
    };
    if link.listening_port().is_none() || link.book().push_targets().is_empty() {
        return;
    }
    let now = crate::usage_runtime::epoch_ms_now();
    let focused = app
        .get_webview_window("main")
        .and_then(|window| window.is_focused().ok())
        .unwrap_or(false);
    let last_hand = app.state::<AppState>().notify_book().last_hand_ms();
    let present = zerocode_core::notify_call::Attendance::of(focused, last_hand, now)
        == zerocode_core::notify_call::Attendance::Present;
    let verdict = match link.gate.lock() {
        Ok(mut gate) => gate.judge(term, present, now),
        Err(_) => return,
    };
    let Verdict::Send { more } = verdict else {
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let pane = panes_of(&app)
            .into_iter()
            .find(|pane| pane.id == format!("term-{term}"));
        let fallback = PaneView {
            id: format!("term-{term}"),
            agent: String::new(),
            name: String::new(),
            task: None,
            group: "attention",
            waiting: Some("question"),
            since_ms: 0,
            question: None,
        };
        let notice = Notice::for_pane(pane.as_ref().unwrap_or(&fallback), more);
        let _ = link.deliver(&notice).await;
    });
}

fn the_link() -> Result<&'static Link, String> {
    link().ok_or_else(|| "phone link is not ready".to_string())
}

/// The road the person's commands act on: the TLS road while one serves,
/// else the Tailscale road.
enum Active {
    Tls(road::Serving),
    Tailscale(&'static Link),
}

fn active() -> Result<Active, String> {
    match road::ROADS.serving() {
        Some(serving) => Ok(Active::Tls(serving)),
        None => the_link().map(Active::Tailscale),
    }
}

impl Active {
    fn core(&self) -> &Core {
        match self {
            Self::Tls(serving) => &serving.core,
            Self::Tailscale(link) => &link.core,
        }
    }

    /// Change the road's book. The Tailscale road's and the phone app's are
    /// written down, the phone app's in `home`, and what a change gives
    /// reaches a phone only once written. A change the phone app's book
    /// cannot keep ends its pairings instead
    /// ([`app::Home::persist_change`]); one the Tailscale road's book cannot
    /// keep answers [`TRUST_UNSAVED`] ([`write_trust_of`]).
    fn write_book(
        &self,
        home: Option<&app::Home>,
        change: impl Fn(&mut Book),
    ) -> Result<(), String> {
        match (self, home) {
            (Self::Tls(serving), Some(home)) if serving.app.is_some() => {
                home.persist_change(&serving.core, change)
            }
            _ => write_trust_of(self.core(), change),
        }
    }

    fn status(&self) -> LinkStatus {
        match self {
            Self::Tls(serving) => tls_status(serving),
            Self::Tailscale(link) => link.status(),
        }
    }
}

/// A TLS road's picture, read from its own book alone: no Tailscale CLI and
/// no watch. The phone app's road names no address, and listens while its
/// direct or tailnet seat is bound or its relay is online.
fn tls_status(serving: &road::Serving) -> LinkStatus {
    let now = crate::usage_runtime::epoch_ms_now();
    let (url, listening, app_direct, app_relay, app_tailnet) = match &serving.app {
        Some(live) => {
            let direct = live.direct().is_some();
            let relay = live.relay_online();
            let tailnet = live.tailnet().is_some();
            (
                app::URL.to_string(),
                direct || relay || tailnet,
                Some(direct),
                Some(relay),
                Some(tailnet),
            )
        }
        None => (format!("{}/", serving.origin), true, None, None, None),
    };
    LinkStatus {
        mode: serving.mode,
        enabled: true,
        listening,
        tailscale: Tailnet::default(),
        exposure: None,
        problem: None,
        url: Some(url),
        push_ready: false,
        devices: book_of(&serving.core).views(),
        phone_ports: tailscale::HTTPS_PORTS,
        code_expires_ms: serving
            .core
            .pairing
            .lock()
            .ok()
            .and_then(|pairing| pairing.standing_until(now)),
        app_relay,
        app_direct,
        app_tailnet,
    }
}

/// The Tailscale road is turned on or serves.
fn tailscale_on(link: &Link) -> bool {
    link.book().enabled || link.listening_port().is_some()
}

/// A TLS start's first step, under the Tailscale road's own turn so the two
/// roads never come up at once.
fn tls_begin() -> Result<u64, String> {
    let link = link();
    let _turn = link.map(Link::turn);
    if link.is_some_and(tailscale_on) {
        return Err(road::BUSY.to_string());
    }
    road::ROADS.begin().map_err(str::to_string)
}

/// Bring the phone app's road up: a person's start (`asked`) or a restart's.
/// Its leaf and book are read before the Tailscale road's turn is taken, and
/// it serves only while that road is off.
fn app_start(window: Arc<dyn Window>, asked: bool) -> Result<(), String> {
    let start = tls_begin()?;
    let Some(home) = app::home() else {
        road::ROADS.abandon(start);
        return Err(road::CANCELLED.to_string());
    };
    let opened = match app::open(home, window, asked) {
        Ok(opened) => opened,
        Err(word) => {
            road::ROADS.abandon(start);
            return Err(word.to_string());
        }
    };
    let link = link();
    let _turn = link.map(Link::turn);
    if link.is_some_and(tailscale_on) {
        road::ROADS.abandon(start);
        return Err(road::BUSY.to_string());
    }
    opened.finish(&road::ROADS, start).map_err(str::to_string)
}

/// A pairing code for the phone app, and the QR of the app's own JSON. The
/// JSON goes no further than the QR; a code that no QR could carry is
/// withdrawn.
fn app_code(core: &Core, live: &app::Live) -> Result<PairingCode, String> {
    let now = crate::usage_runtime::epoch_ms_now();
    let mut pairing = core.pairing.lock().map_err(|error| error.to_string())?;
    let (code, expires_ms) = pairing
        .issue(now)
        .ok_or_else(|| "no random bytes".to_string())?;
    match live
        .payload(&code)
        .and_then(|text| qr_svg(&text).ok_or("qr"))
    {
        Ok(svg) => Ok(PairingCode {
            code,
            url: app::URL.to_string(),
            expires_ms,
            qr_svg: svg,
        }),
        Err(word) => {
            pairing.clear();
            Err(word.to_string())
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub(crate) async fn phone_link_status() -> Result<LinkStatus, String> {
    let _crumb = crate::crumbs::Command::enter("phone_link_status");
    blocking(|| {
        if let Some(serving) = road::ROADS.serving() {
            return Ok(tls_status(&serving));
        }
        let link = the_link()?;
        let look = link.look();
        link.remember(look);
        Ok(link.status())
    })
    .await
}

#[tauri::command]
pub(crate) async fn phone_link_enable() -> Result<LinkStatus, String> {
    let _crumb = crate::crumbs::Command::enter("phone_link_enable");
    blocking(|| {
        let link = the_link()?;
        if let Err(word) = link.bring_up(true)
            && let Ok(mut look) = link.last.lock()
        {
            look.problem = Some(word);
        }
        Ok(link.status())
    })
    .await
}

#[tauri::command]
pub(crate) async fn phone_link_disable(app: AppHandle) -> Result<LinkStatus, String> {
    let _crumb = crate::crumbs::Command::enter("phone_link_disable");
    blocking(move || {
        // Every off reaches the phone app's book as well, so nothing it
        // paired resumes at the next start, whichever road served.
        let mut unsaved = Ok(());
        let off = road::ROADS.turn_off_with(|| unsaved = app::disarm());
        // A TLS road, or a start still picking, is all this press turns off.
        if let road::Off::Stopped(waited) = off {
            if let Some(id) = waited {
                pair_closed(&app, &id);
            }
            unsaved?;
            return Ok(the_link()?.status());
        }
        // The Tailscale road goes down whatever the phone app's book said:
        // an off that could not be written down still turns off.
        let link = the_link()?;
        if let Err(word) = link.bring_down()
            && let Ok(mut look) = link.last.lock()
        {
            look.problem = Some(word);
        }
        unsaved?;
        Ok(link.status())
    })
    .await
}

#[tauri::command]
pub(crate) async fn phone_link_new_code() -> Result<PairingCode, String> {
    let _crumb = crate::crumbs::Command::enter("phone_link_new_code");
    blocking(|| {
        let active = active()?;
        if let Active::Tls(serving) = &active
            && let Some(live) = &serving.app
        {
            return app_code(&serving.core, live);
        }
        let url = active
            .status()
            .url
            .ok_or_else(|| "phone link is not on".to_string())?;
        if let Active::Tailscale(link) = &active {
            // An unpaired restart deliberately left Web Push unloaded.
            link.load_vapid(true);
        }
        let now = crate::usage_runtime::epoch_ms_now();
        let (code, expires_ms) = active
            .core()
            .pairing
            .lock()
            .map_err(|error| error.to_string())?
            .issue(now)
            .ok_or_else(|| "no random bytes".to_string())?;
        let url = format!("{url}pair#{code}");
        let qr_svg = qr_svg(&url).ok_or_else(|| "qr".to_string())?;
        Ok(PairingCode {
            code,
            url,
            expires_ms,
            qr_svg,
        })
    })
    .await
}

/// A person's change in a phone's trust — a revoke, or its answers or bot
/// approval turned on or off — written on the road the person's commands act
/// on ([`active`]), as `roads` and `link` name it, with `home` for the phone
/// app's book ([`Active::write_book`]). Answers that road. After the window's
/// close ended the phone app's road, its book takes no write, and the change
/// ends that road's trust as one its book cannot keep does
/// ([`app::Home::persist_change`]); the window's clean exit then seals that
/// book no more.
fn change_trust(
    roads: &road::Roads,
    link: impl FnOnce() -> Result<&'static Link, String>,
    home: Option<&app::Home>,
    change: impl Fn(&mut Book),
) -> Result<Active, String> {
    let active = match roads.serving_unless_app_closed() {
        Ok(Some(serving)) => Active::Tls(serving),
        Ok(None) => Active::Tailscale(link()?),
        // The Tailscale road's book holds none of the app's phones and would
        // answer the change as done, while the app's book brings them back.
        Err(road::AppClosed) => {
            if let Some(home) = home {
                home.end_trust();
            }
            return Err(app::UNSAVED.to_string());
        }
    };
    active.write_book(home, change)?;
    Ok(active)
}

#[tauri::command]
pub(crate) async fn phone_link_revoke(id: String) -> Result<LinkStatus, String> {
    let _crumb = crate::crumbs::Command::enter("phone_link_revoke");
    blocking(move || {
        let active = change_trust(&road::ROADS, the_link, app::home(), |book| {
            book.revoke(&id);
        })?;
        Ok(active.status())
    })
    .await
}

/// Re-approval names one waiting app phone and restores read-only access.
/// It accepts no permission fields. Full access needs a separate press.
#[tauri::command]
pub(crate) async fn phone_link_reapprove(id: String) -> Result<LinkStatus, String> {
    let _crumb = crate::crumbs::Command::enter("phone_link_reapprove");
    blocking(move || {
        let active = active()?;
        match &active {
            Active::Tls(serving) if serving.app.is_some() => serving.core.reapprove(&id)?,
            _ => return Err("phone_link_reapprove_unavailable".into()),
        }
        Ok(active.status())
    })
    .await
}

/// The single mobile switch is session-only. An older book may still
/// grant answers or approvals across restarts. Retire those persisted
/// rights through the same sealed write path before granting full access.
/// A refusal to write can never leave a newly privileged phone.
#[tauri::command]
pub(crate) async fn phone_link_set_device_access(
    id: String,
    access: book::Access,
    allowed: bool,
) -> Result<LinkStatus, String> {
    let _crumb = crate::crumbs::Command::enter("phone_link_set_device_access");
    blocking(move || {
        let active = active()?;
        let core = active.core();
        let migration = {
            let mut book = core.book.lock().map_err(|_| book::ACCESS_UNAVAILABLE)?;
            if allowed && core.closed() {
                return Err(book::ACCESS_UNAVAILABLE.into());
            }
            book.mobile_press(&id, access, allowed)?
        };
        if let Some(migration) = migration {
            active.write_book(app::home(), |book| migration.retire(book))?;
            let mut book = core.book.lock().map_err(|_| book::ACCESS_UNAVAILABLE)?;
            if !migration.finish(&mut book) {
                return Err(book::ACCESS_UNAVAILABLE.into());
            }
        }
        Ok(active.status())
    })
    .await
}

/// Only this PC's native folder panel can expand a phone's workspace list.
#[tauri::command]
pub(crate) async fn phone_link_choose_parent(
    app: AppHandle,
    id: String,
    clear: bool,
) -> Result<LinkStatus, String> {
    let _crumb = crate::crumbs::Command::enter("phone_link_choose_parent");
    let link = active()?;
    let grant = link
        .core()
        .book
        .lock()
        .ok()
        .and_then(|book| book.grant(&id, book::Access::Start))
        .ok_or("phone_link_access_unavailable")?;
    let parent = if clear {
        None
    } else {
        let Some(path) = crate::cmd::onboarding::choose_project(app, None).await? else {
            return Ok(active()?.status());
        };
        Some(
            workspace::canonical_folder(std::path::Path::new(&path))
                .ok_or("phone_link_folder_unavailable")?,
        )
    };
    let current = active()?;
    if !std::ptr::eq(link.core(), current.core())
        || !current
            .core()
            .book
            .lock()
            .is_ok_and(|mut book| book.change_parent(&id, &grant, parent))
    {
        return Err(book::ACCESS_UNAVAILABLE.into());
    }
    Ok(current.status())
}

#[tauri::command]
pub(crate) async fn phone_link_test_push() -> Result<TestPush, String> {
    let _crumb = crate::crumbs::Command::enter("phone_link_test_push");
    // A TLS road has no push, and its test reaches no other road's phones.
    if road::ROADS.serving().is_some() {
        return Ok(TestPush {
            sent: 0,
            gone: 0,
            failed: 0,
        });
    }
    let link = the_link()?;
    link.load_vapid(false);
    Ok(link.deliver(&Notice::test()).await)
}

/// The person turns a TLS road on: `mode` is `lan` or `relay`, `origin` the
/// `https://` address the phone opens, `bind` the one address of this
/// machine to listen on. The certificate is picked in the native panel and
/// held in memory only. `mode` `app` is the phone app's road, which brings
/// its own leaf and address and takes an empty `origin` and `bind`. A
/// refusal is one of `tls-address`, `tls-certificate`, `tls-listen`,
/// `tls-cancelled` or `tls-busy`, and nothing else of it leaves this call.
#[tauri::command]
pub(crate) async fn phone_link_enable_tls(
    app: AppHandle,
    mode: String,
    origin: String,
    bind: String,
) -> Result<LinkStatus, String> {
    let _crumb = crate::crumbs::Command::enter("phone_link_enable_tls");
    if mode == tls::APP {
        app::words_ok(&origin, &bind).map_err(str::to_string)?;
        let window: Arc<dyn Window> = Arc::new(AppWindow { app: app.clone() });
        blocking(move || app_start(window, true)).await?;
        return active().map(|active| active.status());
    }
    let start = blocking(tls_begin).await?;
    let endpoint = match tls::open(&app, &mode, &origin, &bind).await {
        Ok(endpoint) => endpoint,
        Err(code) => {
            road::ROADS.abandon(start);
            return Err(road::ui_code(&code).to_string());
        }
    };
    let mode = if mode == tls::RELAY {
        tls::RELAY
    } else {
        tls::LAN
    };
    let window: Arc<dyn Window> = Arc::new(AppWindow { app: app.clone() });
    blocking(move || {
        let link = link();
        let _turn = link.map(Link::turn);
        if link.is_some_and(tailscale_on) {
            road::ROADS.abandon(start);
            return Err(road::BUSY.to_string());
        }
        road::ROADS
            .finish(start, mode, endpoint, window)
            .map_err(str::to_string)
    })
    .await?;
    active().map(|active| active.status())
}

/// The person's answer at this PC to a phone that asks to pair on the TLS
/// road. An answer to a card that no longer waits changes nothing.
#[tauri::command]
pub(crate) async fn phone_link_confirm_pairing(id: String, allow: bool) -> Result<(), String> {
    let _crumb = crate::crumbs::Command::enter("phone_link_confirm_pairing");
    let answered = road::ROADS
        .serving()
        .is_some_and(|serving| serving.core.answer_pairing(&id, allow));
    if answered {
        Ok(())
    } else {
        Err("phone_link_pair_not_found: that pairing no longer waits".to_string())
    }
}

/// A QR code as SVG, dark modules in `currentColor` on nothing, so the pane
/// colours it with its own tokens.
fn qr_svg(text: &str) -> Option<String> {
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M).ok()?;
    Some(
        code.render::<qrcode::render::svg::Color<'_>>()
            .quiet_zone(true)
            .min_dimensions(192, 192)
            .dark_color(qrcode::render::svg::Color("currentColor"))
            .light_color(qrcode::render::svg::Color("transparent"))
            .build(),
    )
}

#[cfg(test)]
mod tests {
    use super::book::Book;
    use super::server::Core;
    use super::tailscale::{self, Cli, ServeConfig, Tailnet};
    use std::sync::Mutex;

    const HOST: &str = "host.example.test";

    #[test]
    fn push_needs_a_pair_at_boot_and_never_replaces_an_unreadable_key() {
        use zerocode_shell_state::credential_store::{
            MemorySecretStore, SecretOperation, SecretStore, SecretStoreErrorKind,
        };
        let mut book = Book {
            enabled: true,
            ..Book::default()
        };
        assert!(!super::resume_push(&book));
        book.pair("Phone", "fixture-token", "d-phone".into(), 1_000);
        assert!(super::resume_push(&book));
        book.enabled = false;
        assert!(!super::resume_push(&book));

        let memory = std::sync::Arc::new(MemorySecretStore::default());
        let secrets = super::VerifiedSecretStore::with_store(memory.clone());
        assert!(super::vapid_key(&secrets, false).is_none());
        assert!(memory.secret(super::VAPID_ACCOUNT).is_none());
        memory.write(super::VAPID_ACCOUNT, b"invalid").unwrap();
        assert!(super::vapid_key(&secrets, true).is_none());
        for kind in [
            SecretStoreErrorKind::AccessDenied,
            SecretStoreErrorKind::Unavailable,
        ] {
            memory.fail(SecretOperation::Read, kind);
            assert!(super::vapid_key(&secrets, true).is_none());
            assert_eq!(
                memory.secret(super::VAPID_ACCOUNT),
                Some(b"invalid".to_vec())
            );
        }
    }

    /// A CLI that answers from fixtures and writes down what it was told to
    /// run.
    struct Fixture {
        status: Result<Tailnet, String>,
        serve: Result<ServeConfig, String>,
        ran: Mutex<Vec<Vec<String>>>,
    }

    impl Fixture {
        fn named(serve: serde_json::Value) -> Self {
            Self {
                status: Ok(Tailnet {
                    installed: true,
                    running: true,
                    dns_name: Some(HOST.into()),
                    https_ready: true,
                    owner_login: None,
                }),
                serve: tailscale::parse_serve(&serve),
                ran: Mutex::new(Vec::new()),
            }
        }

        fn ran(&self) -> Vec<Vec<String>> {
            self.ran.lock().expect("ran").clone()
        }
    }

    impl Cli for Fixture {
        fn status(&self) -> Result<Tailnet, String> {
            self.status.clone()
        }
        fn serve(&self) -> Result<ServeConfig, String> {
            self.serve.clone()
        }
        fn run(&self, args: &[String]) -> Result<String, String> {
            self.ran.lock().expect("ran").push(args.to_vec());
            Ok(String::new())
        }
    }

    /// The window's mapping `10443 → 127.0.0.1:5000`, as Serve writes it.
    fn ours() -> serde_json::Value {
        serde_json::json!({
            "TCP": { "10443": { "HTTPS": true } },
            "Web": { "host.example.test:10443": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:5000" } } } }
        })
    }

    fn core(enabled: bool) -> Core {
        Core::new(
            None,
            Book {
                enabled,
                port: Some(5000),
                https_port: Some(10443),
                ..Book::default()
            },
        )
    }

    fn pair(core: &Core) -> (Option<u16>, Option<u16>) {
        super::pair_of(&super::book_of(core))
    }

    /// The re-check's blocking scene: 「끄기」 pressed while Tailscale's status
    /// cannot be read. The mapping cannot be taken down, so the book keeps
    /// naming it — off, but still the window's to take down.
    #[test]
    fn turning_off_with_tailscale_unread_keeps_the_mapping_named() {
        let core = core(true);
        let mut unread = Fixture::named(ours());
        unread.status = Err("tailscale did not answer in time".into());
        assert!(super::turn_off(&core, Some(&unread), Some(5000)).is_err());
        assert!(!super::book_of(&core).enabled);
        assert_eq!(pair(&core), (Some(10443), Some(5000)));
        assert!(unread.ran().is_empty());

        let mut nameless = Fixture::named(ours());
        nameless.status = Ok(Tailnet::unread());
        assert!(super::turn_off(&core, Some(&nameless), Some(5000)).is_err());
        assert_eq!(
            pair(&core),
            (Some(10443), Some(5000)),
            "no name, no take-down"
        );

        let mut unserved = Fixture::named(ours());
        unserved.serve = Err("tailscale: serve status failed".into());
        assert!(super::turn_off(&core, Some(&unserved), Some(5000)).is_err());
        assert!(super::turn_off(&core, None, Some(5000)).is_err(), "no CLI");
        assert_eq!(pair(&core), (Some(10443), Some(5000)));

        let read = Fixture::named(ours());
        assert!(super::turn_off(&core, Some(&read), Some(5000)).is_ok());
        assert_eq!(read.ran(), [tailscale::serve_off_args(10443)]);
        assert_eq!(pair(&core), (None, None), "gone, then forgotten");
    }

    /// The book is off but still names a mapping: the next start takes it
    /// down without a listener, then forgets it.
    #[test]
    fn a_start_with_the_link_off_takes_the_named_mapping_down() {
        let core = core(false);
        let mut unread = Fixture::named(ours());
        unread.status = Err("tailscale did not answer in time".into());
        assert!(matches!(
            super::sweep_off(&core, Some(&unread), None),
            Some(Err(_))
        ));
        assert_eq!(
            pair(&core),
            (Some(10443), Some(5000)),
            "kept for the next start"
        );

        let read = Fixture::named(ours());
        assert_eq!(super::sweep_off(&core, Some(&read), None), Some(Ok(())));
        assert_eq!(read.ran(), [tailscale::serve_off_args(10443)]);
        assert_eq!(pair(&core), (None, None));
        assert_eq!(
            super::sweep_off(&core, Some(&read), None),
            None,
            "nothing named now"
        );

        let on = self::core(true);
        assert_eq!(
            super::sweep_off(&on, Some(&read), None),
            None,
            "an on link is the start's"
        );
        assert_eq!(pair(&on), (Some(10443), Some(5000)));
    }

    /// A mapping somebody else moved off the window's port is not the
    /// window's: the start forgets the pair and touches nothing.
    #[test]
    fn a_start_with_the_link_off_leaves_a_mapping_it_did_not_make() {
        let core = core(false);
        let moved = Fixture::named(serde_json::json!({
            "TCP": { "10443": { "HTTPS": true } },
            "Web": { "host.example.test:10443": { "Handlers": { "/": { "Proxy": "http://127.0.0.1:7777" } } } }
        }));
        assert_eq!(super::sweep_off(&core, Some(&moved), None), Some(Ok(())));
        assert!(moved.ran().is_empty());
        assert_eq!(pair(&core), (None, None));
    }

    /// What a start does is read from the book alone: on brings the link
    /// up, off with a mapping named takes that mapping down.
    #[test]
    fn a_start_reads_what_to_do_from_the_book() {
        use super::{Start, start_of};
        assert_eq!(start_of(&Book::default()), Start::Nothing);
        let on = Book {
            enabled: true,
            ..Book::default()
        };
        assert_eq!(start_of(&on), Start::BringUp);
        let named = Book {
            https_port: Some(10443),
            port: Some(5000),
            ..Book::default()
        };
        assert_eq!(start_of(&named), Start::Sweep);
    }

    /// A stand-in for the accept loop.
    struct Task(std::sync::Arc<std::sync::atomic::AtomicBool>);

    impl super::Stop for Task {
        fn stop(self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn free(port: u16) -> bool {
        std::net::TcpListener::bind((tailscale::LOOPBACK, port)).is_ok()
    }

    /// The delta check's blocking scene: two minute looks in a row cannot
    /// read Tailscale while the window's mapping may stand. The listener
    /// stops accepting, and the port stays the window's — no other program
    /// can bind what the mapping points at — until the window knows the
    /// mapping is gone.
    #[test]
    fn two_missed_looks_stop_accepting_and_keep_the_port() {
        let socket = std::net::TcpListener::bind((tailscale::LOOPBACK, 0)).expect("bind");
        let port = socket.local_addr().expect("address").port();
        let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut seat = super::Seat::new(None);
        seat.serve(port, Task(std::sync::Arc::clone(&stopped)), socket);
        let mut missed = 0;
        assert!(!super::missed_look(&mut missed), "one miss is a hiccup");
        assert!(super::missed_look(&mut missed), "two stop the listener");
        seat.pause();
        assert!(
            stopped.load(std::sync::atomic::Ordering::SeqCst),
            "nothing is accepted"
        );
        assert_eq!(seat.serving_port(), None);
        assert_eq!(seat.port(), Some(port), "the port is still the window's");
        assert!(!free(port), "no other program can take it");
        // A look that reads again serves the same port.
        let again = seat.take_held().expect("held");
        assert_eq!(again.local_addr().expect("address").port(), port);
        seat.hold(again);
        assert!(!free(port));
        // Turned off with the mapping known gone: the port goes.
        seat.release();
        assert_eq!(seat.port(), None);
        assert!(free(port), "let go once the mapping is gone");
    }

    const OWNER: &str = "owner@example.test";
    const NOW: i64 = 1_000;
    const BEARER: &str = "Bearer fixture-phone-token";
    /// The writes a phone makes that an off refuses: an answer, a bot
    /// approval and work for an agent.
    const WRITES: [(&str, &str); 3] = [
        (
            "/api/panes/answer",
            r#"{"paneId":"term-3","questionId":"0123456789abcdef","selections":[{"indices":[0],"other":""}]}"#,
        ),
        (
            "/api/bots/approvals/resolve",
            r#"{"approvalId":"approval-1","decision":"allow_once"}"#,
        ),
        ("/api/cu/instruct", "{}"),
    ];

    /// A request from the tailnet, as Serve hands it over.
    fn phone(
        method: &str,
        path: &str,
        extra: &[(&str, &str)],
        body: &str,
    ) -> super::server::Request {
        let mut headers = vec![
            ("host".to_string(), format!("{HOST}:8443")),
            ("content-type".to_string(), "application/json".to_string()),
        ];
        headers.extend(
            extra
                .iter()
                .map(|(name, value)| ((*name).to_string(), (*value).to_string())),
        );
        super::server::Request {
            method: method.into(),
            path: path.into(),
            headers,
            body: body.as_bytes().to_vec(),
        }
    }

    /// The Tailscale road's core with its mapping named, one paired phone
    /// allowed to answer, approve a bot once and send work, and a code
    /// standing.
    fn paired_core() -> Core {
        let core = core(true);
        *core.hosts.lock().expect("hosts") = super::server::Hosts {
            dns_name: Some(HOST.into()),
            listener_port: 5000,
        };
        *core.owner.lock().expect("owner") = Some(OWNER.into());
        {
            let mut book = core.book.lock().expect("book");
            book.pair("Fixture phone", "fixture-phone-token", "d-1".into(), NOW);
            assert!(book.set_can_answer("d-1", true));
            assert!(book.set_can_approve_bots("d-1", true));
            assert!(book.set_can_instruct("d-1", true));
        }
        core.pairing
            .lock()
            .expect("pairing")
            .issue_exact("ABCD2345", NOW);
        core
    }

    /// A seat serving a fresh loopback port on a stand-in accept loop: the
    /// seat, its port, and whether the loop was told to stop.
    fn serving_seat() -> (
        Mutex<super::Seat<Task>>,
        u16,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        let socket = std::net::TcpListener::bind((tailscale::LOOPBACK, 0)).expect("bind");
        let port = socket.local_addr().expect("address").port();
        let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut seat = super::Seat::new(None);
        seat.serve(port, Task(std::sync::Arc::clone(&stopped)), socket);
        (Mutex::new(seat), port, stopped)
    }

    /// The window as the listener reads it, with no panes. It counts the
    /// answers and bot approvals that reach it; one that `closes` a core
    /// closes that road when a handler asks about a real device — after the
    /// request passed the road's door, before it reaches the window.
    struct Quiet<'a> {
        reached: std::sync::atomic::AtomicUsize,
        closes: Option<&'a Core>,
    }

    impl super::server::Window for Quiet<'_> {
        fn now_ms(&self) -> i64 {
            NOW
        }
        fn status(&self) -> super::server::StatusView {
            super::server::StatusView {
                version: "9.9.9".into(),
                name: "Fixture".into(),
            }
        }
        fn panes(&self) -> Vec<super::server::PaneView> {
            Vec::new()
        }
        fn answer_question(
            &self,
            _pane_id: &str,
            _question_id: &str,
            _selections: Vec<zerocode_core::ask::AskSelection>,
        ) -> super::server::AnswerOutcome {
            self.reached
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            super::server::AnswerOutcome::Answered
        }
        fn resolve_bot_approval(
            &self,
            _approval_id: &str,
            _decision: &str,
        ) -> Result<crate::bots_runtime::BotApproval, String> {
            self.reached
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err("approval not found".to_string())
        }
        fn real_device_in_use(&self) -> bool {
            if let Some(core) = self.closes {
                core.close();
            }
            false
        }
    }

    fn quiet() -> Quiet<'static> {
        Quiet {
            reached: std::sync::atomic::AtomicUsize::new(0),
            closes: None,
        }
    }

    /// A CLI slow to answer: before its first answer, `meanwhile` sees what
    /// a phone meets while the person waits on it.
    struct Slow<'a> {
        fixture: Fixture,
        meanwhile: &'a dyn Fn(),
        answered: std::cell::Cell<bool>,
    }

    impl Slow<'_> {
        fn first(&self) {
            if !self.answered.replace(true) {
                (self.meanwhile)();
            }
        }
    }

    impl Cli for Slow<'_> {
        fn status(&self) -> Result<Tailnet, String> {
            self.first();
            self.fixture.status()
        }
        fn serve(&self) -> Result<ServeConfig, String> {
            self.first();
            self.fixture.serve()
        }
        fn run(&self, args: &[String]) -> Result<String, String> {
            self.first();
            self.fixture.run(args)
        }
    }

    /// 「끄기」 on the Tailscale road while the CLI is slow to answer: before
    /// the CLI is asked anything, no phone's request — new, or taken before
    /// the press — answers, approves, sends work or pairs; the code and the
    /// grant to send work are gone; nothing is accepted and the port is still
    /// held. The paired phone and its kept grants stay in the book.
    #[test]
    fn turning_off_shuts_every_phone_out_before_the_cli_is_asked() {
        use std::sync::atomic::Ordering::SeqCst;

        let core = paired_core();
        let window = quiet();
        let (seat, port, stopped) = serving_seat();
        let taken = core.era();
        let asked = std::cell::Cell::new(false);
        let meanwhile = || {
            asked.set(true);
            for (path, body) in WRITES {
                let write = phone("POST", path, &[("authorization", BEARER)], body);
                assert_eq!(
                    core.handle(&window, &write).status,
                    503,
                    "{path}, pressed while the CLI is asked"
                );
                assert_eq!(
                    core.handle_in(taken, &window, &write).status,
                    503,
                    "{path}, taken before the press"
                );
            }
            let late = phone(
                "POST",
                "/api/pair",
                &[("tailscale-user-login", OWNER)],
                r#"{"code":"ABCD2345","name":"Late phone"}"#,
            );
            assert_eq!(core.handle(&window, &late).status, 503, "a pairing");
            assert_eq!(
                core.pairing.lock().expect("pairing").standing_until(NOW),
                None,
                "the code"
            );
            let book = core.book.lock().expect("book");
            assert_eq!(book.instruct_grant("d-1"), None, "the grant to send work");
            assert_eq!(book.devices.len(), 1, "the paired phone");
            assert!(
                book.can_answer("d-1") && book.can_approve_bots("d-1"),
                "its kept grants"
            );
            drop(book);
            assert!(stopped.load(SeqCst), "the listener still accepts");
            let held = seat.lock().expect("seat");
            assert_eq!(held.serving_port(), None);
            assert_eq!(held.port(), Some(port), "the port is still the window's");
        };
        let slow = Slow {
            fixture: Fixture::named(ours()),
            meanwhile: &meanwhile,
            answered: std::cell::Cell::new(false),
        };
        assert_eq!(super::turn_road_off(&core, &seat, Some(&slow)), Ok(()));
        assert!(asked.get(), "the CLI was never asked");
        assert_eq!(slow.fixture.ran(), [tailscale::serve_off_args(10443)]);
        assert_eq!(window.reached.load(SeqCst), 0);
        assert_eq!(pair(&core), (None, None), "gone, then forgotten");
        assert_eq!(seat.lock().expect("seat").port(), None);
        assert!(free(port), "let go once the mapping is gone");
        assert_eq!(super::book_of(&core).devices.len(), 1);
    }

    /// An off whose mapping could not be taken down keeps the port, and the
    /// turn-on after it opens the road again: the paired phone's token and
    /// kept grants work as before, the grant to send work is asked again,
    /// only the owner's login pairs, and nothing taken before the off comes
    /// back to life.
    #[test]
    fn a_turn_on_after_an_off_takes_the_book_again_and_nothing_from_before() {
        use std::sync::atomic::Ordering::SeqCst;

        let core = paired_core();
        let window = quiet();
        let (seat, port, _) = serving_seat();
        let taken = core.era();
        let mut unread = Fixture::named(ours());
        unread.status = Err("tailscale did not answer in time".into());
        assert!(super::turn_road_off(&core, &seat, Some(&unread)).is_err());
        assert_eq!(
            seat.lock().expect("seat").port(),
            Some(port),
            "the port is still the window's"
        );
        assert!(!free(port), "no other program can take it");
        assert_eq!(
            pair(&core),
            (Some(10443), Some(5000)),
            "kept for the next start"
        );

        core.reopen();
        for (path, body) in WRITES {
            let write = phone("POST", path, &[("authorization", BEARER)], body);
            assert_eq!(
                core.handle_in(taken, &window, &write).status,
                503,
                "{path}, taken before the off"
            );
        }
        assert_eq!(window.reached.load(SeqCst), 0);
        let status = phone("GET", "/api/status", &[("authorization", BEARER)], "");
        assert_eq!(
            core.handle(&window, &status).status,
            200,
            "the phone's token"
        );
        let (path, body) = WRITES[0];
        let answer = phone("POST", path, &[("authorization", BEARER)], body);
        assert_eq!(core.handle(&window, &answer).status, 200, "its kept grant");
        assert_eq!(window.reached.load(SeqCst), 1);
        assert_eq!(
            core.book.lock().expect("book").instruct_grant("d-1"),
            None,
            "the grant to send work is asked again"
        );

        core.pairing
            .lock()
            .expect("pairing")
            .issue_exact("WXYZ6789", NOW);
        let ask = r#"{"code":"WXYZ6789","name":"Second phone"}"#;
        let stranger = phone(
            "POST",
            "/api/pair",
            &[("tailscale-user-login", "someone@example.test")],
            ask,
        );
        assert_eq!(core.handle(&window, &stranger).status, 403, "another login");
        let owner = phone("POST", "/api/pair", &[("tailscale-user-login", OWNER)], ask);
        assert_eq!(
            core.handle(&window, &owner).status,
            200,
            "the owner's login"
        );
        assert_eq!(core.book.lock().expect("book").devices.len(), 2);
    }

    /// An answer or a bot approval that passed the road's door before the
    /// road closed reaches nothing; the same on a road left open does.
    #[test]
    fn an_answer_or_approval_in_hand_when_the_road_closes_reaches_nothing() {
        use std::sync::atomic::Ordering::SeqCst;

        let core = paired_core();
        let closing = Quiet {
            reached: std::sync::atomic::AtomicUsize::new(0),
            closes: Some(&core),
        };
        for &(path, body) in &WRITES[..2] {
            let write = phone("POST", path, &[("authorization", BEARER)], body);
            assert_eq!(core.handle(&closing, &write).status, 503, "{path}");
            core.reopen();
        }
        assert_eq!(closing.reached.load(SeqCst), 0);
        let open = quiet();
        let statuses: Vec<u16> = WRITES[..2]
            .iter()
            .map(|&(path, body)| {
                let write = phone("POST", path, &[("authorization", BEARER)], body);
                core.handle(&open, &write).status
            })
            .collect();
        assert_eq!(statuses, [200, 404]);
        assert_eq!(open.reached.load(SeqCst), 2);
    }

    /// The person's revoke, or a phone's answers or bot approval turned on or
    /// off, on the Tailscale road while its book cannot be written: the
    /// change answers `phone_link_book_unsaved:`, never done, and names no
    /// path. What it took away stays taken while the window runs — the book
    /// on disk, which a restart reads, still holds it — and what it gave is
    /// taken back. The other phones, the grant to send work that lives in
    /// memory alone and the Serve mapping stay as they were, and the next
    /// change the disk takes writes the whole book. The Tailscale road's
    /// `Active` holds the window's link, which no test can make, so the
    /// changes go through the same `Active::write_book` on a road whose book
    /// is written down and serves no phone app, as the Tailscale road's is.
    #[test]
    fn a_trust_change_the_tailscale_book_cannot_keep_answers_unsaved() {
        fn ids(book: &Book) -> Vec<String> {
            book.devices
                .iter()
                .map(|device| device.id.clone())
                .collect()
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let path = super::book::book_path(dir.path());
        let mut held = Book {
            enabled: true,
            port: Some(5000),
            https_port: Some(10443),
            ..Book::default()
        };
        for (id, answers, approves) in [
            ("d-1", true, true),
            ("d-2", true, false),
            ("d-3", false, false),
            ("d-4", true, true),
        ] {
            held.pair(
                "Fixture phone",
                &format!("fixture-token-{id}"),
                id.into(),
                NOW,
            );
            assert!(held.set_can_answer(id, answers));
            assert!(held.set_can_approve_bots(id, approves));
        }
        super::book::save(&path, &held).expect("a book");
        let core = std::sync::Arc::new(Core::new(Some(path.clone()), held.clone()));
        assert!(
            core.book
                .lock()
                .expect("book")
                .set_can_instruct("d-1", true)
        );
        let road = super::Active::Tls(super::road::Serving {
            mode: "tailscale",
            origin: format!("https://{HOST}:10443"),
            core: std::sync::Arc::clone(&core),
            app: None,
        });

        // Its staging file cannot be cleared: every write fails, and the
        // book on disk stays as it was.
        let staging = path.with_extension("json.tmp");
        std::fs::create_dir(&staging).expect("a blocking dir");
        let shown = dir.path().display().to_string();
        let unsaved = |what: &str, outcome: Result<(), String>| {
            let Err(error) = outcome else {
                panic!("{what} the book could not keep answered as done");
            };
            assert!(
                error.starts_with("phone_link_book_unsaved:"),
                "{what}: {error}"
            );
            assert!(
                !error.contains(&shown) && !error.contains(super::book::BOOK_FILE),
                "{what} named the book: {error}"
            );
        };
        unsaved(
            "a revoke",
            road.write_book(None, |book| {
                book.revoke("d-4");
            }),
        );
        assert_eq!(
            ids(&core.book.lock().expect("book")),
            ["d-1", "d-2", "d-3"],
            "a revoke came undone in this run"
        );
        unsaved(
            "bot approval given",
            road.write_book(None, |book| book.set_grants("d-2", true, Some(true))),
        );
        {
            let book = core.book.lock().expect("book");
            assert!(
                book.can_answer("d-2"),
                "a bot approval the book could not keep took answers away"
            );
            assert!(
                !book.can_approve_bots("d-2"),
                "bot approval the book could not keep was given"
            );
        }
        unsaved(
            "answers given",
            road.write_book(None, |book| book.set_grants("d-3", true, None)),
        );
        assert!(
            !core.book.lock().expect("book").can_answer("d-3"),
            "answers the book could not keep were given"
        );
        unsaved(
            "a phone made read-only",
            road.write_book(None, |book| book.set_grants("d-2", false, None)),
        );
        {
            let book = core.book.lock().expect("book");
            assert!(
                !book.can_answer("d-2") && !book.can_approve_bots("d-2"),
                "a phone made read-only answers again in this run"
            );
            assert!(
                book.can_answer("d-1") && book.can_approve_bots("d-1"),
                "another phone's grants changed"
            );
            assert!(book.can_instruct("d-1"), "the grant to send work went");
            assert_eq!(
                (book.enabled, book.port, book.https_port),
                (true, Some(5000), Some(10443)),
                "the Serve mapping changed"
            );
        }
        assert_eq!(
            super::book::load(&path),
            held,
            "a book that could not be written changed on disk"
        );

        // The staging file clears: the next change is written, and with it
        // the whole book this run holds.
        std::fs::remove_dir(&staging).expect("the blocking dir");
        assert_eq!(
            road.write_book(None, |book| book.set_grants("d-3", true, None)),
            Ok(()),
            "a change the book kept"
        );
        let read = super::book::load(&path);
        assert_eq!(
            ids(&read),
            ["d-1", "d-2", "d-3"],
            "the revoke was not written"
        );
        assert!(read.can_answer("d-3") && !read.can_approve_bots("d-3"));
        assert!(!read.can_answer("d-2") && !read.can_approve_bots("d-2"));
        assert!(read.can_answer("d-1") && read.can_approve_bots("d-1"));
        assert!(
            !read.can_instruct("d-1"),
            "the grant to send work was written down"
        );
        assert!(core.book.lock().expect("book").can_instruct("d-1"));
        assert_eq!(
            (read.enabled, read.port, read.https_port),
            (true, Some(5000), Some(10443)),
            "the Serve mapping was not written"
        );

        // A road whose book lives in memory alone writes nothing and answers
        // done, as before.
        let memory = super::Active::Tls(super::road::Serving {
            mode: super::tls::LAN,
            origin: "https://192.0.2.10:8443".into(),
            core: std::sync::Arc::new(Core::new(None, held)),
            app: None,
        });
        assert_eq!(
            memory.write_book(None, |book| {
                book.revoke("d-4");
            }),
            Ok(())
        );
        assert_eq!(
            ids(&memory.core().book.lock().expect("book")),
            ["d-1", "d-2", "d-3"]
        );
    }

    /// What queued at a held port while nothing accepted there is closed
    /// unread, and nothing of it is left for the turn-on to serve.
    #[test]
    fn a_held_port_closes_what_queued_there_unread() {
        use std::io::Read as _;

        let socket = std::net::TcpListener::bind((tailscale::LOOPBACK, 0)).expect("bind");
        socket.set_nonblocking(true).expect("non-blocking");
        let port = socket.local_addr().expect("address").port();
        let mut queued =
            std::net::TcpStream::connect((tailscale::LOOPBACK, port)).expect("connect");
        queued
            .set_read_timeout(Some(std::time::Duration::from_millis(50)))
            .expect("read timeout");
        // The connection reaches the listen queue a moment after its connect
        // returns; each round drains again until it is seen to end.
        let ended = (0..100).any(|_| {
            super::drop_queued(&socket);
            let mut byte = [0_u8; 1];
            match queued.read(&mut byte) {
                Ok(read) => read == 0,
                Err(error) => error.kind() == std::io::ErrorKind::ConnectionReset,
            }
        });
        assert!(ended, "a connection queued while the road was off was kept");
        assert!(socket.accept().is_err(), "something is left in the queue");
    }

    /// A phone hears "accepted" only for words the prompt door typed with
    /// their Enter, however late within the wait it says so; "refused" for
    /// words it wrote nothing of; and "unknown" for words it wrote without
    /// their Enter, or when it says nothing in time, or can no longer say.
    #[test]
    fn a_phone_hears_accepted_only_for_words_the_door_delivered() {
        use super::server::InstructOutcome;
        use std::sync::mpsc::sync_channel;
        use std::time::Duration;
        use zerocode_pty::DeliveryOutcome;
        use zerocode_pty::ready::Refusal;

        let settled = |outcome: DeliveryOutcome| {
            let (done, waiting) = sync_channel(1);
            done.send(outcome).expect("sent");
            super::heard_within(&waiting, Duration::from_millis(10))
        };
        assert_eq!(
            settled(DeliveryOutcome::Delivered),
            InstructOutcome::Accepted
        );
        assert_eq!(settled(DeliveryOutcome::TimedOut), InstructOutcome::Refused);
        for why in Refusal::ALL {
            assert_eq!(
                settled(DeliveryOutcome::Refused(why)),
                InstructOutcome::Refused,
                "{why:?}"
            );
            assert_eq!(
                settled(DeliveryOutcome::Unsubmitted(why)),
                InstructOutcome::Unknown,
                "{why:?}"
            );
        }

        let (done, waiting) = sync_channel(1);
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            done.send(DeliveryOutcome::Delivered).is_ok()
        });
        assert_eq!(
            super::heard_within(&waiting, Duration::from_secs(5)),
            InstructOutcome::Accepted,
            "a delivery that answers late, within the wait"
        );
        assert!(late.join().expect("joined"));

        let (done, waiting) = sync_channel::<DeliveryOutcome>(1);
        assert_eq!(
            super::heard_within(&waiting, Duration::from_millis(20)),
            InstructOutcome::Unknown,
            "a delivery still under way when the wait ends"
        );
        drop(done);
        assert_eq!(
            super::heard_within(&waiting, Duration::from_secs(5)),
            InstructOutcome::Unknown,
            "a delivery that can no longer answer"
        );
    }

    #[test]
    fn a_qr_code_draws_in_the_panes_own_colour() {
        let svg = super::qr_svg("https://host.example.test:8443/pair#ABCD2345").expect("fits");
        assert!(svg.starts_with("<?xml") || svg.starts_with("<svg"));
        assert!(svg.contains("currentColor"));
        assert!(!svg.contains("#000"));
    }

    #[test]
    fn random_bytes_are_not_all_zero() {
        let bytes = super::random_bytes::<32>().expect("os random");
        assert!(bytes.iter().any(|byte| *byte != 0));
    }

    /// A paired phone may be the real device an agent drives: for a while
    /// after its last verb, no phone answers, approves or sends work.
    #[test]
    fn a_real_device_driven_a_moment_ago_keeps_the_phones_from_writing() {
        use super::{REAL_DEVICE_QUIET_MS, driven_lately};
        assert!(!driven_lately(0, 1_000), "never driven");
        assert!(driven_lately(1_000, 1_000));
        assert!(driven_lately(1_000, 1_000 + REAL_DEVICE_QUIET_MS - 1));
        assert!(!driven_lately(1_000, 1_000 + REAL_DEVICE_QUIET_MS));
        assert!(driven_lately(5_000, 1_000), "a clock that went back");
    }

    /// The real road on the machine that runs it, by hand only: this
    /// machine's Tailscale maps one HTTPS port to a real loopback listener
    /// with the window's own router behind it, a request through the tailnet
    /// name is answered, the API is 401 without a token and 200 with one,
    /// and turning off leaves Serve exactly as it was found. Names are
    /// printed masked.
    ///
    /// `ZEROCODE_PHONE_LINK_LIVE=1 cargo test -p zerocode-shell --bin
    /// zerocode-shell live_tailscale -- --ignored --nocapture`
    #[test]
    #[ignore = "drives this machine's real Tailscale Serve; run by hand"]
    fn live_tailscale_round_trip() {
        use super::server::{Core, PaneView, StatusView, Window};
        use super::{book, tailscale};
        use std::sync::Arc;

        struct Fixture;
        impl Window for Fixture {
            fn now_ms(&self) -> i64 {
                crate::usage_runtime::epoch_ms_now()
            }
            fn status(&self) -> StatusView {
                StatusView {
                    version: "live".into(),
                    name: "fixture".into(),
                }
            }
            fn panes(&self) -> Vec<PaneView> {
                Vec::new()
            }
        }

        /// Puts Serve back the way it was found, whatever the test did.
        struct Off(tailscale::Installed, u16);
        impl Drop for Off {
            fn drop(&mut self) {
                let _ = self.0.run(&tailscale::serve_off_args(self.1));
            }
        }

        if std::env::var_os("ZEROCODE_PHONE_LINK_LIVE").is_none() {
            return;
        }
        let cli = tailscale::Installed::find().expect("a Tailscale CLI");
        let tailnet = cli.status().expect("tailscale status");
        assert!(tailnet.running && tailnet.https_ready, "tailnet not ready");
        let name = tailnet.dns_name.clone().expect("a MagicDNS name");
        // This machine's resolver need not answer for its own MagicDNS name
        // (11-12: `getaddrinfo` said no such name while 100.100.100.100
        // answered it), so the requests go to its tailnet address under that
        // name — TLS and Host still carry the name, as a phone's do.
        let own = cli
            .run(&["status".into(), "--json".into()])
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .and_then(|json| {
                json["Self"]["TailscaleIPs"].as_array().and_then(|ips| {
                    ips.iter()
                        .filter_map(|ip| ip.as_str()?.parse::<std::net::IpAddr>().ok())
                        .find(std::net::IpAddr::is_ipv4)
                })
            })
            .expect("this machine's tailnet address");
        let before = cli.serve().expect("serve status");

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind((tailscale::LOOPBACK, 0)))
            .expect("loopback bind");
        let port = listener.local_addr().expect("addr").port();
        let core = Arc::new(Core::new(None, book::Book::default()));
        core.hosts.lock().unwrap().dns_name = Some(name.clone());
        core.hosts.lock().unwrap().listener_port = port;
        core.owner.lock().unwrap().clone_from(&tailnet.owner_login);
        let window: Arc<dyn Window> = Arc::new(Fixture);
        {
            let core = Arc::clone(&core);
            runtime.spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let core = Arc::clone(&core);
                    let window = Arc::clone(&window);
                    tokio::spawn(super::server::serve_seat(stream, core, window));
                }
            });
        }

        let pressed = tailscale::decide(&tailscale::Facts {
            config: &before,
            dns_name: &name,
            remembered: (None, None),
            listener: port,
            hook: crate::hooks::bridge().map(|bridge| bridge.port),
            asked: true,
        });
        assert!(pressed.remove.is_empty(), "nothing of ours stood before");
        let tailscale::Then::Serve { https, map: true } = pressed.then else {
            panic!("no free phone port: {pressed:?}");
        };
        cli.run(&tailscale::serve_on_args(https, port))
            .expect("serve on");
        let off = Off(
            tailscale::Installed::find().expect("a Tailscale CLI"),
            https,
        );
        let mapped = cli.serve().expect("serve status");
        assert_eq!(
            tailscale::reach_of(&mapped, &name, port),
            tailscale::Reach::Ours(https),
            "the mapping is ours and tailnet-only"
        );
        println!("on: https://<ts.net 이름>:{https}/ -> 127.0.0.1:<port>");

        let base = format!("https://{name}:{https}");
        let code = core
            .pairing
            .lock()
            .unwrap()
            .issue(crate::usage_runtime::epoch_ms_now())
            .expect("a code")
            .0;
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .resolve(&name, std::net::SocketAddr::new(own, https))
            .build()
            .expect("client");
        let (shell, no_token, paired, with_token) = runtime.block_on(async {
            let shell = client.get(format!("{base}/")).send().await.expect("GET /");
            let no_token = client
                .get(format!("{base}/api/panes"))
                .send()
                .await
                .expect("GET /api/panes");
            let paired = client
                .post(format!("{base}/api/pair"))
                .header("Content-Type", "application/json")
                .body(format!(r#"{{"code":"{code}","name":"live test"}}"#))
                .send()
                .await
                .expect("POST /api/pair");
            let paired_status = paired.status().as_u16();
            let token = paired
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|body| body["token"].as_str().map(str::to_string))
                .unwrap_or_default();
            let with_token = client
                .get(format!("{base}/api/panes"))
                .bearer_auth(&token)
                .send()
                .await
                .expect("GET /api/panes with token");
            (
                shell.status().as_u16(),
                no_token.status().as_u16(),
                paired_status,
                with_token.status().as_u16(),
            )
        });
        println!("GET / = {shell}");
        println!("GET /api/panes without token = {no_token}");
        println!("POST /api/pair (owner login from Serve) = {paired}");
        println!("GET /api/panes with token = {with_token}");

        drop(off);
        let after = cli.serve().expect("serve status");
        println!(
            "off: phone mapping stands = {}; Serve as found = {}",
            tailscale::ours_stands(&after, &name, https, port),
            after == before
        );
        assert_eq!((shell, no_token, paired, with_token), (200, 401, 200, 200));
        assert_eq!(after, before, "Serve is exactly as it was found");
        runtime.shutdown_background();
    }

    #[test]
    fn screen_scraped_numbered_menu_has_no_question_and_is_refused_on_answer() {
        use super::server::{AnswerOutcome, Hosts, PaneView, Request, StatusView, Window};
        use super::view;
        use zerocode_core::ask::{AskOption, AskPrompt, AskQuestion, AskSelection};

        let prompt = AskPrompt {
            questions: vec![AskQuestion {
                question: "Allow tool execution?".into(),
                header: None,
                multi_select: false,
                options: vec![
                    AskOption {
                        label: "1. Yes".into(),
                        description: None,
                    },
                    AskOption {
                        label: "2. No".into(),
                        description: None,
                    },
                ],
            }],
        };

        let make_agent = |term: u32, ask_from_hook: bool, state_started_at: i64| {
            crate::window_runtime::PaneAgent {
                term,
                agent: "codex",
                state: "needs-attention".to_string(),
                ledger: String::new(),
                hearing: "heard",
                hearing_at: 100,
                at: state_started_at,
                state_started_at,
                resumable: false,
                parent: None,
                you: None,
                said: None,
                ask: None,
                ask_prompt: Some(prompt.clone()),
                ask_from_hook,
                approval: None,
                autonomy: None,
                choice: false,
            }
        };

        let scraped = make_agent(11, false, 500);
        let scraped_view = super::project_agent(&scraped, Some("/Users/dev/repo"), None)
            .expect("waiting pane projects");
        assert!(
            scraped_view.question.is_none(),
            "screen-scraped numbered menu must expose question: None"
        );

        let forged_qid = view::question_id(11, "codex", &prompt, 500);
        let valid_sel = vec![AskSelection {
            indices: vec![0],
            other: String::new(),
        }];
        assert_eq!(
            super::validate_answer_target(Some(scraped.clone()), 11, &forged_qid, &valid_sel),
            Err(AnswerOutcome::PermissionExcluded),
            "answering a screen-scraped menu must be refused even with matching question_id"
        );

        let hook_agent = make_agent(12, true, 600);
        let hook_view = super::project_agent(&hook_agent, Some("/Users/dev/repo"), None)
            .expect("waiting pane projects");
        let hook_q = hook_view
            .question
            .as_ref()
            .expect("hook-sourced ask projects");
        assert_eq!(
            super::validate_answer_target(
                Some(hook_agent.clone()),
                12,
                &hook_q.question_id,
                &valid_sel
            ),
            Ok((prompt.clone(), "codex"))
        );

        // Identical question asked again at a newer timestamp invalidates the old id.
        let repeated_hook_agent = make_agent(12, true, 700);
        assert_eq!(
            super::validate_answer_target(
                Some(repeated_hook_agent),
                12,
                &hook_q.question_id,
                &valid_sel
            ),
            Err(AnswerOutcome::QuestionChanged)
        );

        // Full HTTP router check: GET /api/panes hides scraped menu question,
        // POST /api/panes/answer refuses it with 403.
        struct AgentWindow(Vec<crate::window_runtime::PaneAgent>);
        impl Window for AgentWindow {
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
                self.0
                    .iter()
                    .filter_map(|agent| super::project_agent(agent, Some("/Users/dev/repo"), None))
                    .collect()
            }
            fn answer_question(
                &self,
                pane_id: &str,
                question_id: &str,
                selections: Vec<AskSelection>,
            ) -> AnswerOutcome {
                let Some(term) = pane_id
                    .strip_prefix("term-")
                    .and_then(|digits| digits.parse::<u32>().ok())
                else {
                    return AnswerOutcome::NotFound;
                };
                let found = self.0.iter().find(|row| row.term == term).cloned();
                match super::validate_answer_target(found, term, question_id, &selections) {
                    Ok(_) => AnswerOutcome::Answered,
                    Err(refusal) => refusal,
                }
            }
        }

        let core = Core::new(None, Book::default());
        *core.hosts.lock().unwrap() = Hosts {
            dns_name: Some(HOST.into()),
            listener_port: 5000,
        };
        *core.owner.lock().unwrap() = Some("owner@example.test".into());
        core.pairing.lock().unwrap().issue_exact("ABCD2345", 1_000);
        let win = AgentWindow(vec![scraped, hook_agent]);
        let pair_resp = core.handle(
            &win,
            &Request {
                method: "POST".into(),
                path: "/api/pair".into(),
                headers: vec![
                    ("host".into(), "host.example.test:8443".into()),
                    ("tailscale-user-login".into(), "owner@example.test".into()),
                    ("content-type".into(), "application/json".into()),
                ],
                body: br#"{"code":"ABCD2345","name":"Phone"}"#.to_vec(),
            },
        );
        assert_eq!(pair_resp.status, 200);
        let pair_json: serde_json::Value = serde_json::from_slice(&pair_resp.body).unwrap();
        let token = pair_json["token"].as_str().unwrap();
        let device_id = pair_json["deviceId"].as_str().unwrap();
        assert!(core.book.lock().unwrap().set_can_answer(device_id, true));
        let bearer = format!("Bearer {token}");

        let panes_resp = core.handle(
            &win,
            &Request {
                method: "GET".into(),
                path: "/api/panes".into(),
                headers: vec![
                    ("host".into(), "host.example.test:8443".into()),
                    ("authorization".into(), bearer.clone()),
                ],
                body: Vec::new(),
            },
        );
        assert_eq!(panes_resp.status, 200);
        let panes_json: serde_json::Value = serde_json::from_slice(&panes_resp.body).unwrap();
        let listed = panes_json["panes"].as_array().unwrap();
        let scraped_row = listed.iter().find(|p| p["id"] == "term-11").unwrap();
        assert!(scraped_row.get("question").is_none());
        let hook_row = listed.iter().find(|p| p["id"] == "term-12").unwrap();
        assert!(hook_row.get("question").is_some());

        let answer_scraped = core.handle(
            &win,
            &Request {
                method: "POST".into(),
                path: "/api/panes/answer".into(),
                headers: vec![
                    ("host".into(), "host.example.test:8443".into()),
                    ("authorization".into(), bearer),
                    ("content-type".into(), "application/json".into()),
                ],
                body: format!(
                    r#"{{"paneId":"term-11","questionId":"{forged_qid}","selections":[{{"indices":[0],"other":""}}]}}"#
                )
                .into_bytes(),
            },
        );
        assert_eq!(answer_scraped.status, 403);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&answer_scraped.body).unwrap()["error"],
            "permission-not-allowed"
        );
    }

    /// The phone reads a pane by the board's lifecycle rules — the ledger's
    /// verdict and zo's autonomy report — and by none of the board's screen
    /// rules: an old question still asks, and a finished run stays finished.
    #[test]
    fn the_phone_reads_a_pane_by_the_ledger_and_autonomy_but_not_by_the_screen() {
        use super::server::AnswerOutcome;
        use super::view;
        use crate::window_runtime::PaneAgent;
        use zerocode_core::ask::{AskOption, AskPrompt, AskQuestion, AskSelection};
        use zerocode_core::board::{BoardCardAutonomy, BoardCardGoal};

        let prompt = AskPrompt {
            questions: vec![AskQuestion {
                question: "Which mode?".into(),
                header: None,
                multi_select: false,
                options: vec![
                    AskOption {
                        label: "Fast".into(),
                        description: None,
                    },
                    AskOption {
                        label: "Safe".into(),
                        description: None,
                    },
                ],
            }],
        };
        let goal = |phase: &str| BoardCardAutonomy {
            goal: Some(BoardCardGoal {
                phase: phase.into(),
                next_at: None,
                gates_passed: 0,
                gates_total: 1,
                action_turns: 1,
                stalled_turns: 0,
                pause_reason: None,
            }),
            ..BoardCardAutonomy::default()
        };
        let pane = |state: &str, ledger: &str, autonomy: Option<BoardCardAutonomy>| PaneAgent {
            term: 21,
            agent: "claude",
            state: state.to_string(),
            ledger: ledger.to_string(),
            hearing: "heard",
            hearing_at: 1,
            // Long before any clock the board would decay by.
            at: 1,
            state_started_at: 1,
            resumable: false,
            parent: None,
            you: None,
            said: None,
            ask: None,
            ask_prompt: Some(prompt.clone()),
            ask_from_hook: true,
            approval: None,
            autonomy,
            choice: false,
        };
        let group = |agent: &PaneAgent| {
            super::project_agent(agent, Some("/Users/dev/checkout-a"), None).map(|view| view.group)
        };
        let pick = vec![AskSelection {
            indices: vec![0],
            other: String::new(),
        }];
        let answer = |agent: &PaneAgent| {
            let since = view::waiting_since_ms(agent.state_started_at, agent.at);
            let question_id = view::question_id(agent.term, agent.agent, &prompt, since);
            super::validate_answer_target(Some(agent.clone()), agent.term, &question_id, &pick)
                .map(|_| ())
        };

        // A question nobody retired is still a question, however old.
        let asking = pane("needs-attention", "", None);
        let shown = super::project_agent(&asking, None, None).expect("a question projects");
        assert_eq!(shown.group, "attention");
        assert!(shown.question.is_some());
        assert_eq!(answer(&asking), Ok(()));
        for word in [
            "active",
            "reclaimable",
            "retained",
            "orphaned",
            "hibernating",
        ] {
            let live = pane("needs-attention", word, None);
            assert_eq!(group(&live), Some("attention"), "{word}");
            assert_eq!(answer(&live), Ok(()), "{word}");
        }

        // A retired worker's question has nobody left to hear the answer.
        for word in ["release_pending", "release_unknown", "released", "sleeping"] {
            let retired = pane("needs-attention", word, None);
            let shown = super::project_agent(&retired, None, None).expect("an ending is drawn");
            assert_eq!(shown.group, "done", "{word}");
            assert_eq!(shown.waiting, None, "{word}");
            assert!(shown.question.is_none(), "{word}");
            assert_eq!(
                answer(&retired),
                Err(AnswerOutcome::QuestionChanged),
                "{word}"
            );
            assert_eq!(group(&pane("working", word, None)), Some("done"), "{word}");
            assert_eq!(
                group(&pane("done", word, Some(goal("running")))),
                Some("done"),
                "{word}: a retired run stays where its ending is read"
            );
        }

        // A finished run stays on the phone: no one there has seen it yet.
        assert_eq!(group(&pane("done", "", None)), Some("done"));
        // A running goal keeps a finished turn at work.
        assert_eq!(
            group(&pane("done", "", Some(goal("running")))),
            Some("working")
        );
        // The phone has no idle column, so a paused goal's finished turn stays done.
        assert_eq!(group(&pane("done", "", Some(goal("paused")))), Some("done"));
        assert_eq!(group(&pane("idle", "", None)), None);
        // A pause never silences a question the agent is asking.
        let paused_asking = pane("needs-attention", "", Some(goal("paused")));
        assert_eq!(group(&paused_asking), Some("attention"));
        assert_eq!(answer(&paused_asking), Ok(()));
    }

    #[test]
    fn cu_device_compact_digest_formats_header_and_caps_at_forty() {
        let items: Vec<serde_json::Value> = (1..=55)
            .map(|i| {
                serde_json::json!({
                    "mark": i,
                    "label": format!("Button {i}"),
                    "role": "button",
                    "centerX": 195.0,
                    "centerY": 100.0,
                })
            })
            .collect();
        let digest = super::format_compact_digest(
            Some("com.example.shop"),
            "look-123",
            &items,
            (390.0, 844.0),
        );
        let lines: Vec<&str> = digest.lines().collect();
        assert_eq!(lines.len(), 1 + super::CU_DEVICE_DIGEST_MAX);
        assert_eq!(lines[0], "app: com.example.shop | look: look-123");
        assert_eq!(lines[1], "[1] Button 1 (0.50,0.12)");
        assert_eq!(lines[40], "[40] Button 40 (0.50,0.12)");

        let fallback = super::format_compact_digest(
            None,
            "look-empty",
            &[
                serde_json::json!({"mark": 1, "label": "", "role": "textfield", "centerX": 0.0, "centerY": 844.0}),
            ],
            (390.0, 844.0),
        );
        assert_eq!(
            fallback,
            "app: unknown | look: look-empty\n[1] textfield (0.00,1.00)"
        );
    }

    #[test]
    fn cu_device_batch_validation_enforces_step_count_and_verbs() {
        assert!(super::validate_batch_steps(&[]).is_err());

        let too_many: Vec<serde_json::Value> = (0..7)
            .map(|_| serde_json::json!({"action": "tap", "x": 0.5, "y": 0.5}))
            .collect();
        assert_eq!(super::validate_batch_steps(&too_many).unwrap_err().0, 400);

        let disallowed = vec![serde_json::json!({"action": "launch", "app": "Safari"})];
        assert_eq!(super::validate_batch_steps(&disallowed).unwrap_err().0, 400);

        let valid = vec![
            serde_json::json!({"action": "press", "text": "검색"}),
            serde_json::json!({"action": "type", "text": "치킨"}),
            serde_json::json!({"action": "button", "name": "enter"}),
        ];
        assert!(super::validate_batch_steps(&valid).is_ok());
    }

    #[test]
    fn cu_device_maps_provider_refusals_to_409() {
        use zerocode_core::agent_emulator::real_phone::{PHONE_LOCKED, PHONE_SECURE_FIELD};
        use zerocode_core::computer_use_protocol::{ProviderError, error_code};

        let locked = super::map_provider_error(ProviderError::new(
            PHONE_LOCKED,
            "phone_locked: unlock the phone first",
        ));
        assert_eq!(locked.0, 409);
        assert!(locked.1.contains(PHONE_LOCKED));

        let money = super::map_provider_error(ProviderError::new(
            error_code::CONFIRMATION_REQUIRED,
            "payment screen",
        ));
        assert_eq!(money.0, 409);
        assert!(money.1.contains(error_code::CONFIRMATION_REQUIRED));

        let secret =
            super::map_provider_error(ProviderError::new(PHONE_SECURE_FIELD, "password field"));
        assert_eq!(secret.0, 409);
        assert!(secret.1.contains(PHONE_SECURE_FIELD));

        let bad_arg = super::map_provider_error(ProviderError::invalid_argument("bad x"));
        assert_eq!(bad_arg.0, 400);
    }
}
