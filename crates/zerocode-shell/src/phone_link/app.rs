//! The phone app's road: the ZeroIDE Mobile app on the person's phone reaches
//! this PC directly on one private LAN address, through the operator's relay,
//! or both — every connection plain TCP, then TLS end to end with one leaf
//! this PC made for itself.
//!
//! The leaf is ECDSA P-256 for `phone.zeroide.invalid`, made once and kept:
//! its key in the OS credential store, never on disk or in a reply. The QR
//! carries the leaf itself, the phone trusts that one certificate and nothing
//! else, and the relay carries ciphertext it can neither read nor forge.
//!
//! Unlike the LAN and relay seats, what a phone pairs here is written down
//! (`phone-link-app.json`, this user's alone): an ordinary restart brings the
//! road back with its phones, its port and the same leaf. The person's off
//! ends all of it — nothing resumes, and no phone it paired opens anything
//! again — and a change in trust the book cannot record ends the trust rather
//! than leave the old book to restore it.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rustls::client::danger::ServerCertVerifier as _;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use serde::Serialize;
use zerocode_shell_state::credential_store::{VerifiedSecretError, VerifiedSecretStore};
use zeroize::Zeroizing;

use super::book;
use super::road::{self, Roads, Serving};
use super::server::{Core, Window};
use super::tls;

/// The one name the leaf certifies, the TLS name and the `Host` a phone sends.
pub(super) const NAME: &str = "phone.zeroide.invalid";
/// The `Origin` a phone's write carries.
pub(super) const ORIGIN: &str = "https://phone.zeroide.invalid";
/// What the pane shows for this road's address: nothing a browser opens.
pub(super) const URL: &str = "zeroide:mobile";
/// What a person's change in trust answers when the book could not keep it.
pub(super) const UNSAVED: &str =
    "phone_link_book_unsaved: this PC could not write that down, so its phone app pairings ended";

const BOOK_FILE: &str = "phone-link-app.json";
/// The leaf and its key, in the credential store under the link's service.
const IDENTITY_ACCOUNT: &str = "app-tls-p256";
/// The most a QR's text may hold.
const QR_MAX_BYTES: usize = 1600;
/// What a QR that could not be made answers.
const QR: &str = "qr";
/// How often the direct seat asks whether this machine's private address
/// came, went or changed.
const LAN_RECHECK: Duration = Duration::from_secs(20);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// A leaf is valid from a day before it was made, for a phone whose clock is
/// behind.
const SKEW: Duration = DAY;
/// 397 days, which Apple's trust evaluation accepts for a server leaf.
const VALIDITY: Duration = Duration::from_secs(397 * 24 * 60 * 60);
/// A person's start makes a new leaf once the kept one has less than this left.
const RENEW_AHEAD: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// The ports a first start draws the direct seat's from.
const PORTS_START: u16 = 49152;
const PORTS_END: u16 = 65535;
/// Ports a person's start tries before it gives the direct seat up.
const PORT_TRIES: usize = 8;

/// Where the direct seat binds, and the address the QR names. They are the
/// same private address on a PC; a test binds loopback and names a private
/// stand-in that its phone maps back to loopback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Lan {
    bind: Ipv4Addr,
    named: Ipv4Addr,
}

type FindLan = Arc<dyn Fn() -> Option<Lan> + Send + Sync>;
type FindRelay = Arc<dyn Fn() -> Result<Option<Arc<dyn Remote>>, &'static str> + Send + Sync>;

/// The operator's relay, as this road runs it: its address for the QR,
/// whether it reaches the relay now, and its run, which carries each phone's
/// connection to this PC's own TLS and router until it is dropped.
pub(super) trait Remote: Send + Sync {
    fn address(&self) -> &str;
    fn online(&self) -> bool;
    fn run(
        &self,
        acceptor: tokio_rustls::TlsAcceptor,
        core: Arc<Core>,
        window: Arc<dyn Window>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

impl Remote for super::app_relay::Relay {
    fn address(&self) -> &str {
        super::app_relay::Relay::address(self)
    }

    fn online(&self) -> bool {
        super::app_relay::Relay::online(self)
    }

    fn run(
        &self,
        acceptor: tokio_rustls::TlsAcceptor,
        core: Arc<Core>,
        window: Arc<dyn Window>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(super::app_relay::Relay::run(self, acceptor, core, window))
    }
}

/// What every start of the road shares: its book on disk, the lock its
/// writes take, the credential store, and how it finds the LAN, the relay
/// and the time.
pub(super) struct Home {
    path: PathBuf,
    /// Taken by every write of the book — each start's core's and the
    /// person's off — so no write of a closed core lands after the off.
    saving: Arc<Mutex<()>>,
    secrets: Arc<dyn Fn() -> VerifiedSecretStore + Send + Sync>,
    lan: FindLan,
    relay: FindRelay,
    /// Time since the Unix epoch.
    clock: Arc<dyn Fn() -> Duration + Send + Sync>,
    pair_wait: Duration,
}

static HOME: OnceLock<Home> = OnceLock::new();

pub(super) fn home() -> Option<&'static Home> {
    HOME.get()
}

/// Make the road's home for this run; whether its book asks for the road back.
pub(super) fn boot(local_data_root: &Path) -> bool {
    let home = HOME.get_or_init(|| Home::new(local_data_root));
    book::load(&home.path).enabled
}

/// The person's off, written down: the book stops asking for the road and
/// forgets its phones. Nothing to do when no book asks for anything.
pub(super) fn disarm() -> Result<(), String> {
    home().map_or(Ok(()), Home::disarm)
}

/// The words of `phone_link_enable_tls` that the app road takes: it chooses
/// its own address, so an origin or a bind is refused.
pub(super) fn words_ok(origin: &str, bind: &str) -> Result<(), &'static str> {
    if origin.is_empty() && bind.is_empty() {
        Ok(())
    } else {
        Err(road::ADDRESS)
    }
}

fn since_epoch() -> Duration {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

/// The private address this machine reaches the wider network from — the
/// one interface the direct seat listens on, never all of them. A UDP
/// connect only asks the routing table and sends nothing; the documentation
/// address (RFC 5737) stands for anywhere.
fn lan_address() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if ip.is_private() => Some(ip),
        _ => None,
    }
}

