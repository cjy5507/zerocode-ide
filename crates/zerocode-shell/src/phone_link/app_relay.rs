//! The app mode's relay road. An operator runs upstream bore 0.6.0's own
//! server (`bore server`, unchanged) on a host phones can reach; this PC holds
//! one port on it, and a phone that connects to that port reaches this
//! process through it. The relay only carries bytes: TLS ends here, with the
//! same certificate, phone router and window as the direct road, so the relay
//! never sees a request, a token or a code.
//!
//! The client half speaks bore's protocol through bore's own library — the
//! server's challenge answered on the control connection and on every data
//! connection, the port asked for by number and only that one taken — with
//! one change from bore's client: a connection the relay announces is never
//! forwarded to a local port. After its TLS handshake it goes to
//! [`server::serve_connection`], with any bytes that came in with the
//! challenge first. Everything this starts lives inside [`Relay::run`], and
//! dropping that future closes the control connection and every connection
//! it carries.
//!
//! The operator gives two settings, read when the mode starts:
//! `ZEROIDE_MOBILE_RELAY` (`host:port`) and `ZEROIDE_MOBILE_RELAY_SECRET_FILE`
//! (the absolute path of a file only this user can read). The secret is never
//! an environment value, never logged and never in the app's QR. The
//! operator's runbook is `mobile/relay/README.md`.

use std::ffi::OsStr;
use std::io::Read as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Component, Path};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bore_cli::auth::Authenticator;
use bore_cli::shared::{CONTROL_PORT, ClientMessage, Delimited, NETWORK_TIMEOUT, ServerMessage};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use zeroize::Zeroizing;

use super::road::ADDRESS;
use super::server::{self, Core, Window};

/// The relay's `host:port`, as the operator who runs it names it.
const ADDRESS_VAR: &str = "ZEROIDE_MOBILE_RELAY";
/// The absolute path of the file that holds the relay's secret.
const SECRET_FILE_VAR: &str = "ZEROIDE_MOBILE_RELAY_SECRET_FILE";
/// A secret handed over as an environment value. Every program this window
/// starts inherits its environment, so such a value is refused unread.
const RAW_SECRET_VAR: &str = "ZEROIDE_MOBILE_RELAY_SECRET";

/// A secret file past this many bytes is not one line of secret.
const MAX_SECRET_FILE_BYTES: usize = 1024;
/// How long a secret is, in characters.
const SECRET_CHARS: std::ops::RangeInclusive<usize> = 32..=512;
/// How many different characters a secret has at least: one or two
/// characters over and over are not random, however long the run.
const MIN_SECRET_VARIETY: u32 = 8;
/// What a secret is written in besides ASCII letters and digits. Hex, base64,
/// base64url and base32 fit; nothing a shell or an env file reads specially
/// does.
const SECRET_PUNCTUATION: &[u8] = b"-._~+/=";
/// Top-level labels that never name a public host: special-use names, names
/// a local network answers for, and documentation names.
const NOT_PUBLIC: [&str; 15] = [
    "alt",
    "arpa",
    "corp",
    "example",
    "home",
    "internal",
    "intranet",
    "invalid",
    "lan",
    "local",
    "localdomain",
    "localhost",
    "onion",
    "private",
    "test",
];
/// How many of the relay name's addresses one dial tries.
const MAX_ADDRESSES: usize = 4;

/// How the relay road keeps time.
#[derive(Clone, Copy)]
struct Pace {
    /// How long the control connection may stay silent. bore's server sends a
    /// heartbeat at least every half second while it holds the port.
    heartbeat: Duration,
    /// The control connection's dial, challenge and port, together.
    open: Duration,
    /// A relayed connection's dial, challenge and TLS handshake, together.
    handshake: Duration,
    /// The rest after a control connection fails or ends; each one after it
    /// is twice the last, up to `last_retry`.
    first_retry: Duration,
    last_retry: Duration,
    /// A control connection that held the port this long starts the rests
    /// from `first_retry` again.
    steady: Duration,
}

const PACE: Pace = Pace {
    heartbeat: Duration::from_secs(5),
    open: Duration::from_secs(10),
    handshake: Duration::from_secs(10),
    first_retry: Duration::from_secs(1),
    last_retry: Duration::from_secs(30),
    steady: Duration::from_secs(60),
};

/// Where the relay's control port is.
enum Route {
    /// The configured name or address, resolved at each dial.
    Public(String),
    /// A relay on this machine's loopback, for the tests.
    #[cfg(test)]
    Local(SocketAddr),
}

/// The relay this PC is configured with. Clones share one state, so what
/// [`Relay::online`] reads is what the clone in [`Relay::run`] holds.
#[derive(Clone)]
pub(crate) struct Relay {
    shared: Arc<Shared>,
}

struct Shared {
    /// `host:port`, lowercase, as the app's QR names the relay.
    address: String,
    route: Route,
    /// This PC's port on the relay.
    port: u16,
    /// bore's keyed hash of the secret; the secret itself is not kept.
    auth: Authenticator,
    pace: Pace,
    /// Runs started so far; only the newest one can be online.
    runs: AtomicU64,
    /// The run whose control connection holds the port now, or zero.
    ready: AtomicU64,
}