impl Home {
    fn new(local_data_root: &Path) -> Self {
        Self {
            path: local_data_root.join(BOOK_FILE),
            saving: Arc::new(Mutex::new(())),
            secrets: Arc::new(|| VerifiedSecretStore::new(super::CREDENTIAL_SERVICE)),
            lan: Arc::new(|| {
                lan_address().map(|ip| Lan {
                    bind: ip,
                    named: ip,
                })
            }),
            relay: Arc::new(|| {
                super::app_relay::Relay::configured()
                    .map(|relay| relay.map(|relay| Arc::new(relay) as Arc<dyn Remote>))
            }),
            clock: Arc::new(since_epoch),
            pair_wait: super::server::PAIR_WAIT,
        }
    }

    /// A change in trust the person made — a phone revoked, a grant given or
    /// taken back — written down. When the book cannot be written the trust
    /// ends instead ([`Self::end_trust`]) and the change answers [`UNSAVED`].
    pub(super) fn persist(&self, core: &Core) -> Result<(), String> {
        if core.try_save().is_ok() {
            return Ok(());
        }
        self.end_trust();
        Err(UNSAVED.to_string())
    }

    /// Under the book's write lock, so no write of the closed core lands
    /// after it: the book stops asking for the road and forgets every phone
    /// and grant. The port is kept for the next start.
    fn disarm(&self) -> Result<(), String> {
        let _saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let mut book = book::load(&self.path);
        if !book.enabled && book.devices.is_empty() {
            return Ok(());
        }
        book.enabled = false;
        book.devices.clear();
        if book::save(&self.path, &book).is_ok() {
            return Ok(());
        }
        self.end_trust();
        Err(UNSAVED.to_string())
    }

    /// The book could not be written: it is removed, so the next start finds
    /// nothing to resume and no phone to trust. When even that fails the
    /// leaf leaves the credential store, and no later start serves the road
    /// until the person turns it on again.
    fn end_trust(&self) {
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                let _ = (self.secrets)().delete(IDENTITY_ACCOUNT);
            }
        }
    }
}

/// This PC's leaf and its PKCS#8 key.
pub(super) struct Identity {
    cert: CertificateDer<'static>,
    key: Zeroizing<Vec<u8>>,
}

impl Identity {
    /// A new self-signed leaf for [`NAME`] alone, made at `now` (since the
    /// epoch): ECDSA P-256 with SHA-256, not a CA, for server authentication
    /// and digital signatures only, valid from [`SKEW`] before `now` for
    /// [`VALIDITY`].
    fn make(now: Duration) -> Result<Self, &'static str> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
            .map_err(|_| road::CERTIFICATE)?;
        let mut params =
            rcgen::CertificateParams::new(vec![NAME.to_string()]).map_err(|_| road::CERTIFICATE)?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, NAME);
        params.is_ca = rcgen::IsCa::ExplicitNoCa;
        params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
        let start = now.saturating_sub(SKEW);
        let epoch = rcgen::date_time_ymd(1970, 1, 1);
        params.not_before = epoch + start;
        params.not_after = epoch + start + VALIDITY;
        let cert = params.self_signed(&key).map_err(|_| road::CERTIFICATE)?;
        Ok(Self {
            cert: cert.der().clone(),
            key: Zeroizing::new(key.serialize_der()),
        })
    }

    /// The credential store's text: the leaf and the key, base64, joined by
    /// a dot.
    fn encode(&self) -> Zeroizing<String> {
        let cert = STANDARD.encode(self.cert.as_ref());
        let key = Zeroizing::new(STANDARD.encode(self.key.as_slice()));
        let mut text = Zeroizing::new(String::with_capacity(cert.len() + 1 + key.len()));
        text.push_str(&cert);
        text.push('.');
        text.push_str(&key);
        text
    }

    fn decode(text: &str) -> Option<Self> {
        let (cert, key) = text.split_once('.')?;
        let cert = STANDARD.decode(cert).ok()?;
        let key = Zeroizing::new(STANDARD.decode(key).ok()?);
        Some(Self {
            cert: CertificateDer::from(cert),
            key,
        })
    }

    /// The TLS configuration that shows this leaf. Refused when the key is
    /// not the leaf's.
    fn acceptor(&self) -> Result<tokio_rustls::TlsAcceptor, &'static str> {
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.to_vec()));
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| road::CERTIFICATE)?
            .with_no_client_auth()
            .with_single_cert(vec![self.cert.clone()], key)
            .map_err(|_| road::CERTIFICATE)?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(tokio_rustls::TlsAcceptor::from(Arc::new(config)))
    }

    /// Whether a phone that trusts this leaf alone accepts it for [`NAME`] at
    /// `at` (since the epoch), as webpki judges it — and its key fits.
    fn serves_at(&self, at: Duration) -> bool {
        let mut roots = rustls::RootCertStore::empty();
        if roots.add(self.cert.clone()).is_err() || self.acceptor().is_err() {
            return false;
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let Ok(verifier) =
            rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
                .build()
        else {
            return false;
        };
        let Ok(name) = ServerName::try_from(NAME) else {
            return false;
        };
        verifier
            .verify_server_cert(&self.cert, &[], &name, &[], UnixTime::since_unix_epoch(at))
            .is_ok()
    }
}

/// The leaf to serve, and whether it was just made. A restart serves the
/// kept leaf while it is valid and never makes one: the phones know only
/// that one. A person's start makes a new leaf when none is kept, when the
/// kept one is broken or has less than [`RENEW_AHEAD`] left — but never
/// when the store cannot be read now, for it may hold the leaf the phones
/// know.
fn identity(home: &Home, asked: bool) -> Result<(Identity, bool), &'static str> {
    let secrets = (home.secrets)();
    let now = (home.clock)();
    let wanted = if asked { now + RENEW_AHEAD } else { now };
    match secrets.read(IDENTITY_ACCOUNT) {
        Ok(text) => {
            if let Some(kept) = Identity::decode(&text).filter(|kept| kept.serves_at(wanted)) {
                return Ok((kept, false));
            }
        }
        Err(
            VerifiedSecretError::Missing
            | VerifiedSecretError::Empty
            | VerifiedSecretError::InvalidEncoding,
        ) => {}
        Err(_) => return Err(road::CERTIFICATE),
    }
    if !asked {
        return Err(road::CERTIFICATE);
    }
    let made = Identity::make(now)?;
    secrets
        .write(IDENTITY_ACCOUNT, made.encode())
        .map_err(|_| road::CERTIFICATE)?;
    Ok((made, true))
}

/// A road that serves, as its status and QR read it.
pub(super) struct Live {
    /// The leaf, base64 DER, as the QR carries it.
    cert: String,
    /// The direct seat's port, kept across restarts.
    port: Option<u16>,
    /// The direct seat's address as the QR names it, while it is bound.
    direct: Mutex<Option<SocketAddrV4>>,
    relay: Option<Arc<dyn Remote>>,
    lan: FindLan,
}

impl Live {
    pub(super) fn direct(&self) -> Option<SocketAddrV4> {
        *self.direct.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_direct(&self, at: Option<SocketAddrV4>) {
        *self.direct.lock().unwrap_or_else(PoisonError::into_inner) = at;
    }

    /// The relay reaches the operator's relay server now.
    pub(super) fn relay_online(&self) -> bool {
        self.relay.as_ref().is_some_and(|relay| relay.online())
    }

    /// The QR's text for pairing `code`: the direct seat while it is bound,
    /// and the relay whenever one is configured, online or not.
    pub(super) fn payload(&self, code: &str) -> Result<String, &'static str> {
        payload(
            self.direct(),
            self.relay.as_ref().map(|relay| relay.address()),
            &self.cert,
            code,
        )
    }
}

#[derive(Serialize)]
struct Payload<'a> {
    v: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    direct: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    relay: Option<&'a str>,
    cert: &'a str,
    code: &'a str,
}

/// The app QR's text: compact JSON with the roads a phone may take, this
/// PC's leaf and the pairing code. A road that is not a private direct seat
/// or a public relay is left out, and with neither there is no QR.
fn payload(
    direct: Option<SocketAddrV4>,
    relay: Option<&str>,
    cert: &str,
    code: &str,
) -> Result<String, &'static str> {
    let direct = direct.filter(|at| direct_ok(*at)).map(|at| at.to_string());
    let relay = relay.filter(|at| relay_ok(at));
    if direct.is_none() && relay.is_none() {
        return Err(road::LISTEN);
    }
    if code.len() != book::CODE_LEN || !code.bytes().all(|byte| book::CODE_ALPHABET.contains(&byte))
    {
        return Err(QR);
    }
    let text = serde_json::to_string(&Payload {
        v: 1,
        direct,
        relay,
        cert,
        code,
    })
    .map_err(|_| QR)?;
    if text.len() > QR_MAX_BYTES {
        return Err(QR);
    }
    Ok(text)
}

/// A direct seat a phone may be sent to: an RFC 1918 address, a port of
/// 1024 or more.
fn direct_ok(at: SocketAddrV4) -> bool {
    at.ip().is_private() && at.port() >= 1024
}

/// A relay a phone may be sent to: `host:port`, the host a lowercase DNS
/// name outside the local and metadata names, or a public IPv4 address; the
/// port 443, or 1024 and more, in plain decimal. No scheme, path, user,
/// wildcard or IPv6.
fn relay_ok(address: &str) -> bool {
    let Some((host, port)) = address.rsplit_once(':') else {
        return false;
    };
    let Some(port) = tls::parse_port(port) else {
        return false;
    };
    if port != 443 && port < 1024 {
        return false;
    }
    match host.parse::<Ipv4Addr>() {
        Ok(ip) => public(ip) && ip.to_string() == host,
        Err(_) => tls::is_dns_name(host) && !local_name(host),
    }
}

/// A name that resolves on this network or for this machine alone.
fn local_name(host: &str) -> bool {
    const LOCAL: &[&str] = &[
        "localhost",
        "local",
        "localdomain",
        "internal",
        "invalid",
        "arpa",
        "onion",
        "home",
        "lan",
    ];
    host.rsplit('.')
        .next()
        .is_some_and(|last| LOCAL.contains(&last))
}

/// An IPv4 address the wider internet routes: none of the private, shared,
/// loopback, link-local (cloud metadata), documentation, benchmarking,
/// multicast or reserved blocks.
fn public(ip: Ipv4Addr) -> bool {
    let [first, second, third, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || first == 0
        || first >= 240
        || (first == 100 && (64..128).contains(&second))
        || (first == 198 && (second == 18 || second == 19))
        || (first == 192 && second == 0 && third == 0))
}

fn drawn_port() -> Option<u16> {
    let span = PORTS_END - PORTS_START + 1;
    super::random_bytes::<2>().map(|bytes| PORTS_START + u16::from_le_bytes(bytes) % span)
}

type Bound = (std::net::TcpListener, SocketAddrV4);

/// The direct seat on `port` at this machine's private address, and the
/// address the QR names for it.
fn bind_direct(lan: Lan, port: u16) -> Option<Bound> {
    let listener = std::net::TcpListener::bind(SocketAddrV4::new(lan.bind, port)).ok()?;
    listener.set_nonblocking(true).ok()?;
    Some((listener, SocketAddrV4::new(lan.named, port)))
}

/// The direct seat's port, and the seat bound on it when this machine has a
/// private address now. A restart keeps the port the phones know, bound or
/// not; a person's start that finds it taken draws another.
fn seat(home: &Home, kept: Option<u16>, asked: bool) -> (Option<u16>, Option<Bound>) {
    let kept = kept.filter(|port| *port >= 1024);
    let Some(lan) = (home.lan)() else {
        return (kept.or_else(|| asked.then(drawn_port).flatten()), None);
    };
    let tries = if asked { PORT_TRIES } else { 0 };
    let drawn = std::iter::repeat_with(drawn_port).flatten().take(tries);
    for port in kept.into_iter().chain(drawn) {
        if let Some(bound) = bind_direct(lan, port) {
            return (Some(port), Some(bound));
        }
    }
    (kept, None)
}

/// A start's work before it serves: the leaf, the book, the port, the relay,
/// and the task that serves them.
pub(super) struct Opened {
    serving: Serving,
    task: road::Task,
    asked: bool,
    port: Option<u16>,
}