impl Relay {
    /// The relay the operator configured for this PC: none when neither
    /// setting is given, and `tls-address` when only one is, when either is
    /// not what it must be, or when the secret itself is in the environment.
    /// Neither the secret file's path nor its contents go further than this
    /// call.
    pub(crate) fn configured() -> Result<Option<Self>, &'static str> {
        Self::from_settings(
            std::env::var_os(ADDRESS_VAR).as_deref(),
            std::env::var_os(SECRET_FILE_VAR).as_deref(),
            std::env::var_os(RAW_SECRET_VAR).is_some_and(|value| !value.is_empty()),
        )
    }

    fn from_settings(
        address: Option<&OsStr>,
        secret_file: Option<&OsStr>,
        raw_secret: bool,
    ) -> Result<Option<Self>, &'static str> {
        if raw_secret {
            return Err(ADDRESS);
        }
        let address = address.filter(|value| !value.is_empty());
        let secret_file = secret_file.filter(|value| !value.is_empty());
        let (address, secret_file) = match (address, secret_file) {
            (None, None) => return Ok(None),
            (Some(address), Some(secret_file)) => (address, secret_file),
            _ => return Err(ADDRESS),
        };
        let (host, port) = address.to_str().and_then(parse_address).ok_or(ADDRESS)?;
        let auth = read_secret(Path::new(secret_file)).ok_or(ADDRESS)?;
        Ok(Some(Self::new(
            format!("{host}:{port}"),
            Route::Public(host),
            port,
            auth,
            PACE,
        )))
    }

    fn new(address: String, route: Route, port: u16, auth: Authenticator, pace: Pace) -> Self {
        Self {
            shared: Arc::new(Shared {
                address,
                route,
                port,
                auth,
                pace,
                runs: AtomicU64::new(0),
                ready: AtomicU64::new(0),
            }),
        }
    }

    /// `host:port`, as the app's QR names the relay.
    pub(crate) fn address(&self) -> &str {
        &self.shared.address
    }

    /// Whether this PC holds its port on the relay now: from the relay's
    /// confirmation of that port until the control connection ends.
    pub(crate) fn online(&self) -> bool {
        let ready = self.shared.ready.load(Ordering::SeqCst);
        ready != 0 && ready == self.shared.runs.load(Ordering::SeqCst)
    }

    /// Hold this PC's port on the relay and serve each phone that connects
    /// to it, until this future is dropped; the control connection and every
    /// relayed connection close with it. A relay that cannot be reached,
    /// refuses the secret, lends another port or falls silent is asked again,
    /// quietly, after a rest that doubles up to half a minute.
    pub(crate) async fn run(
        &self,
        acceptor: tokio_rustls::TlsAcceptor,
        core: Arc<Core>,
        window: Arc<dyn Window>,
    ) {
        let run = self.shared.runs.fetch_add(1, Ordering::SeqCst) + 1;
        let serve = Serve {
            acceptor,
            core,
            window,
            slots: Arc::new(Semaphore::new(super::MAX_CONNECTIONS)),
        };
        let mut connections = JoinSet::new();
        let pace = self.shared.pace;
        let mut rest = pace.first_retry;
        loop {
            if self.session(run, &serve, &mut connections).await {
                rest = pace.first_retry;
            }
            let pause = tokio::time::sleep(rest);
            tokio::pin!(pause);
            rest = (rest * 2).min(pace.last_retry);
            loop {
                tokio::select! {
                    () = &mut pause => break,
                    Some(_) = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        }
    }

    /// One control connection: opened, holding the port while the relay is
    /// heard from, and each connection it announces taken into `connections`
    /// while a slot is free. Answers whether it held the port long enough to
    /// count as steady.
    async fn session(&self, run: u64, serve: &Serve, connections: &mut JoinSet<()>) -> bool {
        let pace = self.shared.pace;
        let Ok(Some((mut control, at))) = tokio::time::timeout(pace.open, self.open()).await else {
            return false;
        };
        let held = Held::new(&self.shared, run);
        let since = tokio::time::Instant::now();
        let mut silent_until = since + pace.heartbeat;
        loop {
            tokio::select! {
                heard = tokio::time::timeout_at(silent_until, control.recv::<ServerMessage>()) => {
                    let Ok(Ok(Some(message))) = heard else {
                        break;
                    };
                    silent_until = tokio::time::Instant::now() + pace.heartbeat;
                    match message {
                        ServerMessage::Heartbeat => {}
                        ServerMessage::Connection(id) => {
                            if let Ok(permit) = Arc::clone(&serve.slots).try_acquire_owned() {
                                let shared = Arc::clone(&self.shared);
                                connections.spawn(carry(shared, at, id, serve.clone(), permit));
                            }
                        }
                        _ => break,
                    }
                }
                Some(_) = connections.join_next(), if !connections.is_empty() => {}
            }
        }
        drop(held);
        since.elapsed() >= pace.steady
    }

    /// The control connection, authenticated and holding this PC's port, and
    /// the relay address it reached — where the data connections go too.
    async fn open(&self) -> Option<(Delimited<TcpStream>, SocketAddr)> {
        // The steps of bore 0.6.0's `Client::new` (src/client.rs, MIT licence;
        // the notice ships in the bore-cli crate), with the port confirmed
        // exactly as asked.
        let stream = self.dial().await?;
        let at = stream.peer_addr().ok()?;
        let _ = stream.set_nodelay(true);
        let mut control = Delimited::new(stream);
        self.shared.auth.client_handshake(&mut control).await.ok()?;
        control
            .send(ClientMessage::Hello(self.shared.port))
            .await
            .ok()?;
        let confirmed = control.recv_timeout::<ServerMessage>().await.ok()?;
        match confirmed {
            Some(ServerMessage::Hello(port)) if port == self.shared.port => Some((control, at)),
            _ => None,
        }
    }

    /// A TCP connection to the relay's control port. A configured name is
    /// resolved now, and only its globally routable IPv4 addresses are
    /// dialled.
    async fn dial(&self) -> Option<TcpStream> {
        let candidates: Vec<SocketAddr> = match &self.shared.route {
            Route::Public(host) => tokio::net::lookup_host((host.as_str(), CONTROL_PORT))
                .await
                .ok()?
                .filter(|at| matches!(at, SocketAddr::V4(v4) if routable(*v4.ip())))
                .take(MAX_ADDRESSES)
                .collect(),
            #[cfg(test)]
            Route::Local(at) => vec![*at],
        };
        for at in candidates {
            if let Ok(Ok(stream)) =
                tokio::time::timeout(NETWORK_TIMEOUT, TcpStream::connect(at)).await
            {
                return Some(stream);
            }
        }
        None
    }
}

#[cfg(test)]
impl Relay {
    /// A relay whose control port is `control` on this machine.
    fn local(control: SocketAddr, port: u16, secret: &str, pace: Pace) -> Self {
        Self::new(
            format!("relay.example.test:{port}"),
            Route::Local(control),
            port,
            Authenticator::new(secret),
            pace,
        )
    }
}

/// While it lives, its run holds the relay's port.
struct Held<'a> {
    shared: &'a Shared,
    run: u64,
}

impl<'a> Held<'a> {
    fn new(shared: &'a Shared, run: u64) -> Self {
        shared.ready.store(run, Ordering::SeqCst);
        Self { shared, run }
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let _ = self
            .shared
            .ready
            .compare_exchange(self.run, 0, Ordering::SeqCst, Ordering::SeqCst);
    }
}

/// What a relayed connection is served with: this PC's TLS identity, the
/// road's phone router, the window it reads, and the road's free slots.
#[derive(Clone)]
struct Serve {
    acceptor: tokio_rustls::TlsAcceptor,
    core: Arc<Core>,
    window: Arc<dyn Window>,
    slots: Arc<Semaphore>,
}