/// Open the road for a person's start (`asked`) or a restart. A relay
/// configured wrong is `tls-address`; a leaf that cannot be read or made is
/// `tls-certificate`; a person's start with no private address to bind and
/// no relay is `tls-listen`. A restart serves even with neither: the direct
/// seat binds once a private address comes.
pub(super) fn open(
    home: &Home,
    window: Arc<dyn Window>,
    asked: bool,
) -> Result<Opened, &'static str> {
    let relay = (home.relay)()?;
    if relay
        .as_ref()
        .is_some_and(|relay| !relay_ok(relay.address()))
    {
        return Err(road::ADDRESS);
    }
    let mut book = book::load(&home.path);
    if !asked && !book.enabled {
        return Err(road::CANCELLED);
    }
    let (identity, fresh) = identity(home, asked)?;
    // A book the person turned off trusts nobody, and no phone that pinned
    // an earlier leaf is carried to a new one.
    if !book.enabled || fresh {
        book.devices.clear();
    }
    book.https_port = None;
    let (port, first) = seat(home, book.port, asked);
    if asked && first.is_none() && relay.is_none() {
        return Err(road::LISTEN);
    }
    book.port = port;
    let acceptor = identity.acceptor()?;
    let core = Arc::new(Core::app(
        home.path.clone(),
        book,
        Arc::clone(&home.saving),
        home.pair_wait,
    ));
    let live = Arc::new(Live {
        cert: STANDARD.encode(identity.cert.as_ref()),
        port,
        direct: Mutex::new(first.as_ref().map(|(_, named)| *named)),
        relay,
        lan: Arc::clone(&home.lan),
    });
    let task = Box::pin(serve(
        Arc::clone(&live),
        first,
        acceptor,
        Arc::clone(&core),
        window,
    ));
    Ok(Opened {
        serving: Serving {
            mode: tls::APP,
            origin: ORIGIN.to_string(),
            core,
            app: Some(live),
        },
        task,
        asked,
        port,
    })
}

impl Opened {
    /// Serve on `start`. A person's start writes the road down as it begins,
    /// and one whose book cannot be written does not begin (`tls-listen`).
    pub(super) fn finish(self, roads: &Roads, start: u64) -> Result<(), &'static str> {
        let Self {
            serving,
            task,
            asked,
            port,
        } = self;
        let core = Arc::clone(&serving.core);
        roads.finish_app(start, serving, task, || {
            if !asked {
                return Ok(());
            }
            if let Ok(mut book) = core.book.lock() {
                book.enabled = true;
                book.port = port;
            }
            core.try_save().map_err(|_| road::LISTEN)
        })
    }
}

/// The road's whole work: the direct seat and the relay together, so that
/// dropping it — the person's off, the window closing — ends both and every
/// connection either holds.
async fn serve(
    live: Arc<Live>,
    first: Option<Bound>,
    acceptor: tokio_rustls::TlsAcceptor,
    core: Arc<Core>,
    window: Arc<dyn Window>,
) {
    let direct = serve_direct(
        &live,
        first,
        acceptor.clone(),
        Arc::clone(&core),
        Arc::clone(&window),
    );
    match live.relay.clone() {
        Some(relay) => {
            let relayed = relay.run(acceptor, core, window);
            tokio::join!(direct, relayed);
        }
        None => direct.await,
    }
}

/// Serve the direct seat on its kept port at this machine's private address,
/// binding again when the address comes back or changes.
async fn serve_direct(
    live: &Live,
    mut first: Option<Bound>,
    acceptor: tokio_rustls::TlsAcceptor,
    core: Arc<Core>,
    window: Arc<dyn Window>,
) {
    let Some(port) = live.port else {
        return;
    };
    loop {
        let bound = first
            .take()
            .or_else(|| (live.lan)().and_then(|lan| bind_direct(lan, port)));
        let Some((listener, named)) = bound else {
            tokio::time::sleep(LAN_RECHECK).await;
            continue;
        };
        live.set_direct(Some(named));
        let ended = tokio::select! {
            () = road::serve_tls(
                listener,
                acceptor.clone(),
                tls::APP,
                Arc::clone(&core),
                Arc::clone(&window),
            ) => true,
            () = moved(live, *named.ip()) => false,
        };
        live.set_direct(None);
        if ended {
            tokio::time::sleep(LAN_RECHECK).await;
        }
    }
}