/// One phone's connection, announced by the relay as `id`: a data connection
/// of its own to the relay at `at`, answering the challenge as the control
/// connection does and accepting `id`, then this PC's TLS over it and the
/// phone router. Bytes that came in with the challenge are the phone's first
/// and reach the handshake first. The slot is held until it ends.
async fn carry(
    shared: Arc<Shared>,
    at: SocketAddr,
    id: uuid::Uuid,
    serve: Serve,
    permit: OwnedSemaphorePermit,
) {
    let opened = tokio::time::timeout(shared.pace.handshake, async {
        // Up to `into_parts`, the steps of bore 0.6.0's
        // `Client::handle_connection` (src/client.rs, MIT licence; the notice
        // ships in the bore-cli crate).
        let stream = TcpStream::connect(at).await.ok()?;
        let _ = stream.set_nodelay(true);
        let mut wire = Delimited::new(stream);
        shared.auth.client_handshake(&mut wire).await.ok()?;
        wire.send(ClientMessage::Accept(id)).await.ok()?;
        let parts = wire.into_parts();
        let early = std::io::Cursor::new(parts.read_buf.to_vec());
        let (reader, writer) = parts.io.into_split();
        let reader = tokio::io::AsyncReadExt::chain(early, reader);
        serve
            .acceptor
            .accept(tokio::io::join(reader, writer))
            .await
            .ok()
    })
    .await;
    if let Ok(Some(stream)) = opened {
        server::serve_connection(stream, serve.core, serve.window).await;
    }
    drop(permit);
}

/// `host:port` as `ZEROIDE_MOBILE_RELAY` gives it, the host lowercased: a
/// public DNS name or a globally routable IPv4 address, and a port the relay
/// can lend — 443, or 1024 to 65535 but bore's own control port. No scheme,
/// path, credentials, IPv6 or trailing dot.
fn parse_address(text: &str) -> Option<(String, u16)> {
    let (host, port) = text.rsplit_once(':')?;
    let port = relay_port(port)?;
    let host = host.to_ascii_lowercase();
    let public = match host.parse::<Ipv4Addr>() {
        Ok(ip) => routable(ip),
        Err(_) => public_name(&host),
    };
    public.then_some((host, port))
}

/// Decimal digits with no leading zero, naming 443 or a port from 1024 up
/// that is not bore's control port.
fn relay_port(text: &str) -> Option<u16> {
    if text.starts_with('0') || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let port = text.parse::<u16>().ok()?;
    ((port == 443 || port >= 1024) && port != CONTROL_PORT).then_some(port)
}

/// Two or more letter-digit-hyphen labels, the last one not a number and not
/// a name only a local network answers for.
fn public_name(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let Some(top) = labels.last() else {
        return false;
    };
    host.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
        && top.bytes().any(|byte| byte.is_ascii_lowercase())
        && !NOT_PUBLIC.contains(top)
}

/// Whether `ip` is a globally routable unicast address: not loopback,
/// private, shared, link-local (the cloud metadata address among them),
/// documentation, benchmarking, protocol-assignment, multicast, reserved or
/// broadcast.
fn routable(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_documentation()
        || ip.is_multicast()
        || ip.is_broadcast()
        || a == 0
        || (a == 100 && (b & 0xc0) == 64)
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && (b & 0xfe) == 18)
        || a >= 240)
}

/// The relay's secret as bore's authenticator of it, from the file at
/// `path`: an absolute path through no `..`, to a file only this user can
/// read ([`private_file`]) holding one line of secret ([`secret_text`]). The
/// bytes read are wiped.
fn read_secret(path: &Path) -> Option<Authenticator> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let file = private_file(path)?;
    // Room for one byte past the limit up front: the read never grows the
    // buffer, so no unwiped copy is left behind.
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_SECRET_FILE_BYTES + 1));
    file.take(MAX_SECRET_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_SECRET_FILE_BYTES {
        return None;
    }
    secret_text(&bytes).map(Authenticator::new)
}

/// The secret in a secret file's bytes: one line of 32 to 512 ASCII letters,
/// digits and `-._~+/=`, at least eight of them different, with at most one
/// line end (`\n` or `\r\n`) after it.
fn secret_text(bytes: &[u8]) -> Option<&str> {
    let line = bytes
        .strip_suffix(b"\n")
        .map_or(bytes, |line| line.strip_suffix(b"\r").unwrap_or(line));
    let mut seen = 0_u128;
    for &byte in line {
        if !(byte.is_ascii_alphanumeric() || SECRET_PUNCTUATION.contains(&byte)) {
            return None;
        }
        seen |= 1_u128 << byte;
    }
    if !SECRET_CHARS.contains(&line.len()) || seen.count_ones() < MIN_SECRET_VARIETY {
        return None;
    }
    std::str::from_utf8(line).ok()
}

/// The secret file opened for reading, when it is a plain file — no link,
/// pipe or folder ([`crate::plain_read::open_plain`]) — below folders that
/// are not links either ([`through_real_folders`]), that belongs to this user
/// and that nobody else may read or write.
#[cfg(unix)]
fn private_file(path: &Path) -> Option<std::fs::File> {
    use std::os::unix::fs::MetadataExt as _;

    if !through_real_folders(path) {
        return None;
    }
    let file = crate::plain_read::open_plain(path)?;
    let metadata = file.metadata().ok()?;
    // SAFETY: `geteuid` reads this process's effective user id; it has no
    // preconditions and cannot fail.
    let user = unsafe { libc::geteuid() };
    (metadata.uid() == user && (metadata.mode() & 0o077) == 0).then_some(file)
}

/// Whether every folder above `path`, from the root down, is a folder itself
/// and not a link to one: the file read is the one the path names.
#[cfg(unix)]
fn through_real_folders(path: &Path) -> bool {
    let mut folders = path.components();
    folders.next_back();
    let mut walked = std::path::PathBuf::new();
    folders.all(|part| {
        walked.push(part);
        std::fs::symlink_metadata(&walked).is_ok_and(|metadata| metadata.is_dir())
    })
}

/// The secret file opened for reading, when it is a plain file
/// ([`crate::plain_read::open_plain`]) inside this user's profile folder on a
/// local disk, neither it nor a folder between it and the profile is a
/// reparse point (a link or a junction), and the opened file's own owner and
/// access list keep it to this user, SYSTEM and Administrators
/// ([`zerocode_orchestrator::test_evidence::handle_is_private`]). An access
/// list that cannot be read refuses the file.
#[cfg(windows)]
fn private_file(path: &Path) -> Option<std::fs::File> {
    use std::os::windows::fs::MetadataExt as _;
    use std::os::windows::io::AsHandle as _;
    use std::path::Prefix;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    let profile = dirs::home_dir()?;
    let depth = profile.components().count();
    let on_a_local_disk = matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))
    );
    let inside = on_a_local_disk
        && path.components().count() > depth
        && path
            .components()
            .zip(profile.components())
            .all(|(own, profiles)| own.as_os_str().eq_ignore_ascii_case(profiles.as_os_str()));
    if !inside {
        return None;
    }
    let mut walked = profile;
    for part in path.components().skip(depth) {
        walked.push(part);
        let metadata = std::fs::symlink_metadata(&walked).ok()?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    let file = crate::plain_read::open_plain(path)?;
    let private = zerocode_orchestrator::test_evidence::handle_is_private(file.as_handle());
    (private == Some(true)).then_some(file)
}