/// Ends once this machine's private address is no longer `named`.
async fn moved(live: &Live, named: Ipv4Addr) {
    loop {
        tokio::time::sleep(LAN_RECHECK).await;
        if (live.lan)().map(|lan| lan.named) != Some(named) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicU64, Ordering};

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use zerocode_shell_state::credential_store::{
        MemorySecretStore, SecretOperation, SecretStore, SecretStoreErrorKind,
    };

    use super::super::server::{PaneView, Request, StatusView};
    use super::*;

    /// The private address the tests' QR names for the direct seat, which
    /// the tests' phone — like the phone app's own test bridge — dials on
    /// loopback.
    const STAND_IN: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 2);
    const CODE: &str = "ABCDEFGH";
    const MATCH: &str = "123456";
    const RELAY_AT: &str = "relay.example.com:24080";

    /// This PC, as a test reads it: the pairing cards it was shown, and the
    /// ones closed.
    #[derive(Default)]
    struct Pc {
        cards: Mutex<Vec<Card>>,
        closed: Mutex<Vec<String>>,
    }

    #[derive(Debug, Clone)]
    struct Card {
        id: String,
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
        fn pair_request(&self, id: &str, _name: &str, mode: &str, match_code: &str) {
            self.cards.lock().unwrap().push(Card {
                id: id.into(),
                mode: mode.into(),
                match_code: match_code.into(),
            });
        }
        fn pair_closed(&self, id: &str) {
            self.closed.lock().unwrap().push(id.into());
        }
    }

    /// A relay as the road runs one, on loopback: it listens where a test
    /// says, takes TLS with the road's own acceptor, hands each connection
    /// to the router, and ends everything when dropped.
    struct LoopRelay {
        listener: Mutex<Option<std::net::TcpListener>>,
        online: std::sync::atomic::AtomicBool,
    }

    impl LoopRelay {
        fn bound() -> (Arc<Self>, u16) {
            let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
            listener.set_nonblocking(true).expect("nonblocking");
            let port = listener.local_addr().expect("address").port();
            let relay = Arc::new(Self {
                listener: Mutex::new(Some(listener)),
                online: std::sync::atomic::AtomicBool::new(false),
            });
            (relay, port)
        }
    }

    impl Remote for LoopRelay {
        fn address(&self) -> &str {
            RELAY_AT
        }
        fn online(&self) -> bool {
            self.online.load(Ordering::SeqCst)
        }
        fn run(
            &self,
            acceptor: tokio_rustls::TlsAcceptor,
            core: Arc<Core>,
            window: Arc<dyn Window>,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(async move {
                let Some(listener) = self.listener.lock().unwrap().take() else {
                    return;
                };
                let listener = tokio::net::TcpListener::from_std(listener).expect("listener");
                self.online.store(true, Ordering::SeqCst);
                let mut connections = tokio::task::JoinSet::new();
                while let Ok((stream, _)) = listener.accept().await {
                    let acceptor = acceptor.clone();
                    let core = Arc::clone(&core);
                    let window = Arc::clone(&window);
                    connections.spawn(async move {
                        if let Ok(stream) = acceptor.accept(stream).await {
                            super::super::server::serve_connection(stream, core, window).await;
                        }
                    });
                }
            })
        }
    }

    /// A home in `dir` with `store` for its credential store, the LAN as the
    /// stand-in on loopback (or none), and `relay`.
    fn home_in(
        dir: &Path,
        store: &Arc<MemorySecretStore>,
        lan: bool,
        relay: Option<Arc<dyn Remote>>,
    ) -> Home {
        let store: Arc<dyn SecretStore> = Arc::clone(store) as Arc<dyn SecretStore>;
        Home {
            path: dir.join(BOOK_FILE),
            saving: Arc::new(Mutex::new(())),
            secrets: Arc::new(move || VerifiedSecretStore::with_store(Arc::clone(&store))),
            lan: Arc::new(move || {
                lan.then_some(Lan {
                    bind: Ipv4Addr::LOCALHOST,
                    named: STAND_IN,
                })
            }),
            relay: Arc::new(move || Ok::<_, &'static str>(relay.clone())),
            clock: Arc::new(since_epoch),
            pair_wait: Duration::from_secs(5),
        }
    }

    /// Bring the road up on `roads` the way a start does.
    fn up(roads: &Roads, home: &Home, pc: &Arc<Pc>, asked: bool) -> Result<Serving, &'static str> {
        let window: Arc<dyn Window> = Arc::clone(pc) as Arc<dyn Window>;
        let start = roads.begin()?;
        let opened = match open(home, window, asked) {
            Ok(opened) => opened,
            Err(word) => {
                roads.abandon(start);
                return Err(word);
            }
        };
        opened.finish(roads, start)?;
        Ok(roads.serving().expect("a road that serves"))
    }

    /// The QR's text for a fresh code, as the PC shows it, parsed.
    fn scan(serving: &Serving) -> serde_json::Value {
        serving
            .core
            .pairing
            .lock()
            .unwrap()
            .issue_exact(CODE, 1_000);
        let live = serving.app.as_ref().expect("an app road");
        serde_json::from_str(&live.payload(CODE).expect("a QR")).expect("JSON")
    }

    fn pinned_of(qr: &serde_json::Value) -> CertificateDer<'static> {
        CertificateDer::from(
            STANDARD
                .decode(qr["cert"].as_str().expect("cert"))
                .expect("base64"),
        )
    }

    /// Where the tests' phone dials the QR's direct seat: the stand-in, on
    /// loopback.
    fn dialled(qr: &serde_json::Value) -> SocketAddr {
        let at: SocketAddrV4 = qr["direct"]
            .as_str()
            .expect("direct")
            .parse()
            .expect("address");
        assert_eq!(*at.ip(), STAND_IN);
        SocketAddr::from((Ipv4Addr::LOCALHOST, at.port()))
    }

    /// TLS to `at` trusting `pinned` alone, as the phone app does, and only
    /// once the leaf shown is exactly that one.
    async fn pinned_stream(
        at: SocketAddr,
        pinned: &CertificateDer<'static>,
    ) -> std::io::Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(pinned.clone()).map_err(std::io::Error::other)?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(std::io::Error::other)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let tcp = tokio::net::TcpStream::connect(at).await?;
        let name = ServerName::try_from(NAME).map_err(std::io::Error::other)?;
        let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(name, tcp)
            .await?;
        let shown = stream
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|chain| chain.first())
            .cloned();
        assert_eq!(shown.as_ref(), Some(pinned), "the PC showed another leaf");
        Ok(stream)
    }

    fn head(method: &str, path: &str, token: Option<&str>) -> String {
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {NAME}\r\nOrigin: {ORIGIN}\r\nContent-Type: application/json"
        );
        if let Some(token) = token {
            head.push_str("\r\nAuthorization: Bearer ");
            head.push_str(token);
        }
        head
    }

    /// One request: its status and JSON body, or status 0 when no TLS
    /// connection to the pinned leaf could be made.
    async fn ask(
        at: SocketAddr,
        pinned: &CertificateDer<'static>,
        head: &str,
        body: &str,
    ) -> (u16, serde_json::Value) {
        let Ok(mut stream) = pinned_stream(at, pinned).await else {
            return (0, serde_json::Value::Null);
        };
        let request = format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        if stream.write_all(request.as_bytes()).await.is_err() {
            return (0, serde_json::Value::Null);
        }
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

    /// A phone pairs at `at` with the QR's code, and the person allows it at
    /// the PC: its token and device id.
    async fn pair(
        serving: &Serving,
        pc: &Pc,
        at: SocketAddr,
        pinned: &CertificateDer<'static>,
    ) -> (String, String) {
        let seen = pc.cards.lock().unwrap().len();
        let asking = {
            let pinned = pinned.clone();
            tokio::spawn(async move {
                let body =
                    format!(r#"{{"code":"{CODE}","name":"Test phone","matchCode":"{MATCH}"}}"#);
                ask(at, &pinned, &head("POST", "/api/pair", None), &body).await
            })
        };
        let shown = card(pc, seen).await;
        assert_eq!(shown.mode, tls::APP);
        assert_eq!(shown.match_code, MATCH);
        assert!(serving.core.answer_pairing(&shown.id, true));
        let (status, body) = asking.await.expect("the phone's request");
        assert_eq!(status, 200, "{body}");
        (
            body["token"].as_str().expect("token").to_string(),
            body["deviceId"].as_str().expect("device").to_string(),
        )
    }

    /// Wait until nothing accepts on `at` any more.
    async fn closed(at: SocketAddr) {
        for _ in 0..500 {
            if tokio::net::TcpStream::connect(at).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{at} still accepts");
    }

    /// Wait until `at` can be bound again: the road before it let it go.
    async fn free(at: SocketAddr) {
        for _ in 0..500 {
            if std::net::TcpListener::bind(at).is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{at} is still held");
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    #[test]
    fn the_leaf_is_one_p256_server_leaf_for_the_app_name_valid_397_days_from_yesterday() {
        let now = since_epoch();
        let leaf = Identity::make(now).expect("a leaf");
        let der = leaf.cert.as_ref();
        let wanted: [(&str, &[u8]); 9] = [
            (
                "id-ecPublicKey",
                &[0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01],
            ),
            (
                "P-256",
                &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07],
            ),
            (
                "ecdsa-with-SHA256",
                &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02],
            ),
            (
                "serverAuth",
                &[0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01],
            ),
            ("keyUsage", &[0x06, 0x03, 0x55, 0x1d, 0x0f]),
            ("digitalSignature only", &[0x03, 0x02, 0x07, 0x80]),
            ("basicConstraints", &[0x06, 0x03, 0x55, 0x1d, 0x13]),
            (
                "not a CA: constraints with no cA",
                &[0x04, 0x02, 0x30, 0x00],
            ),
            ("the app name", NAME.as_bytes()),
        ];
        for (what, bytes) in wanted {
            assert!(contains(der, bytes), "{what} missing from the leaf");
        }
        assert!(leaf.serves_at(now));
        assert!(leaf.serves_at(now - SKEW + Duration::from_secs(60)));
        assert!(!leaf.serves_at(now - SKEW - Duration::from_secs(60)));
        assert!(leaf.serves_at(now - SKEW + VALIDITY - Duration::from_secs(60)));
        assert!(!leaf.serves_at(now - SKEW + VALIDITY + Duration::from_secs(60)));

        let kept = Identity::decode(&leaf.encode()).expect("the store's text reads back");
        assert_eq!(kept.cert, leaf.cert);
        assert_eq!(kept.key.as_slice(), leaf.key.as_slice());
        let other = Identity::make(now).expect("another leaf");
        let mixed = Identity {
            cert: leaf.cert.clone(),
            key: other.key,
        };
        assert!(!mixed.serves_at(now), "a key that is not the leaf's");
    }

    #[test]
    fn the_app_qr_is_strict_compact_json_naming_only_roads_a_phone_may_take() {
        let leaf = Identity::make(since_epoch()).expect("a leaf");
        let cert = STANDARD.encode(leaf.cert.as_ref());
        let direct = SocketAddrV4::new(STAND_IN, 50123);

        let both = payload(Some(direct), Some(RELAY_AT), &cert, CODE).expect("both roads");
        assert_eq!(
            both,
            format!(
                r#"{{"v":1,"direct":"10.0.0.2:50123","relay":"{RELAY_AT}","cert":"{cert}","code":"{CODE}"}}"#
            )
        );
        assert!(both.len() <= QR_MAX_BYTES && both.is_ascii());
        assert!(!both.contains(char::is_whitespace));
        assert_eq!(
            STANDARD.decode(&cert).expect("padded base64"),
            leaf.cert.as_ref()
        );
        let code = qrcode::QrCode::with_error_correction_level(&both, qrcode::EcLevel::M)
            .expect("a QR at level M");
        let qrcode::Version::Normal(version) = code.version() else {
            panic!("a micro QR");
        };
        assert!(
            version <= 25,
            "a QR of version {version} is too dense to scan"
        );
        assert!(super::super::qr_svg(&both).is_some());

        let direct_only = payload(Some(direct), None, &cert, CODE).expect("direct only");
        assert!(direct_only.starts_with(r#"{"v":1,"direct":"10.0.0.2:50123","cert":""#));
        let relay_only = payload(None, Some(RELAY_AT), &cert, CODE).expect("relay only");
        assert!(relay_only.starts_with(&format!(r#"{{"v":1,"relay":"{RELAY_AT}","cert":""#)));
        assert!(!relay_only.contains("null"));
        assert_eq!(payload(None, None, &cert, CODE), Err(road::LISTEN));

        for refused in [
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, 50123),
            SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 5), 50123),
            SocketAddrV4::new(Ipv4Addr::new(169, 254, 169, 254), 50123),
            SocketAddrV4::new(STAND_IN, 80),
        ] {
            assert_eq!(
                payload(Some(refused), None, &cert, CODE),
                Err(road::LISTEN),
                "{refused}"
            );
        }
        for refused in [
            "https://relay.example.com:24080",
            "relay.example.com:24080/phone",
            "user@relay.example.com:24080",
            "relay.example.com",
            "relay.example.com:80",
            "relay.example.com:024080",
            "relay.example.com:65536",
            "relay.example.com:24080\n",
            "*.example.com:24080",
            "[2001:db8::1]:24080",
            "localhost:24080",
            "relay.local:24080",
            "metadata.google.internal:24080",
            "127.0.0.1:24080",
            "10.0.0.2:24080",
            "169.254.169.254:24080",
            "100.64.0.1:24080",
            "198.51.100.7:24080",
        ] {
            assert!(!relay_ok(refused), "{refused:?}");
        }
        assert!(relay_ok("relay.example.com:443"));
        assert!(relay_ok("relay.example.com:65535"));
        for code in ["abcdefgh", "ABCDEFG1", "ABCDEFGHJ", "ABCDEFG"] {
            assert_eq!(payload(Some(direct), None, &cert, code), Err(QR), "{code}");
        }
        assert_eq!(
            payload(Some(direct), None, &"A".repeat(QR_MAX_BYTES), CODE),
            Err(QR)
        );
    }

    #[test]
    fn the_app_road_takes_private_peers_and_no_words_of_its_own() {
        assert!(tls::peer_allowed(tls::APP, IpAddr::from(STAND_IN)));
        assert!(tls::peer_allowed(
            tls::APP,
            IpAddr::from(Ipv4Addr::new(192, 168, 1, 20))
        ));
        assert!(!tls::peer_allowed(
            tls::APP,
            IpAddr::from(Ipv4Addr::new(203, 0, 113, 5))
        ));
        assert!(!tls::peer_allowed(
            tls::APP,
            "2001:db8::1".parse().expect("v6")
        ));
        assert_eq!(words_ok("", ""), Ok(()));
        assert_eq!(
            words_ok("https://phone.zeroide.invalid", ""),
            Err(road::ADDRESS)
        );
        assert_eq!(words_ok("", "10.0.0.2:50123"), Err(road::ADDRESS));
    }

    /// The whole road over real TLS on loopback: the phone trusts the QR's
    /// leaf alone, pairs only with the person's answer, finds no page, and
    /// after a PC restart reaches the same leaf on the same port with the
    /// same token. A revoked phone is refused at once and is gone from disk.
    #[tokio::test]
    async fn a_phone_pairs_once_and_comes_back_after_a_pc_restart_to_the_same_leaf() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        let roads = Roads::new();
        let home = home_in(dir.path(), &store, true, None);

        let serving = up(&roads, &home, &pc, true).expect("the person's start");
        let qr = scan(&serving);
        let pinned = pinned_of(&qr);
        let at = dialled(&qr);
        assert!(qr.get("relay").is_none());
        assert!(
            serving
                .app
                .as_ref()
                .is_some_and(|live| live.direct().is_some())
        );

        for page in [
            "/",
            "/pair",
            "/index.html",
            "/phone.js",
            "/manifest.webmanifest",
        ] {
            let answer = ask(at, &pinned, &head("GET", page, None), "").await;
            assert_eq!(answer.0, 404, "{page} was served on the app road");
        }
        let wrong_host = ask(
            at,
            &pinned,
            &format!("GET /api/status HTTP/1.1\r\nHost: {NAME}:{}", at.port()),
            "",
        )
        .await;
        assert_eq!(wrong_host.0, 421, "a Host with a port");

        let (token, device) = pair(&serving, &pc, at, &pinned).await;
        let written = std::fs::read_to_string(&home.path).expect("the book");
        assert!(!written.contains(&token), "the token itself was written");
        assert_eq!(book::load(&home.path).devices.len(), 1);
        assert!(book::load(&home.path).enabled);
        let status = ask(at, &pinned, &head("GET", "/api/status", Some(&token)), "").await;
        assert_eq!(status.0, 200, "{}", status.1);
        assert!(store.secret(IDENTITY_ACCOUNT).is_some());
        assert!(
            !written.contains(&qr["cert"].as_str().expect("cert")[..32]),
            "the leaf lives in the credential store, not the book"
        );

        // The window closes and opens again: a new process, the same disk
        // and credential store.
        assert!(matches!(roads.shut(), road::Off::Stopped(None)));
        assert!(book::load(&home.path).enabled, "closing is not an off");
        closed(at).await;
        free(at).await;
        let roads = Roads::new();
        let home = home_in(dir.path(), &store, true, None);
        assert!(book::load(&home.path).enabled);
        let serving = up(&roads, &home, &pc, false).expect("the restart's start");
        let again = scan(&serving);
        assert_eq!(again["cert"], qr["cert"], "a restart changed the leaf");
        assert_eq!(again["direct"], qr["direct"], "a restart moved the port");
        let status = ask(at, &pinned, &head("GET", "/api/status", Some(&token)), "").await;
        assert_eq!(status.0, 200, "the phone had to pair again: {}", status.1);

        serving.core.book.lock().unwrap().revoke(&device);
        home.persist(&serving.core).expect("the revoke is written");
        let refused = ask(at, &pinned, &head("GET", "/api/status", Some(&token)), "").await;
        assert_eq!(refused.0, 401);
        assert!(book::load(&home.path).devices.is_empty());
        roads.shut();
    }

    /// The person's off: the waiting pairing is refused and its card closed,
    /// every connection ends, a request in hand changes nothing, nothing
    /// resumes at the next start, and a later start trusts none of the
    /// phones from before.
    #[tokio::test]
    async fn the_persons_off_ends_every_road_and_no_start_brings_its_phones_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        let roads = Roads::new();
        let (relay, relay_port) = LoopRelay::bound();
        let home = home_in(
            dir.path(),
            &store,
            true,
            Some(Arc::clone(&relay) as Arc<dyn Remote>),
        );

        let serving = up(&roads, &home, &pc, true).expect("the person's start");
        let qr = scan(&serving);
        assert_eq!(
            qr["relay"], RELAY_AT,
            "a configured relay is named offline or not"
        );
        let pinned = pinned_of(&qr);
        let at = dialled(&qr);
        let relayed = SocketAddr::from((Ipv4Addr::LOCALHOST, relay_port));
        let (token, _) = pair(&serving, &pc, at, &pinned).await;
        let through = ask(
            relayed,
            &pinned,
            &head("GET", "/api/status", Some(&token)),
            "",
        )
        .await;
        assert_eq!(through.0, 200, "the relay serves the same leaf and core");
        assert!(serving.app.as_ref().is_some_and(|live| live.relay_online()));

        serving
            .core
            .pairing
            .lock()
            .unwrap()
            .issue_exact(CODE, 1_000);
        let seen = pc.cards.lock().unwrap().len();
        let waiting = {
            let pinned = pinned.clone();
            tokio::spawn(async move {
                let body = format!(r#"{{"code":"{CODE}","name":"Late","matchCode":"{MATCH}"}}"#);
                ask(at, &pinned, &head("POST", "/api/pair", None), &body).await
            })
        };
        let shown = card(&pc, seen).await;

        let mut disarmed = None;
        let off = roads.turn_off_with(|| disarmed = Some(home.disarm()));
        assert!(matches!(off, road::Off::Stopped(Some(ref id)) if *id == shown.id));
        assert_eq!(disarmed, Some(Ok(())));
        assert!(
            !serving.core.answer_pairing(&shown.id, true),
            "a card after off"
        );
        assert!(matches!(
            waiting.await.expect("the waiting phone").0,
            0 | 410
        ));

        let late = ask(at, &pinned, &head("GET", "/api/status", Some(&token)), "").await;
        assert!(
            matches!(late.0, 0 | 503),
            "a late connection was served: {late:?}"
        );
        let stop = Request {
            method: "POST".into(),
            path: "/api/cu/stop".into(),
            headers: vec![
                ("host".into(), NAME.into()),
                ("origin".into(), ORIGIN.into()),
                ("content-type".into(), "application/json".into()),
                ("authorization".into(), format!("Bearer {token}")),
            ],
            body: b"{}".to_vec(),
        };
        assert_eq!(serving.core.handle(pc.as_ref(), &stop).status, 503);
        closed(at).await;
        closed(relayed).await;

        let book = book::load(&home.path);
        assert!(!book.enabled && book.devices.is_empty(), "{book:?}");
        assert!(book.port.is_some(), "the port is kept for the next start");
        assert_eq!(serving.core.try_save().map_err(|_| ()), Err(()));
        assert_eq!(
            up(&roads, &home, &pc, false).err(),
            Some(road::CANCELLED),
            "a restart after off brought the road back"
        );

        free(at).await;
        let home = home_in(dir.path(), &store, true, None);
        let serving = up(&roads, &home, &pc, true).expect("the person's next start");
        let next = scan(&serving);
        assert_eq!(next["cert"], qr["cert"], "the leaf outlives an off");
        let stale = ask(at, &pinned, &head("GET", "/api/status", Some(&token)), "").await;
        assert_eq!(
            stale.0, 401,
            "a phone from before the off was trusted again"
        );
        roads.shut();
    }

    /// A leaf that expired is never served; a person's start makes a new
    /// one and forgets the phones that pinned the old. A store that cannot
    /// be read is never answered with a new leaf.
    #[tokio::test]
    async fn an_expired_or_unreadable_leaf_is_never_served_or_replaced_on_a_guess() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        let offset = Arc::new(AtomicU64::new(0));
        let mut home = home_in(dir.path(), &store, true, None);
        let ahead = Arc::clone(&offset);
        home.clock =
            Arc::new(move || since_epoch() + Duration::from_secs(ahead.load(Ordering::SeqCst)));

        let (first, fresh) = identity(&home, true).expect("a first leaf");
        assert!(fresh);
        let (kept, fresh) = identity(&home, false).expect("a restart's leaf");
        assert!(!fresh);
        assert_eq!(kept.cert, first.cert);

        let mut book = book::Book {
            enabled: true,
            ..book::Book::default()
        };
        book.pair("Old phone", "fixture-token-old", "d-old".into(), 1_000);
        book::save(&home.path, &book).expect("a book with a phone");

        offset.store(VALIDITY.as_secs(), Ordering::SeqCst);
        assert_eq!(
            identity(&home, false).err(),
            Some(road::CERTIFICATE),
            "an expired leaf"
        );
        let window: Arc<dyn Window> = Arc::clone(&pc) as Arc<dyn Window>;
        assert_eq!(
            open(&home, Arc::clone(&window), false).err(),
            Some(road::CERTIFICATE)
        );
        let opened = open(&home, window, true).expect("the person's start");
        let renewed = opened
            .serving
            .app
            .as_ref()
            .map(|live| live.cert.clone())
            .expect("an app road");
        assert_ne!(renewed, STANDARD.encode(first.cert.as_ref()));
        assert!(
            opened.serving.core.book.lock().unwrap().devices.is_empty(),
            "a phone that pinned the old leaf was carried to the new one"
        );
        drop(opened);

        let before = store.secret(IDENTITY_ACCOUNT);
        store.fail(SecretOperation::Read, SecretStoreErrorKind::Unavailable);
        assert_eq!(identity(&home, true).err(), Some(road::CERTIFICATE));
        assert_eq!(identity(&home, false).err(), Some(road::CERTIFICATE));
        store.allow(SecretOperation::Read);
        assert_eq!(
            store.secret(IDENTITY_ACCOUNT),
            before,
            "the kept leaf was replaced"
        );
    }

    /// A change in trust the book cannot write ends the trust: the book is
    /// removed, and when it cannot be, the leaf leaves the store so no
    /// restart serves the road.
    #[test]
    fn a_change_the_book_cannot_keep_ends_the_trust_instead() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let home = home_in(dir.path(), &store, true, None);
        identity(&home, true).expect("a leaf");
        let book = book::Book {
            enabled: true,
            port: Some(50123),
            ..book::Book::default()
        };
        book::save(&home.path, &book).expect("a book");
        let core = Core::app(
            home.path.clone(),
            book.clone(),
            Arc::clone(&home.saving),
            home.pair_wait,
        );
        // Its staging file cannot be cleared: the write fails, the book goes.
        std::fs::create_dir(home.path.with_extension("json.tmp")).expect("a blocking dir");
        assert_eq!(home.persist(&core), Err(UNSAVED.to_string()));
        assert!(
            !home.path.exists(),
            "a book that could not be written stayed"
        );
        assert!(store.secret(IDENTITY_ACCOUNT).is_some());

        // The book is a folder: neither written nor removed, so the leaf goes.
        let stuck = dir.path().join("stuck");
        std::fs::create_dir(&stuck).expect("a folder");
        let home = Home {
            path: stuck.clone(),
            ..home_in(dir.path(), &store, true, None)
        };
        let core = Core::app(stuck, book, Arc::clone(&home.saving), home.pair_wait);
        assert_eq!(home.persist(&core), Err(UNSAVED.to_string()));
        assert!(store.secret(IDENTITY_ACCOUNT).is_none());
        assert_eq!(identity(&home, false).err(), Some(road::CERTIFICATE));
    }

    /// A hand-run bridge for the phone app's own tests, on loopback only:
    /// it serves the road with a memory credential store in a scratch
    /// folder, writes the QR's text to `ZEROIDE_APP_SMOKE_QR`, and allows
    /// every pairing — the only place anything allows one without a person.
    /// The QR names the direct seat as a private stand-in that the bridge
    /// dials on loopback. It serves `ZEROIDE_APP_SMOKE_SECS` seconds, 120 by
    /// default:
    ///
    /// `ZEROIDE_APP_SMOKE_QR=/abs/qr.json cargo test -p zerocode-shell app_smoke -- --ignored`
    #[tokio::test]
    #[ignore = "hand-run: serves a phone app's test bridge on loopback"]
    async fn app_smoke_serves_a_test_bridge_on_loopback() {
        let Some(out) = std::env::var_os("ZEROIDE_APP_SMOKE_QR") else {
            return;
        };
        let seconds = std::env::var("ZEROIDE_APP_SMOKE_SECS")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(120_u64);
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        let roads = Roads::new();
        let home = home_in(dir.path(), &store, true, None);
        let serving = up(&roads, &home, &pc, true).expect("the road");
        serving
            .core
            .pairing
            .lock()
            .unwrap()
            .issue_exact(CODE, 1_000);
        let live = serving.app.as_ref().expect("an app road");
        std::fs::write(&out, live.payload(CODE).expect("a QR")).expect("the QR file");
        let until = std::time::Instant::now() + Duration::from_secs(seconds);
        let mut seen = 0;
        while std::time::Instant::now() < until {
            let cards: Vec<Card> = pc.cards.lock().unwrap()[seen..].to_vec();
            seen += cards.len();
            for shown in cards {
                serving.core.answer_pairing(&shown.id, true);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        roads.turn_off();
    }
}