/// Elsewhere nothing here can tell that only this user can read the file.
#[cfg(not(any(unix, windows)))]
fn private_file(_path: &Path) -> Option<std::fs::File> {
    None
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use base64::Engine as _;
    use rustls_pki_types::{CertificateDer, ServerName};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::super::server::{PaneView, StatusView};
    use super::super::tls;
    use super::*;

    const NAME: &str = "phone.example.test";
    /// The port the tests' PC asks a relay for.
    const PORT: u16 = 24080;
    /// How long a test waits for what should come at once.
    const WAIT: Duration = Duration::from_secs(10);

    /// The window, as a relayed status read sees it.
    struct Pc;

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
    }

    /// A strong secret drawn for one test: 43 base64url characters.
    fn fresh_secret() -> String {
        let bytes = super::super::random_bytes::<32>().expect("random bytes");
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }

    /// A test's pace: rests from 50 ms doubling to 400 ms, and `heartbeat`.
    fn quick(heartbeat: Duration) -> Pace {
        Pace {
            heartbeat,
            open: Duration::from_secs(5),
            handshake: Duration::from_secs(5),
            first_retry: Duration::from_millis(50),
            last_retry: Duration::from_millis(400),
            steady: Duration::from_secs(60),
        }
    }

    /// This PC's TLS identity and phone router for `cert`: the acceptor, the
    /// router, and the authority a phone names in its Host header.
    fn road(cert: &tls::TestCert) -> (tokio_rustls::TlsAcceptor, Arc<Core>, String) {
        let port = tls::free_loopback_port();
        let tls::Endpoint {
            acceptor,
            origin,
            authority,
            ..
        } = tls::open_with_bundle(
            tls::LAN,
            &format!("https://{NAME}:{port}"),
            &format!("127.0.0.1:{port}"),
            cert.bundle().as_bytes(),
        )
        .expect("a TLS identity");
        let core = Arc::new(Core::tls(
            tls::LAN,
            origin,
            authority.clone(),
            server::PAIR_WAIT,
        ));
        (acceptor, core, authority)
    }

    /// `relay`'s run on a task of its own, as the window spawns it.
    fn start(
        relay: &Relay,
        acceptor: tokio_rustls::TlsAcceptor,
        core: Arc<Core>,
    ) -> tokio::task::JoinHandle<()> {
        let relay = relay.clone();
        let window: Arc<dyn Window> = Arc::new(Pc);
        tokio::spawn(async move {
            relay.run(acceptor, core, window).await;
        })
    }

    /// Whether `test` came true within `within`, looked at every 10 ms.
    async fn until(within: Duration, test: impl Fn() -> bool) -> bool {
        let deadline = tokio::time::Instant::now() + within;
        while !test() {
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        true
    }

    /// Whether `test` held at every look, every 10 ms for `during`.
    async fn throughout(during: Duration, test: impl Fn() -> bool) -> bool {
        let deadline = tokio::time::Instant::now() + during;
        while tokio::time::Instant::now() < deadline {
            if !test() {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        test()
    }

    /// What the phone router answers a status read with no token.
    fn unpaired() -> (u16, String) {
        (401, "token".to_string())
    }

    /// One phone's status read over TLS on `io`, trusting only the test CA:
    /// the answer's status and its error word.
    async fn ask_over<IO>(io: IO, ca: &CertificateDer<'static>, authority: &str) -> (u16, String)
    where
        IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let name = ServerName::try_from(NAME).expect("a server name");
        let mut stream = tls::test_connector(ca)
            .connect(name, io)
            .await
            .expect("this PC's TLS");
        let request = format!("GET /api/status HTTP/1.1\r\nHost: {authority}\r\n\r\n");
        stream
            .write_all(request.as_bytes())
            .await
            .expect("a request");
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer).await;
        let text = String::from_utf8_lossy(&answer);
        let status = text
            .split(' ')
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap_or(0);
        let word = text
            .split_once("\r\n\r\n")
            .and_then(|(_, body)| serde_json::from_str::<serde_json::Value>(body).ok())
            .and_then(|json| json["error"].as_str().map(str::to_owned))
            .unwrap_or_default();
        (status, word)
    }

    /// [`ask_over`] a new TCP connection to `at`.
    async fn ask(at: SocketAddr, ca: &CertificateDer<'static>, authority: &str) -> (u16, String) {
        let tcp = TcpStream::connect(at).await.expect("the relay's port");
        ask_over(tcp, ca, authority).await
    }

    /// A relay that speaks bore's protocol from the test, so the test says
    /// what the PC hears.
    struct Fake {
        listener: TcpListener,
        auth: Authenticator,
    }

    impl Fake {
        async fn bind(secret: &str) -> Self {
            Self {
                listener: TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                    .await
                    .expect("a loopback port"),
                auth: Authenticator::new(secret),
            }
        }

        fn at(&self) -> SocketAddr {
            self.listener.local_addr().expect("its address")
        }

        /// The PC's next connection, as it arrives.
        async fn next(&self) -> TcpStream {
            tokio::time::timeout(WAIT, self.listener.accept())
                .await
                .expect("the PC dials in time")
                .expect("an accepted connection")
                .0
        }

        /// The PC's next control connection: challenged, answered with the
        /// secret, and its port confirmed as asked.
        async fn control(&self) -> Delimited<TcpStream> {
            let mut wire = Delimited::new(self.next().await);
            self.auth
                .server_handshake(&mut wire)
                .await
                .expect("the PC answers with the secret");
            let asked = wire.recv_timeout::<ClientMessage>().await.expect("a hello");
            assert!(
                matches!(asked, Some(ClientMessage::Hello(PORT))),
                "{asked:?}"
            );
            wire.send(ServerMessage::Hello(PORT))
                .await
                .expect("the port confirmed");
            wire
        }
    }

    /// Upstream bore 0.6.0's own server on loopback only, on a runtime of its
    /// own: shutting that runtime down is the relay going away, with every
    /// connection it held.
    struct Upstream(Option<tokio::runtime::Runtime>);

    impl Upstream {
        /// The server for `ports` and `secret`, once it holds loopback's
        /// control port; another server there is waited out for a minute.
        async fn start(ports: std::ops::RangeInclusive<u16>, secret: &str) -> Self {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
            loop {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .expect("the relay's runtime");
                let mut server = bore_cli::server::Server::new(ports.clone(), Some(secret));
                server.set_bind_addr(IpAddr::V4(Ipv4Addr::LOCALHOST));
                server.set_bind_tunnels(IpAddr::V4(Ipv4Addr::LOCALHOST));
                let listening = runtime.spawn(server.listen());
                tokio::time::sleep(Duration::from_millis(150)).await;
                if !listening.is_finished() {
                    return Self(Some(runtime));
                }
                runtime.shutdown_background();
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "loopback port {CONTROL_PORT} stayed taken for a minute"
                );
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }

    impl Drop for Upstream {
        fn drop(&mut self) {
            if let Some(runtime) = self.0.take() {
                runtime.shutdown_background();
            }
        }
    }

    fn refused_on_loopback(port: u16) -> bool {
        std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err()
    }

    #[test]
    fn no_settings_leave_the_relay_off_and_half_of_them_or_a_raw_secret_are_refused() {
        let os = |text: &'static str| Some(OsStr::new(text));
        assert!(matches!(Relay::from_settings(None, None, false), Ok(None)));
        assert!(matches!(
            Relay::from_settings(os(""), os(""), false),
            Ok(None)
        ));
        let address = "relay.example.com:24080";
        let file = "/srv/zeroide-relay/relay-secret";
        for (address, file) in [
            (os(address), None),
            (None, os(file)),
            (os(address), os("")),
            (os(""), os(file)),
        ] {
            assert!(matches!(
                Relay::from_settings(address, file, false),
                Err("tls-address")
            ));
        }
        for (address, file) in [(None, None), (os(address), None), (os(address), os(file))] {
            assert!(
                matches!(
                    Relay::from_settings(address, file, true),
                    Err("tls-address")
                ),
                "a secret in the environment was taken"
            );
        }
    }

    #[test]
    fn a_relay_is_a_public_name_or_routable_ipv4_address_and_a_port_it_can_lend() {
        let longest = format!("{}com", "abcdefghi.".repeat(25));
        let widest = format!("{}.example.com", "a".repeat(63));
        let longest_given = format!("{longest}:24080");
        let widest_given = format!("{widest}:24080");
        for (given, host, port) in [
            ("relay.example.com:24080", "relay.example.com", 24080),
            ("Relay.Example.COM:24080", "relay.example.com", 24080),
            ("relay.example.com:443", "relay.example.com", 443),
            ("relay.example.com:1024", "relay.example.com", 1024),
            ("relay.example.com:65535", "relay.example.com", 65535),
            ("a-1.b2.example.net:30000", "a-1.b2.example.net", 30000),
            ("100.128.0.1:24080", "100.128.0.1", 24080),
            ("223.255.255.254:24080", "223.255.255.254", 24080),
            (longest_given.as_str(), longest.as_str(), 24080),
            (widest_given.as_str(), widest.as_str(), 24080),
        ] {
            assert_eq!(
                parse_address(given),
                Some((host.to_string(), port)),
                "{given}"
            );
        }
        let refused = [
            "",
            "relay.example.com",
            "relay.example.com:",
            ":24080",
            "relay.example.com:0",
            "relay.example.com:80",
            "relay.example.com:1023",
            "relay.example.com:65536",
            "relay.example.com:024080",
            "relay.example.com:+24080",
            "relay.example.com:24080 ",
            "relay.example.com:7835",
            "https://relay.example.com:24080",
            "relay.example.com:24080/",
            "relay.example.com/path:24080",
            "user@relay.example.com:24080",
            "user:password@relay.example.com:24080",
            "[2001:db8::1]:24080",
            "[::1]:24080",
            "::1:24080",
            "relay.example.com.:24080",
            "relay:24080",
            "*.example.com:24080",
            "relay_1.example.com:24080",
            "-relay.example.com:24080",
            "relay-.example.com:24080",
            "relay..example.com:24080",
            " relay.example.com:24080",
            "relay.example.com\n:24080",
            "relay\u{0}.example.com:24080",
            "r\u{e9}lay.example.com:24080",
            "localhost:24080",
            "relay.localhost:24080",
            "printer.local:24080",
            "metadata.google.internal:24080",
            "nas.lan:24080",
            "router.home.arpa:24080",
            "relay.test:24080",
            "relay.invalid:24080",
            "relay.example:24080",
            "hidden.onion:24080",
            "relay.corp:24080",
            "relay.home:24080",
            "relay.intranet:24080",
            "relay.private:24080",
            "relay.localdomain:24080",
            "relay.alt:24080",
            "phone.zeroide.invalid:24080",
            "relay.123:24080",
            "1.2.3:24080",
            "1.2.3.4.5:24080",
            "01.2.3.4:24080",
            "127.0.0.1:24080",
            "0.0.0.0:24080",
            "10.0.0.1:24080",
            "172.16.0.1:24080",
            "192.168.1.10:24080",
            "169.254.169.254:24080",
            "100.64.0.1:24080",
            "192.0.0.8:24080",
            "192.0.2.10:24080",
            "198.51.100.7:24080",
            "203.0.113.9:24080",
            "198.18.0.1:24080",
            "192.88.99.1:24080",
            "224.0.0.1:24080",
            "240.0.0.1:24080",
            "255.255.255.255:24080",
        ];
        let too_long = format!("{}com:24080", "abcdefghi.".repeat(26));
        let too_wide = format!("{}.example.com:24080", "a".repeat(64));
        for given in refused
            .iter()
            .copied()
            .chain([too_long.as_str(), too_wide.as_str()])
        {
            assert_eq!(parse_address(given), None, "{given:?}");
        }
    }

    #[test]
    fn only_globally_routable_ipv4_addresses_are_dialled() {
        let ip = Ipv4Addr::new;
        for (address, dialled) in [
            (ip(1, 0, 0, 0), true),
            (ip(0, 255, 255, 255), false),
            (ip(100, 63, 255, 255), true),
            (ip(100, 64, 0, 0), false),
            (ip(100, 127, 255, 255), false),
            (ip(100, 128, 0, 0), true),
            (ip(127, 0, 0, 1), false),
            (ip(169, 254, 169, 254), false),
            (ip(192, 0, 0, 255), false),
            (ip(192, 0, 1, 0), true),
            (ip(192, 88, 98, 255), true),
            (ip(192, 88, 99, 0), false),
            (ip(192, 88, 100, 0), true),
            (ip(198, 17, 255, 255), true),
            (ip(198, 18, 0, 0), false),
            (ip(198, 19, 255, 255), false),
            (ip(198, 20, 0, 0), true),
            (ip(223, 255, 255, 255), true),
            (ip(224, 0, 0, 0), false),
            (ip(239, 255, 255, 255), false),
            (ip(240, 0, 0, 0), false),
            (ip(255, 255, 255, 255), false),
        ] {
            assert_eq!(routable(address), dialled, "{address}");
        }
    }

    #[test]
    fn a_secret_is_one_line_of_32_to_512_plain_characters_with_some_variety() {
        let long: String = std::iter::repeat_with(fresh_secret).take(13).collect();
        for length in [32, 43, 512] {
            let secret = &long[..length];
            assert_eq!(secret_text(secret.as_bytes()), Some(secret), "{length}");
            let line = format!("{secret}\n");
            assert_eq!(secret_text(line.as_bytes()), Some(secret), "{length}");
            let crlf = format!("{secret}\r\n");
            assert_eq!(secret_text(crlf.as_bytes()), Some(secret), "{length}");
        }
        for length in [0, 31, 513] {
            assert_eq!(secret_text(&long.as_bytes()[..length]), None, "{length}");
        }
        for punctuation in ['-', '.', '_', '~', '+', '/', '='] {
            let secret = format!("{}{punctuation}", &long[..40]);
            assert_eq!(secret_text(secret.as_bytes()), Some(secret.as_str()));
        }
        for stray in [
            ' ', '\t', '\n', '\r', '\0', '"', '\'', '$', '`', '\\', '#', '%', '*', '\u{e9}',
            '\u{7f}',
        ] {
            let secret = format!("{}{stray}{}", &long[..20], &long[20..40]);
            assert_eq!(secret_text(secret.as_bytes()), None, "{stray:?}");
        }
        let doubled = format!("{}\n\n", &long[..40]);
        assert_eq!(secret_text(doubled.as_bytes()), None, "two line ends");
        let led = format!("\n{}", &long[..40]);
        assert_eq!(secret_text(led.as_bytes()), None, "a line end first");
        let eight = "abcdefgh".repeat(5);
        assert_eq!(secret_text(eight.as_bytes()), Some(eight.as_str()));
        let seven = "abcdefg".repeat(6);
        assert_eq!(secret_text(seven.as_bytes()), None, "seven characters");
        assert_eq!(
            secret_text("a".repeat(64).as_bytes()),
            None,
            "one character"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_secret_file_is_an_owner_only_plain_file_named_by_an_absolute_path() {
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::fs::PermissionsExt as _;

        let scratch = tempfile::tempdir().expect("a scratch folder");
        // The folder's real path: macOS reaches its temporary folders through
        // the `/var` link, and a link on the way is refused.
        let root = scratch.path().canonicalize().expect("its real path");
        let strong = fresh_secret();
        let write = |name: &str, body: &[u8], mode: u32| {
            let path = root.join(name);
            std::fs::write(&path, body).expect("a file");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
                .expect("its mode");
            path
        };
        let challenge = uuid::Uuid::new_v4();
        let answer = Authenticator::new(&strong).answer(&challenge);
        for (name, body) in [
            ("bare", strong.clone()),
            ("line", format!("{strong}\n")),
            ("crlf", format!("{strong}\r\n")),
        ] {
            let auth = read_secret(&write(name, body.as_bytes(), 0o600))
                .unwrap_or_else(|| panic!("{name}: refused"));
            assert_eq!(auth.answer(&challenge), answer, "{name}: another secret");
        }
        assert!(read_secret(&write("owner-read-only", strong.as_bytes(), 0o400)).is_some());
        for mode in [0o640, 0o620, 0o610, 0o604, 0o602, 0o601, 0o644, 0o666] {
            let path = write(&format!("mode-{mode:o}"), strong.as_bytes(), mode);
            assert!(read_secret(&path).is_none(), "mode {mode:o}");
        }
        for (name, body) in [
            ("empty", String::new()),
            ("short", strong[..31].to_string()),
            ("two-lines", format!("{strong}\n{strong}\n")),
        ] {
            assert!(
                read_secret(&write(name, body.as_bytes(), 0o600)).is_none(),
                "{name}"
            );
        }
        let huge = write("huge", &[b'a'; 4096], 0o600);
        assert!(read_secret(&huge).is_none(), "past the size limit");

        let real = write("real", strong.as_bytes(), 0o600);
        let link = root.join("link");
        std::os::unix::fs::symlink(&real, &link).expect("a link");
        assert!(read_secret(&link).is_none(), "a link to a good file");
        std::fs::create_dir(root.join("sub")).expect("a folder");
        let deeper = write("sub/real", strong.as_bytes(), 0o600);
        assert!(
            read_secret(&deeper).is_some(),
            "a good file in a real folder"
        );
        let linked = root.join("linked");
        std::os::unix::fs::symlink(&root, &linked).expect("a linked folder");
        let through_parent = linked.join("real");
        for (what, path) in [
            ("a linked parent", &through_parent),
            (
                "a linked folder further up",
                &linked.join("sub").join("real"),
            ),
        ] {
            assert!(read_secret(path).is_none(), "a good file through {what}");
        }
        let around = root.join("sub").join("..").join("real");
        assert!(read_secret(&around).is_none(), "a path through ..");
        assert!(read_secret(&root).is_none(), "a folder");
        assert!(
            read_secret(&root.join("missing")).is_none(),
            "a missing file"
        );
        assert!(
            read_secret(Path::new("relay-secret")).is_none(),
            "a relative path"
        );

        let relay = Relay::from_settings(
            Some(OsStr::new("Relay.Example.COM:24080")),
            Some(real.as_os_str()),
            false,
        )
        .expect("a valid relay")
        .expect("a configured relay");
        assert_eq!(relay.address(), "relay.example.com:24080");
        assert!(!relay.online(), "online before any run");
        let refusals = [
            (OsStr::new("relay.example.com:24080"), link.as_os_str()),
            (
                OsStr::new("relay.example.com:24080"),
                through_parent.as_os_str(),
            ),
            (OsStr::new("127.0.0.1:24080"), real.as_os_str()),
            (
                OsStr::from_bytes(b"relay.example.com:2408\xff"),
                real.as_os_str(),
            ),
        ];
        for (address, file) in refusals {
            assert!(matches!(
                Relay::from_settings(Some(address), Some(file), false),
                Err("tls-address")
            ));
        }
    }

    #[test]
    fn a_relay_is_one_state_shared_by_its_clones_across_threads() {
        fn shared(_: &(impl Clone + Send + Sync + 'static)) {}
        let relay = Relay::local(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 9)),
            PORT,
            &fresh_secret(),
            quick(WAIT),
        );
        shared(&relay);
        let clone = relay.clone();
        clone.shared.runs.store(3, Ordering::SeqCst);
        let held = Held::new(&clone.shared, 3);
        assert!(relay.online(), "a clone did not see its run hold the port");
        drop(held);
        assert!(!relay.online(), "online after the hold ended");
        let held = Held::new(&clone.shared, 2);
        assert!(!relay.online(), "an older run counted as online");
        drop(held);
    }

    #[tokio::test]
    async fn a_relay_that_asks_no_challenge_hears_nothing_and_is_never_online() {
        let secret = fresh_secret();
        let fake = Fake::bind(&secret).await;
        let cert = tls::TestCert::new(&[NAME]);
        let (acceptor, core, _) = road(&cert);
        let relay = Relay::local(fake.at(), PORT, &secret, quick(WAIT));
        let task = start(&relay, acceptor, core);
        for _ in 0..2 {
            let mut wire = Delimited::new(fake.next().await);
            wire.send(ServerMessage::Hello(PORT))
                .await
                .expect("a hello nobody asked for");
            let mut stream = wire.into_parts().io;
            let mut heard = Vec::new();
            let ended = tokio::time::timeout(WAIT, stream.read_to_end(&mut heard)).await;
            assert!(ended.is_ok(), "the PC kept a relay that asks no secret");
            assert!(
                heard.is_empty(),
                "the PC told such a relay {} bytes",
                heard.len()
            );
            assert!(!relay.online());
        }
        task.abort();
    }

    #[tokio::test]
    async fn a_relay_that_confirms_another_port_is_never_online() {
        let secret = fresh_secret();
        let fake = Fake::bind(&secret).await;
        let cert = tls::TestCert::new(&[NAME]);
        let (acceptor, core, _) = road(&cert);
        let relay = Relay::local(fake.at(), PORT, &secret, quick(WAIT));
        let task = start(&relay, acceptor, core);
        let mut wire = Delimited::new(fake.next().await);
        fake.auth
            .server_handshake(&mut wire)
            .await
            .expect("the PC answers with the secret");
        let asked = wire.recv_timeout::<ClientMessage>().await.expect("a hello");
        assert!(
            matches!(asked, Some(ClientMessage::Hello(PORT))),
            "{asked:?}"
        );
        wire.send(ServerMessage::Hello(PORT + 1))
            .await
            .expect("another port");
        assert!(
            throughout(Duration::from_millis(300), || !relay.online()).await,
            "online on a port it did not ask for"
        );
        let _again = fake.next().await;
        assert!(!relay.online());
        task.abort();
    }

    #[tokio::test]
    async fn heartbeats_keep_the_relay_online_and_their_silence_takes_it_offline() {
        let secret = fresh_secret();
        let fake = Fake::bind(&secret).await;
        let cert = tls::TestCert::new(&[NAME]);
        let (acceptor, core, _) = road(&cert);
        let relay = Relay::local(fake.at(), PORT, &secret, quick(Duration::from_millis(400)));
        let task = start(&relay, acceptor, core);
        let mut control = fake.control().await;
        assert!(until(WAIT, || relay.online()).await, "never online");
        for _ in 0..10 {
            control
                .send(ServerMessage::Heartbeat)
                .await
                .expect("a heartbeat");
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(relay.online(), "offline while the relay beats");
        }
        assert!(
            until(Duration::from_secs(2), || !relay.online()).await,
            "a silent relay kept online"
        );
        let _again = fake.control().await;
        assert!(
            until(WAIT, || relay.online()).await,
            "the PC did not come back"
        );
        drop(control);
        task.abort();
    }

    /// A relay may send the phone's first bytes in the same write as the
    /// data connection's challenge. They are the start of the phone's TLS
    /// and must reach the handshake.
    #[tokio::test]
    async fn bytes_that_arrive_with_the_challenge_reach_tls_and_the_phone_router() {
        let secret = fresh_secret();
        let fake = Fake::bind(&secret).await;
        let cert = tls::TestCert::new(&[NAME]);
        let (acceptor, core, authority) = road(&cert);
        let relay = Relay::local(fake.at(), PORT, &secret, quick(WAIT));
        let task = start(&relay, acceptor, core);
        let mut control = fake.control().await;
        assert!(until(WAIT, || relay.online()).await, "never online");

        // The phone's connection to the relay's port, in memory.
        let (phone_end, mut public_end) = tokio::io::duplex(64 * 1024);
        let ca = cert.ca.clone();
        let phone = tokio::spawn(async move { ask_over(phone_end, &ca, &authority).await });
        let mut first_flight = vec![0_u8; 16 * 1024];
        let read = public_end
            .read(&mut first_flight)
            .await
            .expect("the phone's hello");
        assert!(read > 0, "the phone said nothing");
        first_flight.truncate(read);

        let id = uuid::Uuid::new_v4();
        control
            .send(ServerMessage::Connection(id))
            .await
            .expect("an announcement");
        let mut data = fake.next().await;
        let challenge = uuid::Uuid::new_v4();
        let mut together =
            serde_json::to_vec(&ServerMessage::Challenge(challenge)).expect("a frame");
        together.push(0);
        together.extend_from_slice(&first_flight);
        data.write_all(&together)
            .await
            .expect("the challenge and the phone's hello in one write");
        let mut wire = Delimited::new(data);
        let answered = wire
            .recv_timeout::<ClientMessage>()
            .await
            .expect("an answer");
        assert!(
            matches!(&answered, Some(ClientMessage::Authenticate(tag)) if fake.auth.validate(&challenge, tag)),
            "{answered:?}"
        );
        let accepted = wire
            .recv_timeout::<ClientMessage>()
            .await
            .expect("an accept");
        assert!(
            matches!(&accepted, Some(ClientMessage::Accept(taken)) if *taken == id),
            "{accepted:?}"
        );
        let parts = wire.into_parts();
        let mut data = parts.io;
        public_end
            .write_all(&parts.read_buf)
            .await
            .expect("what came after the accept");
        let pipe = tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut public_end, &mut data).await;
        });

        let answer = tokio::time::timeout(WAIT, phone)
            .await
            .expect("an answer in time")
            .expect("the phone");
        assert_eq!(answer, unpaired());
        pipe.abort();
        task.abort();
    }

    #[tokio::test]
    async fn relayed_connections_are_bounded_and_one_stuck_before_tls_is_let_go() {
        let secret = fresh_secret();
        let fake = Fake::bind(&secret).await;
        let cert = tls::TestCert::new(&[NAME]);
        let (acceptor, core, _) = road(&cert);
        let pace = Pace {
            handshake: Duration::from_millis(800),
            ..quick(WAIT)
        };
        let relay = Relay::local(fake.at(), PORT, &secret, pace);
        let task = start(&relay, acceptor, core);
        let mut control = fake.control().await;
        let limit = super::super::MAX_CONNECTIONS;
        for _ in 0..limit + 8 {
            control
                .send(ServerMessage::Connection(uuid::Uuid::new_v4()))
                .await
                .expect("an announcement");
        }
        let mut stuck = Vec::new();
        for _ in 0..limit {
            stuck.push(fake.next().await);
        }
        let past_the_limit =
            tokio::time::timeout(Duration::from_millis(300), fake.listener.accept()).await;
        assert!(
            past_the_limit.is_err(),
            "a connection past the limit was dialled"
        );
        for mut connection in stuck {
            let mut heard = Vec::new();
            let ended =
                tokio::time::timeout(Duration::from_secs(3), connection.read_to_end(&mut heard))
                    .await;
            assert!(ended.is_ok(), "a connection that never began TLS was kept");
            assert!(
                heard.is_empty(),
                "the PC spoke before the relay's challenge"
            );
        }
        control
            .send(ServerMessage::Connection(uuid::Uuid::new_v4()))
            .await
            .expect("one more announcement");
        let _freed = fake.next().await;
        task.abort();
    }

    /// The loopback smoke with upstream bore 0.6.0's own server: phones are
    /// served through it with only ciphertext on the relay, the PC goes
    /// offline when the relay goes and comes back when it returns, a relay
    /// with another secret or another port never has it online, and a run
    /// that is dropped takes its connections and its port with it.
    #[tokio::test]
    async fn upstream_bore_on_loopback_carries_only_ciphertext_and_the_pc_follows_it() {
        let secret = fresh_secret();
        let port = tls::free_loopback_port();
        let tunnel = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let cert = tls::TestCert::new(&[NAME]);
        let (acceptor, core, authority) = road(&cert);
        let relay = Relay::local(
            SocketAddr::from((Ipv4Addr::LOCALHOST, CONTROL_PORT)),
            port,
            &secret,
            quick(Duration::from_secs(2)),
        );
        let (watched, carried) = tls::passthrough(tunnel).await;

        let upstream = Upstream::start(port..=port, &secret).await;
        let task = start(&relay, acceptor, core);
        assert!(
            until(Duration::from_secs(30), || relay.online()).await,
            "the PC never held its port"
        );
        let answers = tokio::join!(
            ask(watched, &cert.ca, &authority),
            ask(watched, &cert.ca, &authority),
            ask(tunnel, &cert.ca, &authority),
        );
        for answer in [answers.0, answers.1, answers.2] {
            assert_eq!(answer, unpaired());
        }
        let seen = carried.lock().expect("carried bytes").clone();
        assert!(!seen.is_empty(), "nothing went through the relay");
        for plain in [&b"HTTP/1.1"[..], b"/api/status", authority.as_bytes()] {
            assert!(
                !seen.windows(plain.len()).any(|window| window == plain),
                "the relay carried plaintext"
            );
        }

        drop(upstream);
        assert!(
            until(Duration::from_secs(5), || !relay.online()).await,
            "online after the relay went away"
        );
        assert!(until(Duration::from_secs(5), || refused_on_loopback(port)).await);

        let wrong = Upstream::start(port..=port, &fresh_secret()).await;
        assert!(
            throughout(Duration::from_millis(1500), || !relay.online()).await,
            "online with a relay that has another secret"
        );
        assert!(
            refused_on_loopback(port),
            "the port lent without the secret"
        );
        drop(wrong);

        let mut other = tls::free_loopback_port();
        while other == port {
            other = tls::free_loopback_port();
        }
        let elsewhere = Upstream::start(other..=other, &secret).await;
        assert!(
            throughout(Duration::from_millis(1500), || !relay.online()).await,
            "online with a relay that lends another port"
        );
        drop(elsewhere);

        let upstream = Upstream::start(port..=port, &secret).await;
        assert!(
            until(Duration::from_secs(30), || relay.online()).await,
            "the PC did not come back"
        );
        assert_eq!(ask(tunnel, &cert.ca, &authority).await, unpaired());

        let tcp = TcpStream::connect(tunnel).await.expect("the relay's port");
        let name = ServerName::try_from(NAME).expect("a server name");
        let mut waiting = tls::test_connector(&cert.ca)
            .connect(name, tcp)
            .await
            .expect("this PC's TLS");
        waiting
            .write_all(b"GET /api/status HTTP/1.1\r\n")
            .await
            .expect("half a request");
        task.abort();
        assert!(task.await.is_err_and(|error| error.is_cancelled()));
        assert!(!relay.online(), "online after its run was dropped");
        let mut rest = Vec::new();
        let ended =
            tokio::time::timeout(Duration::from_secs(3), waiting.read_to_end(&mut rest)).await;
        assert!(ended.is_ok(), "a relayed connection outlived its run");
        assert!(
            until(Duration::from_secs(5), || refused_on_loopback(port)).await,
            "the relay kept the port after the run ended"
        );
        drop(upstream);
    }
}
