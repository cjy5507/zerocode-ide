//! The phone app's road: the ZeroIDE Mobile app on the person's phone reaches
//! this PC directly on one private LAN address, on this PC's own Tailscale
//! address while Tailscale already runs here, through the operator's relay,
//! or any of them — every connection plain TCP, then TLS end to end with one
//! leaf this PC made for itself.
//!
//! The leaf is ECDSA P-256 for `phone.zeroide.invalid`, made once and kept:
//! its key in the OS credential store, never on disk or in a reply. The QR
//! carries the leaf itself, the phone trusts that one certificate and nothing
//! else, and the relay carries ciphertext it can neither read nor forge.
//! The tailnet seat is a road of its own beside the LAN's (`app_tailnet.rs`):
//! a pairing through it goes on only for a device Tailscale names as this
//! PC's owner's.
//!
//! Unlike the LAN and relay seats, what a phone pairs here is written down
//! (`phone-link-app.json`, this user's alone): an ordinary restart brings the
//! road back with its phones, its port and the same leaf. The book is held
//! to a seal in the credential store ([`Seal`]), so a book changed by hand
//! or put back from before a revoke starts nothing and trusts nobody. A
//! start that finds no sign the window closed on the book — a crash, or a
//! change in trust the book could not record — brings each phone back
//! waiting for the person to allow it again at this PC. The person's off
//! ends all of it — nothing resumes, and no phone it paired opens anything
//! again — and a change in trust the book cannot record ends the trust
//! rather than leave the old book to restore it.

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
use zerocode_shell_state::credential_store::{
    SecretStanding, SecretStoreError, SecretStoreErrorKind, VerifiedSecretError,
    VerifiedSecretStore,
};
use zeroize::Zeroizing;

use super::app_tailnet;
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
/// The app API's level, as an authorized status names it: a phone app whose
/// bundled screens know another level can tell before it acts.
pub(super) const PROTOCOL: u8 = 1;
/// What a person's change in trust answers when the book could not keep it.
/// The road stops trusting its phones, but a disk and a store that took no
/// write cannot promise that no later start finds them again.
pub(super) const UNSAVED: &str = "phone_link_book_unsaved: this PC could not write that down, so its phone app pairings stopped for now; a later start may find them again";
/// What allowing a waiting phone again answers when the book could not keep
/// it: the phone still waits.
pub(super) const STILL_WAITING: &str = "phone_link_book_unsaved: this PC could not write that down, so the phone still waits to be allowed again";
/// What allowing a phone again answers for any phone the phone app's road
/// does not hold waiting: no such phone, one allowed already, or another
/// road's.
pub(super) const NOT_WAITING: &str =
    "phone_link_device_not_waiting: that phone does not wait to be allowed again";

const BOOK_FILE: &str = "phone-link-app.json";
/// The leaf and its key, in the credential store under the link's service.
const IDENTITY_ACCOUNT: &str = "app-tls-p256";
/// The book's seal, beside the leaf.
const SEAL_ACCOUNT: &str = "app-book-seal";
/// What a seal the store will not delete is written over with: every
/// book's seal is 64 hex characters, so no book matches this one.
const VOID_SEAL: &str = "void";
/// The most a QR's text may hold.
const QR_MAX_BYTES: usize = 1600;
/// What a QR that could not be made answers.
const QR: &str = "qr";
/// How often the direct seat asks whether this machine's private address
/// came, went or changed.
const LAN_RECHECK: Duration = Duration::from_secs(20);
/// How often the tailnet seat reads Tailscale again: whether this machine's
/// Tailscale address or its owner came, went or changed.
const TAILNET_RECHECK: Duration = Duration::from_secs(60);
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

/// Where the tailnet seat binds, the address the QR names for it, and the
/// Tailscale user who owns this machine, whose devices alone pair through
/// it. Bind and name are this machine's own Tailscale address on a PC; a
/// test binds loopback and names a stand-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Tailnet {
    bind: Ipv4Addr,
    named: Ipv4Addr,
    owner: i64,
}

/// This machine on the tailnet now, as Tailscale says it; each call one
/// bounded read of the installed CLI.
type FindTailnet = Arc<dyn Fn() -> Option<Tailnet> + Send + Sync>;
/// `tailscale whois --json` for a peer's address, or why it was not read.
type WhoIs = Arc<dyn Fn(Ipv4Addr) -> Result<serde_json::Value, String> + Send + Sync>;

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
/// writes take, the credential store, and how it finds the LAN, the
/// tailnet, the relay and the time.
pub(super) struct Home {
    path: PathBuf,
    /// Taken by every write of the book — each start's core's and the
    /// person's off — so no write of a closed core lands after the off.
    saving: Arc<Mutex<()>>,
    secrets: Arc<dyn Fn() -> VerifiedSecretStore + Send + Sync>,
    lan: FindLan,
    tailnet: FindTailnet,
    whois: WhoIs,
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
    should_resume(&book::load(&home.path))
}

fn should_resume(book: &book::Book) -> bool {
    book.enabled && !book.devices.is_empty()
}

/// Check both items before requesting either password, off the UI thread.
#[cfg(target_os = "macos")]
pub(super) fn keychain_ready() -> bool {
    super::keychain::may_resume(&[IDENTITY_ACCOUNT, SEAL_ACCOUNT])
}

/// The person's off, written down: the book stops asking for the road and
/// forgets its phones, and its seal ends whatever the book says now.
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
            tailnet: Arc::new(|| {
                app_tailnet::own().map(|own| Tailnet {
                    bind: own.ip,
                    named: own.ip,
                    owner: own.owner,
                })
            }),
            whois: Arc::new(app_tailnet::whois),
            relay: Arc::new(|| {
                super::app_relay::Relay::configured()
                    .map(|relay| relay.map(|relay| Arc::new(relay) as Arc<dyn Remote>))
            }),
            clock: Arc::new(since_epoch),
            pair_wait: super::server::PAIR_WAIT,
        }
    }

    /// A change in trust the person made — a phone revoked, a grant given or
    /// taken back — written down, and what it gives given only once written
    /// ([`Core::try_save_change`]). When the book cannot be written the trust
    /// ends instead — in this run, and on disk as far as the disk and the
    /// store let it ([`Self::end_trust`]) — and the change answers
    /// [`UNSAVED`].
    pub(super) fn persist_change(
        &self,
        core: &Core,
        change: impl Fn(&mut book::Book),
    ) -> Result<(), String> {
        let Err(error) = core.try_save_change(change) else {
            return Ok(());
        };
        if let Ok(mut book) = core.book.lock() {
            book.devices.clear();
        }
        if error
            .get_ref()
            .is_some_and(|cause| cause.is::<SecretStoreError>())
        {
            // The running seal already requires reapproval after a crash.
            // Remove the book, but never delete secrets after a refused read.
            let _ = std::fs::remove_file(&self.path);
        } else {
            self.end_trust();
        }
        Err(UNSAVED.to_string())
    }

    /// The book as a test changed it, written as a person's change is
    /// ([`Self::persist_change`]).
    #[cfg(test)]
    pub(super) fn persist(&self, core: &Core) -> Result<(), String> {
        self.persist_change(core, |_| {})
    }

    /// Under the book's write lock, so no write of the closed core lands
    /// after it: the book stops asking for the road and forgets every phone
    /// and grant. The port is kept for the next start. The seal goes first,
    /// whatever the book reads as now — one blank, damaged or gone at the
    /// off may be put back after it — so no copy of the book from before the
    /// off matches it; when the seal cannot go, the leaf does, unless the
    /// store answers that it holds no seal. A store that cannot answer, a
    /// locked or an unavailable one, tells nothing either way. A book that
    /// asks for nothing is left as it is, so a second off changes nothing.
    fn disarm(&self) -> Result<(), String> {
        let _saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let secrets = (self.secrets)();
        let unsealed = secrets.delete(SEAL_ACCOUNT).is_ok()
            || secrets.standing(SEAL_ACCOUNT) == SecretStanding::Missing
            || secrets.delete(IDENTITY_ACCOUNT).is_ok();
        let mut book = book::load(&self.path);
        if book.enabled || !book.devices.is_empty() {
            book.enabled = false;
            book.devices.clear();
            if book::save(&self.path, &book).is_err() {
                self.end_trust();
                return Err(UNSAVED.to_string());
            }
        }
        if unsealed {
            Ok(())
        } else {
            Err(UNSAVED.to_string())
        }
    }

    /// The book could not be written: it is removed and its seal with it, so
    /// the next start finds nothing to resume and no copy of the book put
    /// back trusts a phone. The seal is gone only when the store answers its
    /// delete as done and then answers that it holds no seal: the macOS
    /// keychain store answers as done a delete the keychain refused, and a
    /// store that cannot answer tells nothing. A seal that may stay is
    /// written over with one no book matches. When the seal may stay, or the
    /// book stays, the leaf leaves the credential store, and no later start
    /// serves the road until the person turns it on again. Only when nothing
    /// can be deleted and nothing written may a later start find the book
    /// and its seal as they were: unless the window closed on that book, its
    /// phones come back waiting for the person at this PC ([`open`]).
    pub(super) fn end_trust(&self) {
        let secrets = (self.secrets)();
        let unsealed = secrets.delete(SEAL_ACCOUNT).is_ok()
            && secrets.standing(SEAL_ACCOUNT) == SecretStanding::Missing;
        if !unsealed {
            let _ = secrets.write(SEAL_ACCOUNT, Zeroizing::new(VOID_SEAL.to_string()));
        }
        let removed = match std::fs::remove_file(&self.path) {
            Ok(()) => true,
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        };
        if !(unsealed && removed) {
            let _ = secrets.delete(IDENTITY_ACCOUNT);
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
/// that one. A person's start makes a new leaf when none is kept or the
/// kept one has less than [`RENEW_AHEAD`] left — but never
/// when the store cannot be read now, for it may hold the leaf the phones
/// know.
fn identity(home: &Home, asked: bool) -> Result<(Identity, bool), &'static str> {
    let secrets = (home.secrets)();
    let now = (home.clock)();
    let wanted = if asked { now + RENEW_AHEAD } else { now };
    match secrets.read(IDENTITY_ACCOUNT) {
        Ok(text) => {
            let kept = Identity::decode(&text).ok_or(road::CERTIFICATE)?;
            if kept.serves_at(wanted) {
                return Ok((kept, false));
            }
        }
        Err(VerifiedSecretError::Missing) => {}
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

/// What vouches for the phone app's book: the SHA-256 of the trust the book
/// holds — whether a restart serves, its port, the relay the person turned
/// it on with, its phones and their grants — with this PC's leaf, kept in
/// the OS credential store and changed there before the book is. A book it
/// does not match starts nothing and trusts no phone: a row typed in, a
/// grant, an "on" or a relay set by hand, a leaf it was not sealed with, or
/// a copy from before a revoke or an off. A phone's last-seen time is no
/// part of it, so a phone that only reads never reaches the store. A write
/// while the road serves seals the book as one a start brings back with
/// every phone waiting for the person to allow it again at this PC; only
/// the window's clean exit seals a book that names a phone as one whose
/// phones come back as they were ([`Self::close`]), so a book a crash or a
/// close cut short left, or one a change in trust the store refused left
/// behind, lets no phone read or act until the person allows it.
pub(super) struct Seal {
    secrets: Arc<dyn Fn() -> VerifiedSecretStore + Send + Sync>,
    /// The leaf, base64 DER.
    leaf: String,
    /// What the store holds now, as this road last read or wrote it.
    held: Mutex<Option<String>>,
}

#[derive(Serialize)]
struct Sealed<'a> {
    v: u8,
    leaf: &'a str,
    book: &'a book::Book,
}

impl Seal {
    /// The seal the store holds, for a road that serves `leaf`. A store that
    /// cannot be read now is `tls-certificate`: no start judges the book on
    /// a guess, and none discards it on one.
    fn read(home: &Home, leaf: &str) -> Result<Self, &'static str> {
        let held = match (home.secrets)().read(SEAL_ACCOUNT) {
            Ok(text) => Some(String::from(text.as_str())),
            Err(VerifiedSecretError::Missing) => None,
            Err(_) => return Err(road::CERTIFICATE),
        };
        Ok(Self {
            secrets: Arc::clone(&home.secrets),
            leaf: leaf.to_string(),
            held: Mutex::new(held),
        })
    }

    /// The seal of `book`; `None` when it cannot be written out, which no
    /// seal matches. A book that names a phone is sealed apart when the
    /// window closes on it (`closed`); a phone's wait to be allowed again is
    /// part of its book.
    fn digest(&self, book: &book::Book, closed: bool) -> Option<String> {
        let mut trust = book.clone();
        trust.https_port = None;
        for device in &mut trust.devices {
            device.last_seen_ms = 0;
        }
        let text = serde_json::to_string(&Sealed {
            v: if closed && !trust.devices.is_empty() {
                2
            } else {
                1
            },
            leaf: &self.leaf,
            book: &trust,
        })
        .ok()?;
        Some(book::token_hash(&text))
    }

    /// Whether the store's seal vouches for `book`, sealed while its road
    /// served or as the window closed on it.
    fn vouches_for(&self, book: &book::Book) -> bool {
        self.holds(book, false) || self.holds(book, true)
    }

    /// Whether the store's seal is `book`'s, as the window closed on it
    /// (`closed`) or as a write while its road serves leaves it.
    fn holds(&self, book: &book::Book, closed: bool) -> bool {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.is_some() && *held == self.digest(book, closed)
    }

    /// Seal `book` before it is written, unless the store holds its seal
    /// already. Refusing access clears the in-memory seal, so a clean exit
    /// cannot endorse an uncommitted change. Leave both native items alone.
    pub(super) fn commit(&self, book: &book::Book) -> std::io::Result<()> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let digest = self.digest(book, false);
        if digest.is_some() && *held == digest {
            return Ok(());
        }
        *held = None;
        let digest = digest.ok_or_else(|| std::io::Error::other("the phone app book's seal"))?;
        (self.secrets)()
            .write(SEAL_ACCOUNT, Zeroizing::new(digest.clone()))
            .map_err(|_| {
                std::io::Error::other(SecretStoreError::new(SecretStoreErrorKind::Unavailable))
            })?;
        *held = Some(digest);
        Ok(())
    }

    /// The window closes the road on `book`: the seal its road wrote for
    /// `book` while it served gives way to the one a start brings its
    /// phones back under as they were. No other seal is sealed again —
    /// none, a failed one, or one of a book changed since — and a seal the
    /// store does not take stays as it was: the next start brings each
    /// phone back waiting for the person at this PC.
    pub(super) fn close(&self, book: &book::Book) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let (Some(serving), Some(closed)) = (self.digest(book, false), self.digest(book, true))
        else {
            return;
        };
        if held.as_ref() != Some(&serving) || closed == serving {
            return;
        }
        if (self.secrets)()
            .write(SEAL_ACCOUNT, Zeroizing::new(closed.clone()))
            .is_ok()
        {
            *held = Some(closed);
        }
    }
}

/// A road that serves, as its status and QR read it.
pub(super) struct Live {
    /// The leaf, base64 DER, as the QR carries it.
    cert: String,
    /// The direct seat's port, kept across restarts; the tailnet seat's too.
    port: Option<u16>,
    /// The direct seat's address as the QR names it, while it is bound.
    direct: Mutex<Option<SocketAddrV4>>,
    /// The tailnet seat, as the QR names it and with its owner, while it is
    /// bound.
    tailnet: Mutex<Option<Tailnet>>,
    relay: Option<Arc<dyn Remote>>,
    lan: FindLan,
    find_tailnet: FindTailnet,
    whois: WhoIs,
    /// Held while Tailscale is asked about a pairing's peer: one question at
    /// a time, however many connections ask.
    asking: Arc<tokio::sync::Semaphore>,
}

impl Live {
    pub(super) fn direct(&self) -> Option<SocketAddrV4> {
        *self.direct.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_direct(&self, at: Option<SocketAddrV4>) {
        *self.direct.lock().unwrap_or_else(PoisonError::into_inner) = at;
    }

    /// The tailnet seat's address as the QR names it, while it is bound.
    pub(super) fn tailnet(&self) -> Option<SocketAddrV4> {
        let port = self.port?;
        self.tailnet_seat()
            .map(|seat| SocketAddrV4::new(seat.named, port))
    }

    fn tailnet_seat(&self) -> Option<Tailnet> {
        *self.tailnet.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_tailnet(&self, seat: Option<Tailnet>) {
        *self.tailnet.lock().unwrap_or_else(PoisonError::into_inner) = seat;
    }

    /// The relay reaches the operator's relay server now.
    pub(super) fn relay_online(&self) -> bool {
        self.relay.as_ref().is_some_and(|relay| relay.online())
    }

    /// The QR's text for pairing `code`: the direct and tailnet seats while
    /// they are bound, and the relay whenever one is configured, online or
    /// not.
    pub(super) fn payload(&self, code: &str) -> Result<String, &'static str> {
        payload(
            self.direct(),
            self.tailnet(),
            self.relay.as_ref().map(|relay| relay.address()),
            &self.cert,
            code,
        )
    }

    /// The routes an authorized status names, so a paired phone follows the
    /// direct seat to a new address and learns a road its QR left out: the
    /// QR's roads, on the QR's rules. Never the leaf, a code or a token.
    pub(super) fn routes(&self) -> Routes {
        Routes {
            direct: self
                .direct()
                .filter(|at| direct_ok(*at))
                .map(|at| at.to_string()),
            tailnet: self
                .tailnet()
                .filter(|at| tailnet_ok(*at))
                .map(|at| at.to_string()),
            relay: self
                .relay
                .as_ref()
                .map(|relay| relay.address())
                .filter(|at| relay_ok(at))
                .map(str::to_string),
        }
    }
}

/// `appRoutes`: a road that is not there is left out, never `null`.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct Routes {
    #[serde(skip_serializing_if = "Option::is_none")]
    direct: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tailnet: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    relay: Option<String>,
}

#[derive(Serialize)]
struct Payload<'a> {
    v: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    direct: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tailnet: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    relay: Option<&'a str>,
    cert: &'a str,
    code: &'a str,
}

/// The app QR's text: compact JSON with the roads a phone may take, this
/// PC's leaf and the pairing code. A road that is not a private direct seat,
/// a tailnet seat on this PC's own Tailscale address or a public relay is
/// left out, and with none of them there is no QR.
fn payload(
    direct: Option<SocketAddrV4>,
    tailnet: Option<SocketAddrV4>,
    relay: Option<&str>,
    cert: &str,
    code: &str,
) -> Result<String, &'static str> {
    let direct = direct.filter(|at| direct_ok(*at)).map(|at| at.to_string());
    let tailnet = tailnet
        .filter(|at| tailnet_ok(*at))
        .map(|at| at.to_string());
    let relay = relay.filter(|at| relay_ok(at));
    if direct.is_none() && tailnet.is_none() && relay.is_none() {
        return Err(road::LISTEN);
    }
    if code.len() != book::CODE_LEN || !code.bytes().all(|byte| book::CODE_ALPHABET.contains(&byte))
    {
        return Err(QR);
    }
    let text = serde_json::to_string(&Payload {
        v: 1,
        direct,
        tailnet,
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

/// A tailnet seat a phone may be sent to: an address Tailscale assigns its
/// nodes, never a LAN, public or metadata one, and a port of 1024 or more.
fn tailnet_ok(at: SocketAddrV4) -> bool {
    app_tailnet::assigned(*at.ip()) && at.port() >= 1024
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

type TailnetBound = (std::net::TcpListener, Tailnet);

/// The tailnet seat on `port` at this machine's own Tailscale address —
/// that one address, never all of them.
fn bind_tailnet(seat: Tailnet, port: u16) -> Option<TailnetBound> {
    let listener = std::net::TcpListener::bind(SocketAddrV4::new(seat.bind, port)).ok()?;
    listener.set_nonblocking(true).ok()?;
    Some((listener, seat))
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
    /// The store holds the seal a write of the book leaves while it serves.
    sealed: bool,
}

/// Open the road for a person's start (`asked`) or a restart. A relay
/// configured wrong is `tls-address`; a leaf or seal that cannot be read, or
/// a leaf that cannot be made, is `tls-certificate`; a person's start with no
/// private address to bind, no tailnet seat and no relay is `tls-listen`. A
/// restart serves even with none — the direct seat binds once a private
/// address comes, the tailnet seat once Tailscale runs — but never a book
/// its seal does not vouch for, nor through a relay the person did not turn
/// it on with (`tls-cancelled`). A phone comes back with its grants only
/// with a book the window closed on ([`Seal::close`]); with any other, each
/// phone waits for the person to allow it again at this PC
/// ([`Core::reapprove`]), and its token opens nothing until then. Tailscale
/// is read only past those checks, and a Tailscale that cannot be read or
/// bound leaves the other roads as they are.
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
    if !asked && !should_resume(&book) {
        return Err(road::CANCELLED);
    }
    let (identity, fresh) = identity(home, asked)?;
    let cert = STANDARD.encode(identity.cert.as_ref());
    let seal = Seal::read(home, &cert)?;
    let vouched = seal.vouches_for(&book);
    let relay_at = relay.as_ref().map(|relay| relay.address().to_string());
    // Only a book its seal vouches for comes back by itself, and only
    // through the relay the person turned it on with.
    if !(asked || vouched && book.relay == relay_at) {
        return Err(road::CANCELLED);
    }
    // A book the person turned off, or one its seal does not vouch for,
    // trusts nobody, and no phone that pinned an earlier leaf is carried to
    // a new one.
    if !book.enabled || fresh || !vouched {
        book.devices.clear();
    }
    // A phone comes back with its grants only from a book the window closed
    // on: after a crash, or a change in trust the store refused, each phone
    // waits for the person at this PC, and the wait is sealed with the book
    // before the road serves.
    if !seal.holds(&book, true) {
        book.hold_for_reapproval();
    }
    book.https_port = None;
    book.relay = relay_at;
    let (port, first) = seat(home, book.port, asked);
    let first_tailnet =
        port.and_then(|port| (home.tailnet)().and_then(|at| bind_tailnet(at, port)));
    if asked && first.is_none() && first_tailnet.is_none() && relay.is_none() {
        return Err(road::LISTEN);
    }
    book.port = port;
    let sealed = seal.holds(&book, false);
    let acceptor = identity.acceptor()?;
    let live = Arc::new(Live {
        cert,
        port,
        direct: Mutex::new(first.as_ref().map(|(_, named)| *named)),
        tailnet: Mutex::new(first_tailnet.as_ref().map(|(_, at)| *at)),
        relay,
        lan: Arc::clone(&home.lan),
        find_tailnet: Arc::clone(&home.tailnet),
        whois: Arc::clone(&home.whois),
        asking: Arc::new(tokio::sync::Semaphore::new(1)),
    });
    let core = Arc::new(Core::app(
        home.path.clone(),
        book,
        Arc::clone(&home.saving),
        home.pair_wait,
        Arc::clone(&live),
        seal,
    ));
    let task = Box::pin(serve(
        Arc::clone(&live),
        first,
        first_tailnet,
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
        sealed,
    })
}

impl Opened {
    /// Serve on `start`. A person's start writes the road down as it begins,
    /// and so does a restart whose store holds another seal than the one its
    /// book is served under — the window's close, or a book whose phones
    /// came back waiting — so no seal it began from outlives the start, and
    /// a crash of this run leaves no sign that the window closed. One whose
    /// book cannot be written does not begin (`tls-listen`).
    pub(super) fn finish(self, roads: &Roads, start: u64) -> Result<(), &'static str> {
        let Self {
            serving,
            task,
            asked,
            port,
            sealed,
        } = self;
        let core = Arc::clone(&serving.core);
        roads.finish_app(start, serving, task, || {
            if !asked && sealed {
                return Ok(());
            }
            if asked && let Ok(mut book) = core.book.lock() {
                book.enabled = true;
                book.port = port;
            }
            core.try_save().map_err(|_| road::LISTEN)
        })
    }
}

/// The road's whole work: the direct seat, the tailnet seat and the relay
/// together, so that dropping it — the person's off, the window closing —
/// ends all of them and every connection any holds.
async fn serve(
    live: Arc<Live>,
    first: Option<Bound>,
    first_tailnet: Option<TailnetBound>,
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
    let tailnet = serve_tailnet(
        &live,
        first_tailnet,
        acceptor.clone(),
        Arc::clone(&core),
        Arc::clone(&window),
    );
    match live.relay.clone() {
        Some(relay) => {
            let relayed = relay.run(acceptor, core, window);
            tokio::join!(direct, tailnet, relayed);
        }
        None => {
            tokio::join!(direct, tailnet);
        }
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

/// Serve the tailnet seat on the direct seat's port at this machine's own
/// Tailscale address, while Tailscale runs here for an owner; bound again
/// when the address or its owner comes, goes or changes.
async fn serve_tailnet(
    live: &Arc<Live>,
    mut first: Option<TailnetBound>,
    acceptor: tokio_rustls::TlsAcceptor,
    core: Arc<Core>,
    window: Arc<dyn Window>,
) {
    let Some(port) = live.port else {
        return;
    };
    loop {
        let bound = match first.take() {
            Some(bound) => Some(bound),
            None => look(live).await.and_then(|at| bind_tailnet(at, port)),
        };
        let Some((listener, at)) = bound else {
            tokio::time::sleep(TAILNET_RECHECK).await;
            continue;
        };
        live.set_tailnet(Some(at));
        let ended = tokio::select! {
            () = accept_tailnet(
                listener,
                acceptor.clone(),
                Arc::clone(live),
                Arc::clone(&core),
                Arc::clone(&window),
            ) => true,
            () = left(live, at) => false,
        };
        live.set_tailnet(None);
        if ended {
            tokio::time::sleep(TAILNET_RECHECK).await;
        }
    }
}

/// One read of Tailscale, off the async threads. A road dropped while it
/// reads drops its answer, and binds nothing.
async fn look(live: &Live) -> Option<Tailnet> {
    let find = Arc::clone(&live.find_tailnet);
    tokio::task::spawn_blocking(move || find())
        .await
        .ok()
        .flatten()
}

/// Ends once Tailscale no longer gives this machine `at`, for its owner.
async fn left(live: &Live, at: Tailnet) {
    loop {
        tokio::time::sleep(TAILNET_RECHECK).await;
        if look(live).await != Some(at) {
            return;
        }
    }
}

/// Accept on the tailnet seat. A peer at an address Tailscale does not
/// assign is dropped before any TLS, and so is one past the connection
/// limit; the rest finish a handshake in time and reach the phone router,
/// where a pairing first waits on [`vouch`]. Ending this ends every
/// connection it holds.
async fn accept_tailnet(
    listener: std::net::TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
    live: Arc<Live>,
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
                let Some(peer) = app_tailnet::peer(peer.ip()) else {
                    continue;
                };
                let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
                    continue;
                };
                let acceptor = acceptor.clone();
                let core = Arc::clone(&core);
                let window = Arc::clone(&window);
                let check = vouch(Arc::clone(&live), peer);
                connections.spawn(async move {
                    let handshake =
                        tokio::time::timeout(road::HANDSHAKE_WAIT, acceptor.accept(stream));
                    if let Ok(Ok(stream)) = handshake.await {
                        super::server::serve_vouched(stream, core, window, check).await;
                    }
                    drop(permit);
                });
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

/// What a pairing through the tailnet seat waits on before it spends the
/// code or reaches the person: Tailscale, read again now, still gives this
/// machine the seat's address for the same owner, and names `peer` — the
/// connection's own peer, never a header — a device of that owner's own
/// ([`app_tailnet::vouches`]). One question at a time, held until its CLI
/// returns; a pairing that finds one asked already is `busy`, and any doubt
/// is `owner`.
fn vouch(live: Arc<Live>, peer: Ipv4Addr) -> super::server::Vouch {
    Box::pin(async move {
        let Ok(asking) = Arc::clone(&live.asking).try_acquire_owned() else {
            return Err((429, "busy"));
        };
        let Some(at) = live.tailnet_seat() else {
            return Err((403, "owner"));
        };
        let (find, whois) = (Arc::clone(&live.find_tailnet), Arc::clone(&live.whois));
        let vouched = tokio::task::spawn_blocking(move || {
            let _asking = asking;
            find() == Some(at)
                && whois(peer).is_ok_and(|said| app_tailnet::vouches(&said, peer, at.owner))
        })
        .await
        .unwrap_or(false);
        if vouched { Ok(()) } else { Err((403, "owner")) }
    })
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use zerocode_shell_state::credential_store::{
        MemorySecretStore, SecretOperation, SecretProtection, SecretResult, SecretStanding,
        SecretStore, SecretStoreError, SecretStoreErrorKind, UnavailableSecretStore,
    };

    use super::super::server::{AnswerOutcome, PaneView, Request, StatusView, UNCONFIRMED_MS};
    use super::super::{Active, Link, change_trust};
    use super::*;

    /// The private address the tests' QR names for the direct seat, which
    /// the tests' phone — like the phone app's own test bridge — dials on
    /// loopback.
    const STAND_IN: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 2);
    /// This PC's own Tailscale address as the tests' Tailscale names it; the
    /// tests' phone dials the tailnet seat on loopback too.
    const TAILNET_AT: Ipv4Addr = Ipv4Addr::new(100, 101, 102, 103);
    /// The Tailscale user the tests' PC belongs to.
    const OWNER: i64 = 42;
    const CODE: &str = "ABCDEFGH";
    const MATCH: &str = "123456";
    const RELAY_AT: &str = "relay.example.com:24080";
    /// A phone's token that a test writes into a book itself.
    const PHONE_TOKEN: &str = "fixture-token-phone";
    const PHONE: &str = "d-phone";
    /// A second phone's token that a test writes into a book: one that
    /// answers and approves no bot.
    const ANSWERER_TOKEN: &str = "fixture-token-answerer";
    const ANSWERER: &str = "d-answerer";

    type BookChange<R> = fn(&mut book::Book) -> R;

    /// This PC, as a test reads it: the pairing cards it was shown, the
    /// ones closed, and how far its clock has moved past 1 s.
    #[derive(Default)]
    struct Pc {
        cards: Mutex<Vec<Card>>,
        closed: Mutex<Vec<String>>,
        later: AtomicI64,
    }

    #[derive(Debug, Clone)]
    struct Card {
        id: String,
        mode: String,
        match_code: String,
    }

    impl Window for Pc {
        fn now_ms(&self) -> i64 {
            1_000 + self.later.load(Ordering::SeqCst)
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

    /// A relay the person configured that never reaches its server: the
    /// road names it, offline, and nothing comes through it.
    struct DownRelay(&'static str);

    impl Remote for DownRelay {
        fn address(&self) -> &str {
            self.0
        }
        fn online(&self) -> bool {
            false
        }
        fn run(
            &self,
            _acceptor: tokio_rustls::TlsAcceptor,
            _core: Arc<Core>,
            _window: Arc<dyn Window>,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(std::future::pending())
        }
    }

    /// A home in `dir` with `store` for its credential store, the LAN as the
    /// stand-in on loopback (or none), no Tailscale, and `relay`.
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
            tailnet: Arc::new(|| None::<Tailnet>),
            whois: Arc::new(|_: Ipv4Addr| Err::<serde_json::Value, String>("tailscale".into())),
            relay: Arc::new(move || Ok::<_, &'static str>(relay.clone())),
            clock: Arc::new(since_epoch),
            pair_wait: Duration::from_secs(5),
        }
    }

    /// What the tests' Tailscale CLI answers, and what it was asked: its
    /// `status --json` and, for each peer address `whois --json` is asked
    /// about, a node of `who` at that very address. It reads nothing real.
    struct FakeTailscale {
        status: Mutex<serde_json::Value>,
        who: Mutex<Who>,
        looks: AtomicU64,
        asked: Mutex<Vec<Ipv4Addr>>,
    }

    /// Whose node `whois` names.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Who {
        Owner,
        Tagged,
        Foreign,
        /// The CLI fails: not running, no match, out of time.
        Fails,
        /// A node that does not hold the peer's address.
        Elsewhere,
    }

    impl FakeTailscale {
        fn running() -> Arc<Self> {
            Arc::new(Self {
                status: Mutex::new(serde_json::json!({
                    "BackendState": "Running",
                    "Self": {
                        "DNSName": "pc.example.test.",
                        "UserID": OWNER,
                        "TailscaleIPs": [TAILNET_AT.to_string(), "fd7a:115c:a1e0::1"]
                    },
                    "User": { "42": { "ID": OWNER, "LoginName": "owner@example.test" } }
                })),
                who: Mutex::new(Who::Owner),
                looks: AtomicU64::new(0),
                asked: Mutex::new(Vec::new()),
            })
        }

        fn whois(&self, peer: Ipv4Addr) -> Result<serde_json::Value, String> {
            self.asked.lock().unwrap().push(peer);
            let who = *self.who.lock().unwrap();
            let held = match who {
                Who::Elsewhere => "100.101.102.105/32".to_string(),
                _ => format!("{peer}/32"),
            };
            let (user, tags) = match who {
                Who::Owner | Who::Elsewhere => (OWNER, serde_json::json!([])),
                Who::Tagged => (OWNER, serde_json::json!(["tag:phone"])),
                Who::Foreign => (7, serde_json::json!([])),
                Who::Fails => return Err("tailscale: no match for IP".into()),
            };
            Ok(serde_json::json!({
                "Node": { "User": user, "Tags": tags, "Addresses": [held] },
                "UserProfile": { "ID": user, "LoginName": "someone@example.test" }
            }))
        }
    }

    /// [`home_in`] with no LAN and no relay, and `tailscale` for the CLI:
    /// its tailnet seat binds loopback and names [`TAILNET_AT`].
    fn tailnet_home(
        dir: &Path,
        store: &Arc<MemorySecretStore>,
        tailscale: &Arc<FakeTailscale>,
    ) -> Home {
        let (looked, asked) = (Arc::clone(tailscale), Arc::clone(tailscale));
        Home {
            tailnet: Arc::new(move || {
                looked.looks.fetch_add(1, Ordering::SeqCst);
                let status = looked.status.lock().unwrap().clone();
                app_tailnet::of_status(&status).map(|own| Tailnet {
                    bind: Ipv4Addr::LOCALHOST,
                    named: own.ip,
                    owner: own.owner,
                })
            }),
            whois: Arc::new(move |peer| asked.whois(peer)),
            ..home_in(dir, store, false, None)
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

    /// A request to the app road as the phone app sends it, without TLS.
    fn api(method: &str, path: &str, token: &str) -> Request {
        Request {
            method: method.into(),
            path: path.into(),
            headers: vec![
                ("host".into(), NAME.into()),
                ("origin".into(), ORIGIN.into()),
                ("content-type".into(), "application/json".into()),
                ("authorization".into(), format!("Bearer {token}")),
            ],
            body: Vec::new(),
        }
    }

    /// An authorized status from `core`: its status and its JSON.
    fn status_of(core: &Core, pc: &Pc, token: &str) -> (u16, serde_json::Value) {
        let answer = core.handle(pc, &api("GET", "/api/status", token));
        let json = serde_json::from_slice(&answer.body).unwrap_or(serde_json::Value::Null);
        (answer.status, json)
    }

    /// The person turns the road on, allows a phone that holds
    /// [`PHONE_TOKEN`] and may answer, and the window closes: the book a
    /// restart finds, sealed.
    fn start_with_phone(home: &Home, pc: &Arc<Pc>) {
        let roads = Roads::new();
        let serving = up(&roads, home, pc, true).expect("the person's start");
        {
            let mut book = serving.core.book.lock().unwrap();
            book.pair("Phone", PHONE_TOKEN, PHONE.into(), 1_000);
            assert!(book.set_can_answer(PHONE, true));
        }
        home.persist(&serving.core).expect("the pairing is written");
        roads.shut();
    }

    /// [`start_with_phone`], with that phone allowed to approve bots as well
    /// and a second, [`ANSWERER_TOKEN`]'s, allowed to answer: the window
    /// closes on both.
    fn start_with_approver(home: &Home, pc: &Arc<Pc>) {
        let roads = Roads::new();
        let serving = up(&roads, home, pc, true).expect("the person's start");
        {
            let mut book = serving.core.book.lock().unwrap();
            book.pair("Phone", PHONE_TOKEN, PHONE.into(), 1_000);
            assert!(book.set_can_answer(PHONE, true));
            assert!(book.set_can_approve_bots(PHONE, true));
            book.pair("Answerer", ANSWERER_TOKEN, ANSWERER.into(), 1_000);
            assert!(book.set_can_answer(ANSWERER, true));
        }
        home.persist(&serving.core).expect("the grants are written");
        roads.shut();
    }

    /// What the bot approval list tells `token`'s phone: its status, and
    /// whether the phone may answer and approve bots.
    fn grants(core: &Core, pc: &Pc, token: &str) -> (u16, bool, bool) {
        let answer = core.handle(pc, &api("GET", "/api/bots/approvals", token));
        let json: serde_json::Value =
            serde_json::from_slice(&answer.body).unwrap_or(serde_json::Value::Null);
        (
            answer.status,
            json["canAnswer"] == true,
            json["canApproveBots"] == true,
        )
    }

    /// `token`'s phone allows a bot's waiting approval, as the phone app
    /// sends it: the status and its error word. A phone the PC lets approve
    /// reaches the window, which holds no such approval (`404 not-found`).
    fn approve(core: &Core, pc: &Pc, token: &str) -> (u16, String) {
        let mut request = api("POST", "/api/bots/approvals/resolve", token);
        request.body = br#"{"approvalId":"approval-1","decision":"allow_once"}"#.to_vec();
        let answer = core.handle(pc, &request);
        let json: serde_json::Value =
            serde_json::from_slice(&answer.body).unwrap_or(serde_json::Value::Null);
        let word = json["error"].as_str().unwrap_or_default().to_string();
        (answer.status, word)
    }

    /// This PC as a phone's request finds it, an hour after the phones were
    /// last seen: an answer and a stop go through, and every read or act a
    /// request reaches here is counted.
    #[derive(Default)]
    struct Asked {
        reached: AtomicU64,
    }

    impl Asked {
        fn reach(&self) {
            self.reached.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl Window for Asked {
        fn now_ms(&self) -> i64 {
            1_000 + 60 * 60 * 1000
        }
        fn status(&self) -> StatusView {
            self.reach();
            StatusView {
                version: "9.9.9".into(),
                name: "Fixture".into(),
            }
        }
        fn panes(&self) -> Vec<PaneView> {
            self.reach();
            Vec::new()
        }
        fn answer_question(
            &self,
            _pane_id: &str,
            _question_id: &str,
            _selections: Vec<zerocode_core::ask::AskSelection>,
        ) -> AnswerOutcome {
            self.reach();
            AnswerOutcome::Answered
        }
        fn bot_approvals(&self) -> Vec<crate::bots_runtime::BotApproval> {
            self.reach();
            Vec::new()
        }
        fn real_device_in_use(&self) -> bool {
            self.reach();
            false
        }
        fn stop_computer_use(&self) -> bool {
            self.reach();
            true
        }
    }

    /// Every request the phone app makes with its token, each with a body
    /// its route takes.
    const EVERY_REQUEST: [(&str, &str, &str); 12] = [
        ("GET", "/api/status", ""),
        ("GET", "/api/panes", ""),
        ("POST", "/api/workspaces", r#"{"action":"catalog"}"#),
        (
            "POST",
            "/api/panes/history",
            r#"{"pane":"term-1","seat":"test"}"#,
        ),
        (
            "POST",
            "/api/assistant",
            r#"{"action":"read","key":"test"}"#,
        ),
        (
            "POST",
            "/api/panes/answer",
            r#"{"paneId":"term-1","questionId":"0123456789abcdef","selections":[{"indices":[0],"other":""}]}"#,
        ),
        ("GET", "/api/bots/approvals", ""),
        (
            "POST",
            "/api/bots/approvals/resolve",
            r#"{"approvalId":"approval-1","decision":"allow_once"}"#,
        ),
        (
            "POST",
            "/api/push/subscribe",
            r#"{"endpoint":"https://push.example.test/send/1","keys":{"p256dh":"fixture-p256dh","auth":"fixture-auth"}}"#,
        ),
        ("POST", "/api/push/unsubscribe", "{}"),
        (
            "POST",
            "/api/cu/instruct",
            r#"{"pane":"term-1","instructKey":"fixture-key","target":"pc","text":"hello","requestId":"request-1"}"#,
        ),
        ("POST", "/api/cu/stop", "{}"),
    ];

    /// What `token`'s phone is answered for each of [`EVERY_REQUEST`]: the
    /// request, its status and its body.
    fn answers(core: &Core, window: &dyn Window, token: &str) -> Vec<(String, u16, String)> {
        EVERY_REQUEST
            .iter()
            .map(|(method, path, body)| {
                let mut request = api(method, path, token);
                request.body = body.as_bytes().to_vec();
                let answer = core.handle(window, &request);
                (
                    format!("{method} {path}"),
                    answer.status,
                    String::from_utf8_lossy(&answer.body).into_owned(),
                )
            })
            .collect()
    }

    /// `token`'s phone waits for the person at this PC to allow it again:
    /// every request it makes is refused with that one word and nothing
    /// more, nothing is read for it or done in its name, and none of it
    /// moves its last-seen time or writes the book.
    fn waits(core: &Core, home: &Home, token: &str, what: &str) {
        let window = Asked::default();
        let book = core.book.lock().unwrap().clone();
        let written = std::fs::read(&home.path).ok();
        let refused: Vec<(String, u16, String)> = EVERY_REQUEST
            .iter()
            .map(|(method, path, _)| {
                (
                    format!("{method} {path}"),
                    403,
                    r#"{"error":"reapproval-required"}"#.to_string(),
                )
            })
            .collect();
        assert_eq!(answers(core, &window, token), refused, "{what}");
        assert_eq!(
            window.reached.load(Ordering::SeqCst),
            0,
            "{what}: a request reached the window"
        );
        assert_eq!(
            *core.book.lock().unwrap(),
            book,
            "{what}: a request changed the book"
        );
        assert_eq!(
            std::fs::read(&home.path).ok(),
            written,
            "{what}: a request wrote the book"
        );
    }

    /// What a phone that only reads is answered for each of
    /// [`EVERY_REQUEST`], by status and error word.
    const READ_ONLY: [(&str, u16, &str); EVERY_REQUEST.len()] = [
        ("GET /api/status", 200, ""),
        ("GET /api/panes", 200, ""),
        ("POST /api/workspaces", 403, "start-not-allowed"),
        ("POST /api/panes/history", 403, "review-not-allowed"),
        ("POST /api/assistant", 403, "assistant-not-allowed"),
        ("POST /api/panes/answer", 403, "read-only"),
        ("GET /api/bots/approvals", 200, ""),
        ("POST /api/bots/approvals/resolve", 403, "read-only"),
        ("POST /api/push/subscribe", 409, "push-unsupported"),
        ("POST /api/push/unsubscribe", 409, "push-unsupported"),
        ("POST /api/cu/instruct", 403, "instruct-not-allowed"),
        ("POST /api/cu/stop", 403, "instruct-not-allowed"),
    ];

    /// What `token`'s phone is answered for each of [`EVERY_REQUEST`], by
    /// status and error word, as [`READ_ONLY`] reads them.
    fn words(core: &Core, token: &str) -> Vec<(String, u16, String)> {
        answers(core, &Asked::default(), token)
            .into_iter()
            .map(|(asked, status, body)| {
                let json: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                let word = json["error"].as_str().unwrap_or_default().to_string();
                (asked, status, word)
            })
            .collect()
    }

    /// A restart's open of the book in `dir`, binding nothing: its core, or
    /// the word it did not open with.
    fn restart(
        dir: &Path,
        store: &Arc<MemorySecretStore>,
        relay: Option<Arc<dyn Remote>>,
    ) -> Result<Arc<Core>, &'static str> {
        let window: Arc<dyn Window> = Arc::new(Pc::default());
        open(&home_in(dir, store, false, relay), window, false)
            .map(|opened| Arc::clone(&opened.serving.core))
    }

    #[test]
    fn boot_skips_the_store_when_off_or_unpaired() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home {
            secrets: Arc::new(|| panic!("boot read the credential store")),
            ..home_in(dir.path(), &Arc::default(), false, None)
        };
        let mut book = book::Book {
            enabled: true,
            ..book::Book::default()
        };
        for enabled in [true, false] {
            if !enabled {
                book.pair("Phone", PHONE_TOKEN, PHONE.into(), 1_000);
                assert!(should_resume(&book));
                book.enabled = false;
            }
            book::save(&home.path, &book).unwrap();
            assert!(!should_resume(&book::load(&home.path)));
            assert_eq!(
                open(&home, Arc::new(Pc::default()), false).err(),
                Some(road::CANCELLED)
            );
        }
    }

    #[test]
    fn an_unchanged_seal_skips_the_store_even_at_an_unpaired_close() {
        let store = Arc::new(MemorySecretStore::default());
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path(), &store, false, None);
        let mut seal = Seal::read(&home, "leaf").unwrap();
        let book = book::Book {
            enabled: true,
            ..book::Book::default()
        };
        seal.commit(&book).unwrap();
        seal.secrets = Arc::new(|| panic!("an unchanged digest reached the store"));
        seal.commit(&book).unwrap();
        seal.close(&book);
    }

    #[test]
    fn a_refused_seal_read_never_deletes_the_seal_or_leaf() {
        for kind in [
            SecretStoreErrorKind::AccessDenied,
            SecretStoreErrorKind::Unavailable,
        ] {
            let store = Arc::new(MemorySecretStore::default());
            let dir = tempfile::tempdir().unwrap();
            let home = home_in(dir.path(), &store, false, None);
            store.write(IDENTITY_ACCOUNT, b"kept").unwrap();
            store.write(SEAL_ACCOUNT, b"original").unwrap();
            let seal = Seal::read(&home, "leaf").unwrap();
            store.fail(SecretOperation::Read, kind);
            assert!(seal.commit(&book::Book::default()).is_err());
            assert_eq!(store.secret(SEAL_ACCOUNT), Some(b"original".to_vec()));
            assert_eq!(store.secret(IDENTITY_ACCOUNT), Some(b"kept".to_vec()));
        }
    }

    /// A phone app core that writes `book` to `path`, sealed in `home`'s
    /// store under the leaf kept there, serving nothing.
    fn core_on(home: &Home, path: PathBuf, book: book::Book) -> Core {
        let (kept, _) = identity(home, false).expect("a kept leaf");
        let cert = STANDARD.encode(kept.cert.as_ref());
        let seal = Seal::read(home, &cert).expect("a readable store");
        let live = Arc::new(Live {
            cert,
            port: book.port,
            direct: Mutex::new(None),
            tailnet: Mutex::new(None),
            relay: None,
            lan: Arc::clone(&home.lan),
            find_tailnet: Arc::clone(&home.tailnet),
            whois: Arc::clone(&home.whois),
            asking: Arc::new(tokio::sync::Semaphore::new(1)),
        });
        Core::app(
            path,
            book,
            Arc::clone(&home.saving),
            home.pair_wait,
            live,
            seal,
        )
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

        let both = payload(Some(direct), None, Some(RELAY_AT), &cert, CODE).expect("both roads");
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

        let direct_only = payload(Some(direct), None, None, &cert, CODE).expect("direct only");
        assert!(direct_only.starts_with(r#"{"v":1,"direct":"10.0.0.2:50123","cert":""#));
        let relay_only = payload(None, None, Some(RELAY_AT), &cert, CODE).expect("relay only");
        assert!(relay_only.starts_with(&format!(r#"{{"v":1,"relay":"{RELAY_AT}","cert":""#)));
        assert!(!relay_only.contains("null"));
        assert_eq!(payload(None, None, None, &cert, CODE), Err(road::LISTEN));

        for refused in [
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, 50123),
            SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 5), 50123),
            SocketAddrV4::new(Ipv4Addr::new(169, 254, 169, 254), 50123),
            SocketAddrV4::new(STAND_IN, 80),
        ] {
            assert_eq!(
                payload(Some(refused), None, None, &cert, CODE),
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
            assert_eq!(
                payload(Some(direct), None, None, &cert, code),
                Err(QR),
                "{code}"
            );
        }
        assert_eq!(
            payload(Some(direct), None, None, &"A".repeat(QR_MAX_BYTES), CODE),
            Err(QR)
        );

        // The tailnet seat sits between the direct seat and the relay, and
        // stands alone too; the three still make a QR a phone can scan.
        let tailnet = SocketAddrV4::new(TAILNET_AT, 50123);
        let all =
            payload(Some(direct), Some(tailnet), Some(RELAY_AT), &cert, CODE).expect("three roads");
        assert_eq!(
            all,
            format!(
                r#"{{"v":1,"direct":"10.0.0.2:50123","tailnet":"100.101.102.103:50123","relay":"{RELAY_AT}","cert":"{cert}","code":"{CODE}"}}"#
            )
        );
        assert!(all.len() <= QR_MAX_BYTES && !all.contains("null"));
        let code = qrcode::QrCode::with_error_correction_level(&all, qrcode::EcLevel::M)
            .expect("a QR of three roads at level M");
        let qrcode::Version::Normal(version) = code.version() else {
            panic!("a micro QR");
        };
        assert!(
            version <= 25,
            "a QR of three roads at version {version} is too dense to scan"
        );
        assert!(super::super::qr_svg(&all).is_some());
        let tailnet_only = payload(None, Some(tailnet), None, &cert, CODE).expect("tailnet only");
        assert!(tailnet_only.starts_with(r#"{"v":1,"tailnet":"100.101.102.103:50123","cert":""#));
        for refused in [
            SocketAddrV4::new(STAND_IN, 50123),
            SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 20), 50123),
            SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 5), 50123),
            SocketAddrV4::new(Ipv4Addr::new(169, 254, 169, 254), 50123),
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, 50123),
            SocketAddrV4::new(Ipv4Addr::new(100, 100, 100, 100), 50123),
            SocketAddrV4::new(Ipv4Addr::new(100, 115, 92, 7), 50123),
            SocketAddrV4::new(Ipv4Addr::new(100, 128, 0, 1), 50123),
            SocketAddrV4::new(TAILNET_AT, 1023),
        ] {
            assert_eq!(
                payload(None, Some(refused), None, &cert, CODE),
                Err(road::LISTEN),
                "{refused} was named a tailnet seat"
            );
        }
        assert_eq!(
            payload(Some(tailnet), None, None, &cert, CODE),
            Err(road::LISTEN),
            "a Tailscale address was named a LAN seat"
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
        assert!(
            !tls::peer_allowed(tls::APP, IpAddr::from(TAILNET_AT)),
            "the direct seat took a tailnet peer"
        );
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
        assert!(
            book::load(&home.path).devices.is_empty(),
            "a phone was written down before its first status"
        );
        let status = ask(at, &pinned, &head("GET", "/api/status", Some(&token)), "").await;
        assert_eq!(status.0, 200, "{}", status.1);
        let written = std::fs::read_to_string(&home.path).expect("the book");
        assert!(!written.contains(&token), "the token itself was written");
        assert_eq!(book::load(&home.path).devices.len(), 1);
        assert!(book::load(&home.path).enabled);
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
        let core = core_on(&home, home.path.clone(), book.clone());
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
        let core = core_on(&home, stuck, book);
        assert_eq!(home.persist(&core), Err(UNSAVED.to_string()));
        assert!(store.secret(IDENTITY_ACCOUNT).is_none());
        assert_eq!(identity(&home, false).err(), Some(road::CERTIFICATE));
    }

    /// A book changed by hand — a row typed in with both grants, a grant set
    /// on a real phone, an "on" no person pressed — or a seal gone from the
    /// store brings no road back at a restart, and the person's next start
    /// trusts none of its phones. The book as the PC wrote it comes back,
    /// whatever its phones' last-seen times say.
    #[tokio::test]
    async fn a_row_a_grant_or_an_on_set_by_hand_brings_nothing_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_phone(&home_in(dir.path(), &store, true, None), &pc);
        let path = dir.path().join(BOOK_FILE);
        let written = std::fs::read(&path).expect("the book");
        let core = restart(dir.path(), &store, None).expect("an ordinary restart");
        assert_eq!(
            status_of(&core, &pc, PHONE_TOKEN).0,
            200,
            "a restart lost the phone"
        );
        drop(core);

        let mut typed = book::load(&path);
        typed.pair("Typed", "fixture-token-typed", "d-typed".into(), 1_000);
        assert!(typed.set_can_answer("d-typed", true));
        assert!(typed.set_can_approve_bots("d-typed", true));
        book::save(&path, &typed).expect("a typed row");
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED),
            "a typed row brought the road back"
        );

        let mut granted = book::load(&path);
        assert!(granted.revoke("d-typed"));
        assert!(granted.set_can_approve_bots(PHONE, true));
        book::save(&path, &granted).expect("a grant set by hand");
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED),
            "a grant set by hand brought the road back"
        );

        std::fs::write(&path, &written).expect("the book as written");
        let mut seen = book::load(&path);
        seen.devices[0].last_seen_ms = 99_000;
        book::save(&path, &seen).expect("a later last seen");
        let core = restart(dir.path(), &store, None).expect("a phone seen later");
        assert_eq!(status_of(&core, &pc, PHONE_TOKEN).0, 200);
        drop(core);

        let other = tempfile::tempdir().expect("tempdir");
        let unsealed = Arc::new(MemorySecretStore::default());
        identity(&home_in(other.path(), &unsealed, false, None), true).expect("a leaf");
        let mut armed = book::Book {
            enabled: true,
            port: Some(50123),
            ..book::Book::default()
        };
        armed.pair("Typed", "fixture-token-typed", "d-typed".into(), 1_000);
        book::save(&other.path().join(BOOK_FILE), &armed).expect("an on set by hand");
        assert_eq!(
            restart(other.path(), &unsealed, None).err(),
            Some(road::CANCELLED),
            "an on no person pressed started the road"
        );

        std::fs::write(&path, &written).expect("the book as written");
        assert!(store.delete(SEAL_ACCOUNT).is_ok());
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED),
            "a book with no seal brought the road back"
        );
        let window: Arc<dyn Window> = Arc::clone(&pc) as Arc<dyn Window>;
        let opened = open(&home_in(dir.path(), &store, true, None), window, true)
            .expect("the person's start");
        assert_eq!(
            status_of(&opened.serving.core, &pc, PHONE_TOKEN).0,
            401,
            "a phone of a book with no seal was trusted"
        );
    }

    /// A copy of the book put back from before a revoke, or from before the
    /// person's off, brings no road back and no phone it named.
    #[tokio::test]
    async fn a_copy_of_the_book_from_before_a_revoke_or_an_off_restores_no_phone() {
        const KEPT: &str = "fixture-token-kept";
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        let home = home_in(dir.path(), &store, true, None);
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, true).expect("the person's start");
        {
            let mut book = serving.core.book.lock().unwrap();
            book.pair("Kept", KEPT, "d-kept".into(), 1_000);
            book.pair("Revoked", PHONE_TOKEN, PHONE.into(), 1_000);
        }
        home.persist(&serving.core).expect("two phones written");
        let before_revoke = std::fs::read(&home.path).expect("the book");
        assert!(serving.core.book.lock().unwrap().revoke(PHONE));
        home.persist(&serving.core).expect("the revoke is written");
        let revoked = std::fs::read(&home.path).expect("the book");
        roads.shut();

        std::fs::write(&home.path, &before_revoke).expect("the copy from before");
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED),
            "a copy from before the revoke brought the road back"
        );
        std::fs::write(&home.path, &revoked).expect("the book as the revoke left it");
        let core = restart(dir.path(), &store, None).expect("the book as written");
        assert_eq!(status_of(&core, &pc, KEPT).0, 200);
        assert_eq!(status_of(&core, &pc, PHONE_TOKEN).0, 401);
        drop(core);

        let roads = Roads::new();
        let home = home_in(dir.path(), &store, false, None);
        up(&roads, &home, &pc, false).expect("a restart");
        let mut disarmed = None;
        let off = roads.turn_off_with(|| disarmed = Some(home.disarm()));
        assert!(matches!(off, road::Off::Stopped(None)));
        assert_eq!(disarmed, Some(Ok(())));
        assert!(
            store.secret(SEAL_ACCOUNT).is_none(),
            "the off left the seal in the store"
        );
        std::fs::write(&home.path, &revoked).expect("the copy from before the off");
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED),
            "a copy from before the off brought the road back"
        );
        let window: Arc<dyn Window> = Arc::clone(&pc) as Arc<dyn Window>;
        let opened = open(&home_in(dir.path(), &store, true, None), window, true)
            .expect("the person's next start");
        assert_eq!(
            status_of(&opened.serving.core, &pc, KEPT).0,
            401,
            "a phone from before the off was trusted again"
        );
    }

    /// The person's off ends the seal whatever the book reads as at that
    /// moment — blank, empty, damaged or gone — so a copy of the book put
    /// back after it brings no road back and no phone. A second off finds
    /// no seal and changes nothing more, and the leaf outlives both.
    #[tokio::test]
    async fn an_off_while_the_book_reads_blank_or_missing_still_ends_every_copy() {
        let blanks: [(&str, Option<&[u8]>); 4] = [
            ("blank", Some(b"{}".as_slice())),
            ("empty", Some(b"".as_slice())),
            ("damaged", Some(br#"{"enabled":tr"#.as_slice())),
            ("missing", None),
        ];
        for (what, blank) in blanks {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = Arc::new(MemorySecretStore::default());
            let pc = Arc::new(Pc::default());
            start_with_phone(&home_in(dir.path(), &store, true, None), &pc);
            let home = home_in(dir.path(), &store, false, None);
            let copy = std::fs::read(&home.path).expect("the sealed book");
            let leaf = store.secret(IDENTITY_ACCOUNT).expect("the leaf");
            match blank {
                Some(bytes) => std::fs::write(&home.path, bytes).expect("a blanked book"),
                None => std::fs::remove_file(&home.path).expect("a removed book"),
            }

            assert_eq!(home.disarm(), Ok(()), "an off on a {what} book");
            assert!(
                store.secret(SEAL_ACCOUNT).is_none(),
                "an off on a {what} book left the seal"
            );
            assert_eq!(home.disarm(), Ok(()), "a second off on a {what} book");
            assert_eq!(
                store.secret(IDENTITY_ACCOUNT),
                Some(leaf),
                "an off on a {what} book cost the leaf"
            );

            std::fs::write(&home.path, &copy).expect("the copy put back");
            assert_eq!(
                restart(dir.path(), &store, None).err(),
                Some(road::CANCELLED),
                "a copy put back after an off on a {what} book brought the road back"
            );
            let window: Arc<dyn Window> = Arc::clone(&pc) as Arc<dyn Window>;
            let opened = open(&home_in(dir.path(), &store, true, None), window, true)
                .expect("the person's next start");
            assert_eq!(
                status_of(&opened.serving.core, &pc, PHONE_TOKEN).0,
                401,
                "a phone from before an off on a {what} book was trusted again"
            );
        }
    }

    /// A credential store that keeps what `0` keeps but cannot delete the
    /// book's seal.
    #[derive(Debug)]
    struct SealStuck(Arc<MemorySecretStore>);

    impl SecretStore for SealStuck {
        fn protection(&self) -> SecretProtection {
            self.0.protection()
        }
        fn standing(&self, account: &str) -> SecretStanding {
            self.0.standing(account)
        }
        fn read(&self, account: &str) -> SecretResult<Vec<u8>> {
            self.0.read(account)
        }
        fn write(&self, account: &str, secret: &[u8]) -> SecretResult<()> {
            self.0.write(account, secret)
        }
        fn delete(&self, account: &str) -> SecretResult<()> {
            if account == SEAL_ACCOUNT {
                return Err(SecretStoreError::new(SecretStoreErrorKind::Unavailable));
            }
            self.0.delete(account)
        }
    }

    /// An off on a blank book whose seal cannot leave the store takes the
    /// leaf instead, so a copy put back still trusts nobody; an off that can
    /// take neither says so rather than answer as if the pairings ended.
    #[tokio::test]
    async fn an_off_on_a_blank_book_that_cannot_take_the_seal_takes_the_leaf_or_says_so() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_phone(&home_in(dir.path(), &store, true, None), &pc);
        let path = dir.path().join(BOOK_FILE);
        let copy = std::fs::read(&path).expect("the sealed book");
        std::fs::write(&path, b"{}").expect("a blanked book");

        store.fail(SecretOperation::Delete, SecretStoreErrorKind::Unavailable);
        assert_eq!(
            home_in(dir.path(), &store, false, None).disarm(),
            Err(UNSAVED.to_string()),
            "an off that took neither the seal nor the leaf answered as if it had"
        );
        store.allow(SecretOperation::Delete);

        let stuck: Arc<dyn SecretStore> = Arc::new(SealStuck(Arc::clone(&store)));
        let home = Home {
            secrets: Arc::new(move || VerifiedSecretStore::with_store(Arc::clone(&stuck))),
            ..home_in(dir.path(), &store, false, None)
        };
        assert_eq!(home.disarm(), Ok(()));
        assert!(
            store.secret(IDENTITY_ACCOUNT).is_none(),
            "an off whose seal stayed kept the leaf"
        );
        std::fs::write(&path, &copy).expect("the copy put back");
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CERTIFICATE),
            "a copy put back served without its leaf"
        );
        let window: Arc<dyn Window> = Arc::clone(&pc) as Arc<dyn Window>;
        let opened = open(&home_in(dir.path(), &store, true, None), window, true)
            .expect("the person's next start");
        assert_eq!(
            status_of(&opened.serving.core, &pc, PHONE_TOKEN).0,
            401,
            "a phone of the old leaf was trusted again"
        );
    }

    /// An off holds where the store says it holds no seal, though it cannot
    /// delete: on a machine that never turned the phone app on, and after an
    /// earlier off took the seal, when the leaf the phones know stays. A
    /// store that cannot say whether it holds a seal, or one that holds the
    /// seal of a book, still answers that the off was not written down.
    #[tokio::test]
    async fn an_off_holds_where_the_store_says_no_seal_stands_and_says_so_where_one_may() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let home = home_in(dir.path(), &store, false, None);
        store.fail(SecretOperation::Delete, SecretStoreErrorKind::AccessDenied);
        store.fail(SecretOperation::Probe, SecretStoreErrorKind::AccessDenied);
        assert_eq!(
            home.disarm(),
            Err(UNSAVED.to_string()),
            "a locked store that could not say whether it held a seal"
        );
        store.allow(SecretOperation::Probe);
        assert_eq!(
            home.disarm(),
            Ok(()),
            "an off on a machine that never used the phone app answered as unsaved"
        );
        store.allow(SecretOperation::Delete);

        let pc = Arc::new(Pc::default());
        start_with_phone(&home_in(dir.path(), &store, true, None), &pc);
        let leaf = store.secret(IDENTITY_ACCOUNT).expect("the leaf");
        assert_eq!(home.disarm(), Ok(()));
        let stuck: Arc<dyn SecretStore> = Arc::new(SealStuck(Arc::clone(&store)));
        let stuck_home = Home {
            secrets: Arc::new(move || VerifiedSecretStore::with_store(Arc::clone(&stuck))),
            ..home_in(dir.path(), &store, false, None)
        };
        assert_eq!(
            stuck_home.disarm(),
            Ok(()),
            "an off after the seal was gone answered as unsaved"
        );
        assert_eq!(
            store.secret(IDENTITY_ACCOUNT),
            Some(leaf),
            "an off with no seal to take cost the leaf"
        );

        start_with_phone(&home_in(dir.path(), &store, true, None), &pc);
        assert!(
            store.secret(SEAL_ACCOUNT).is_some(),
            "the start sealed no book"
        );
        store.fail(SecretOperation::Delete, SecretStoreErrorKind::AccessDenied);
        store.fail(SecretOperation::Probe, SecretStoreErrorKind::AccessDenied);
        assert_eq!(
            home.disarm(),
            Err(UNSAVED.to_string()),
            "a locked store that holds a seal"
        );
        store.allow(SecretOperation::Probe);
        assert_eq!(
            home.disarm(),
            Err(UNSAVED.to_string()),
            "a store that holds a seal it cannot delete"
        );
        store.allow(SecretOperation::Delete);
    }

    /// An off whose credential store is unavailable still writes the book
    /// off, but it can take neither the seal of a book sealed before nor the
    /// leaf, and that store cannot say that no seal stands: the off answers
    /// that it was not written down, and a second off answers so again.
    #[tokio::test]
    async fn an_off_with_an_unavailable_credential_store_writes_the_book_off_and_says_so() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_phone(&home_in(dir.path(), &store, true, None), &pc);
        let path = dir.path().join(BOOK_FILE);
        let sealed = book::load(&path);
        assert!(
            sealed.enabled && !sealed.devices.is_empty() && store.secret(SEAL_ACCOUNT).is_some(),
            "the start wrote no sealed book naming a phone"
        );
        let none: Arc<dyn SecretStore> = Arc::new(UnavailableSecretStore);
        let home = Home {
            secrets: Arc::new(move || VerifiedSecretStore::with_store(Arc::clone(&none))),
            ..home_in(dir.path(), &store, false, None)
        };
        assert_eq!(
            home.disarm(),
            Err(UNSAVED.to_string()),
            "an off whose store was unavailable answered as if it took the seal"
        );
        let left = book::load(&path);
        assert!(
            !left.enabled && left.devices.is_empty(),
            "the off left the book asking for the road or naming a phone"
        );
        assert_eq!(
            home.disarm(),
            Err(UNSAVED.to_string()),
            "a second off whose store was unavailable answered as if it took the seal"
        );
    }

    /// A change in trust whose write fails ends the trust with the book's
    /// seal, even when the change left the seal as it was: a copy of the
    /// book put back afterwards brings no road back and no phone, and the
    /// leaf stays.
    #[tokio::test]
    async fn a_change_that_cannot_be_written_leaves_no_seal_for_a_copy_of_the_book() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_phone(&home_in(dir.path(), &store, true, None), &pc);
        let path = dir.path().join(BOOK_FILE);
        let copy = std::fs::read(&path).expect("the sealed book");
        let core = restart(dir.path(), &store, None).expect("an ordinary restart");
        let staging = path.with_extension("json.tmp");
        std::fs::create_dir(&staging).expect("a blocking dir");
        // A grant to send work lives in memory alone: its change seals
        // nothing new.
        assert!(core.book.lock().unwrap().set_can_instruct(PHONE, true));
        let home = home_in(dir.path(), &store, false, None);
        assert_eq!(home.persist(&core), Err(UNSAVED.to_string()));
        assert!(!path.exists(), "a book that could not be written stayed");
        assert!(
            store.secret(SEAL_ACCOUNT).is_none(),
            "a change that could not be written left the seal"
        );
        assert!(
            store.secret(IDENTITY_ACCOUNT).is_some(),
            "a book that was removed took the leaf with it"
        );
        drop(core);

        std::fs::remove_dir(&staging).expect("the blocking dir goes");
        std::fs::write(&path, &copy).expect("the copy put back");
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED),
            "a copy put back after a failed write brought the road back"
        );
        let window: Arc<dyn Window> = Arc::clone(&pc) as Arc<dyn Window>;
        let opened = open(&home_in(dir.path(), &store, true, None), window, true)
            .expect("the person's next start");
        assert_eq!(
            status_of(&opened.serving.core, &pc, PHONE_TOKEN).0,
            401,
            "a phone from before the failed write was trusted again"
        );
    }

    /// The seal holds the leaf and the relay the person turned on with: a
    /// restart with another leaf, another relay or none serves nothing. A
    /// store that cannot be read decides nothing, and the pairing survives
    /// it.
    #[tokio::test]
    async fn the_seal_holds_the_leaf_and_the_relay_and_an_unreadable_store_decides_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        let relay: Arc<dyn Remote> = Arc::new(DownRelay(RELAY_AT));
        start_with_phone(
            &home_in(dir.path(), &store, true, Some(Arc::clone(&relay))),
            &pc,
        );
        assert!(restart(dir.path(), &store, Some(Arc::clone(&relay))).is_ok());
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED),
            "a restart without the relay the person turned on with"
        );
        let moved: Arc<dyn Remote> = Arc::new(DownRelay("other.example.com:24080"));
        assert_eq!(
            restart(dir.path(), &store, Some(Arc::clone(&moved))).err(),
            Some(road::CANCELLED),
            "a relay the person never turned on with"
        );
        let window: Arc<dyn Window> = Arc::clone(&pc) as Arc<dyn Window>;
        let opened = open(
            &home_in(dir.path(), &store, true, Some(moved)),
            window,
            true,
        )
        .expect("the person's start with the new relay");
        assert_eq!(
            status_of(&opened.serving.core, &pc, PHONE_TOKEN).0,
            200,
            "turning on with a new relay cost the phone its pairing"
        );
        drop(opened);

        let kept = store.secret(IDENTITY_ACCOUNT).expect("the leaf");
        let other = Identity::make(since_epoch()).expect("another leaf");
        assert!(
            store
                .write(IDENTITY_ACCOUNT, other.encode().as_bytes())
                .is_ok()
        );
        assert_eq!(
            restart(dir.path(), &store, Some(Arc::clone(&relay))).err(),
            Some(road::CANCELLED),
            "a leaf the book was not sealed with"
        );
        assert!(store.write(IDENTITY_ACCOUNT, &kept).is_ok());

        store.fail(SecretOperation::Read, SecretStoreErrorKind::Unavailable);
        let home = home_in(dir.path(), &store, false, None);
        assert_eq!(Seal::read(&home, "leaf").err(), Some(road::CERTIFICATE));
        assert_eq!(
            restart(dir.path(), &store, Some(Arc::clone(&relay))).err(),
            Some(road::CERTIFICATE)
        );
        store.allow(SecretOperation::Read);
        let core = restart(dir.path(), &store, Some(relay)).expect("the book once the store reads");
        assert_eq!(
            status_of(&core, &pc, PHONE_TOKEN).0,
            200,
            "an unreadable store ended the pairing"
        );
    }

    /// A phone that only reads, its last-seen time written down as it goes,
    /// never reaches the credential store once the road serves: the start
    /// wrote the seal of a running road before it served. A change in trust
    /// does, and without the store it ends the trust instead.
    #[tokio::test]
    async fn a_phone_that_only_reads_never_reaches_the_credential_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_phone(&home_in(dir.path(), &store, true, None), &pc);
        let home = home_in(dir.path(), &store, false, None);
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("an ordinary restart");
        let core = Arc::clone(&serving.core);
        let running = store.secret(SEAL_ACCOUNT).expect("running seal");
        store.fail(SecretOperation::Read, SecretStoreErrorKind::Unavailable);
        store.fail(SecretOperation::Write, SecretStoreErrorKind::Unavailable);
        let hour = 60 * 60 * 1000;
        pc.later.store(hour, Ordering::SeqCst);
        for _ in 0..3 {
            assert_eq!(
                status_of(&core, &pc, PHONE_TOKEN).0,
                200,
                "a read needed the credential store"
            );
        }
        let seen = book::load(&dir.path().join(BOOK_FILE));
        assert_eq!(
            seen.devices[0].last_seen_ms,
            1_000 + hour,
            "the phone's last seen was not written down"
        );

        assert!(core.book.lock().unwrap().set_can_instruct(PHONE, true));
        home.persist(&core)
            .expect("a grant to send work needs no store");
        assert!(
            !book::load(&dir.path().join(BOOK_FILE)).can_instruct(PHONE),
            "a grant to send work was written down"
        );

        assert!(core.book.lock().unwrap().set_can_approve_bots(PHONE, true));
        assert_eq!(home.persist(&core), Err(UNSAVED.to_string()));
        assert!(
            core.book.lock().unwrap().devices.is_empty(),
            "the running road kept trusting the phone"
        );
        assert_eq!(
            store.secret(SEAL_ACCOUNT),
            Some(running),
            "a refused read changed the seal"
        );
        store.allow(SecretOperation::Read);
        store.allow(SecretOperation::Write);
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED)
        );
        roads.shut();
    }

    /// A phone's bot approval taken back — the phone revoked, its bot
    /// approval or its answers turned off — while the credential store can
    /// neither change nor delete the book's seal or the leaf, and the book
    /// stays on disk as it was: the running road ends every pairing and
    /// answers so, and the next start, which finds that book and that seal,
    /// brings every phone back waiting for the person at this PC — the one
    /// the change was for and the other alike, neither reading nor
    /// answering, let alone approving a bot — though the window closed
    /// after the failure with the store working again.
    #[tokio::test]
    async fn a_bot_approval_the_pc_could_not_take_back_never_comes_back_at_the_next_start() {
        let changes: [(&str, BookChange<bool>); 3] = [
            ("a revoke", |book: &mut book::Book| book.revoke(PHONE)),
            ("a bot approval turned off", |book: &mut book::Book| {
                book.set_can_approve_bots(PHONE, false)
            }),
            ("answers turned off", |book: &mut book::Book| {
                book.set_can_answer(PHONE, false)
            }),
        ];
        for (what, change) in changes {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = Arc::new(MemorySecretStore::default());
            let pc = Arc::new(Pc::default());
            start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
            let home = home_in(dir.path(), &store, false, None);
            let roads = Roads::new();
            let serving = up(&roads, &home, &pc, false).expect("an ordinary restart");
            assert_eq!(
                approve(&serving.core, &pc, PHONE_TOKEN),
                (404, "not-found".to_string()),
                "a restart after the window closed lost the bot approval the PC gave"
            );
            assert_eq!(
                grants(&serving.core, &pc, ANSWERER_TOKEN),
                (200, true, false)
            );

            let before = std::fs::read(&home.path).expect("the book");
            let sealed = store.secret(SEAL_ACCOUNT).expect("the seal");
            store.fail(SecretOperation::Write, SecretStoreErrorKind::Unavailable);
            store.fail(SecretOperation::Delete, SecretStoreErrorKind::Unavailable);
            let changed = change(&mut serving.core.book.lock().unwrap());
            assert!(changed, "{what} changed nothing");
            assert_eq!(
                home.persist(&serving.core),
                Err(UNSAVED.to_string()),
                "{what} that could not be written answered as written"
            );
            for token in [PHONE_TOKEN, ANSWERER_TOKEN] {
                assert_eq!(
                    status_of(&serving.core, &pc, token).0,
                    401,
                    "after {what} that could not be written a phone still read"
                );
            }
            let answering = serving.core.handle(
                pc.as_ref(),
                &api("POST", "/api/panes/answer", ANSWERER_TOKEN),
            );
            assert_eq!(answering.status, 401, "after {what} a phone still answered");
            assert_eq!(
                approve(&serving.core, &pc, PHONE_TOKEN),
                (401, "token".to_string()),
                "after {what} that could not be written the phone still approved a bot"
            );
            assert_eq!(
                store.secret(SEAL_ACCOUNT),
                Some(sealed.clone()),
                "the store changed the seal it was to refuse"
            );
            assert!(store.secret(IDENTITY_ACCOUNT).is_some());
            // The book could not be removed either: it stays as it was.
            std::fs::write(&home.path, &before).expect("the book as it was");
            store.allow(SecretOperation::Write);
            store.allow(SecretOperation::Delete);
            roads.shut();
            assert_eq!(
                store.secret(SEAL_ACCOUNT),
                Some(sealed),
                "the window's close after {what} that could not be written sealed again"
            );

            let roads = Roads::new();
            let serving = up(&roads, &home, &pc, false).expect("the next start");
            for token in [PHONE_TOKEN, ANSWERER_TOKEN] {
                waits(
                    &serving.core,
                    &home,
                    token,
                    &format!("{what} not written down, a phone back at the next start"),
                );
            }
            roads.shut();
        }
    }

    /// A phone's bot approval comes back with a start only from a book the
    /// window closed on, as often as it closes; a road that stopped without
    /// the window's close, as a crash leaves it, brings its phones back
    /// waiting for the person at this PC, neither reading nor answering.
    /// Allowed again, a phone reads and nothing more; the grants the person
    /// then gives again come back after the next close. A book the window
    /// closed on, put back after a later change, brings nothing back; a book
    /// whose bot approval was taken back comes back with its answers; and
    /// after the person's off nothing comes back.
    #[tokio::test]
    async fn a_bot_approval_comes_back_only_from_a_book_the_window_closed_on() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
        let home = home_in(dir.path(), &store, false, None);
        for _ in 0..2 {
            let roads = Roads::new();
            let serving = up(&roads, &home, &pc, false).expect("a restart after a close");
            assert_eq!(
                approve(&serving.core, &pc, PHONE_TOKEN),
                (404, "not-found".to_string()),
                "a restart after the window closed lost the bot approval"
            );
            assert_eq!(
                grants(&serving.core, &pc, ANSWERER_TOKEN),
                (200, true, false)
            );
            assert!(matches!(roads.shut(), road::Off::Stopped(None)));
        }

        let roads = Roads::new();
        up(&roads, &home, &pc, false).expect("a restart after a close");
        // The road stops without the window's close, as a crash leaves it.
        roads.turn_off();
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a crash");
        for token in [PHONE_TOKEN, ANSWERER_TOKEN] {
            waits(
                &serving.core,
                &home,
                token,
                "a phone back after a road stopped without the close",
            );
        }

        for (id, token) in [(PHONE, PHONE_TOKEN), (ANSWERER, ANSWERER_TOKEN)] {
            assert_eq!(serving.core.reapprove(id), Ok(()));
            assert_eq!(
                grants(&serving.core, &pc, token),
                (200, false, false),
                "a phone the PC allowed again took more than reading"
            );
        }
        {
            let mut book = serving.core.book.lock().unwrap();
            assert!(book.set_can_answer(PHONE, true));
            assert!(book.set_can_approve_bots(PHONE, true));
            assert!(book.set_can_answer(ANSWERER, true));
        }
        home.persist(&serving.core)
            .expect("the grants given again are written");
        roads.shut();
        let closed_on = std::fs::read(&home.path).expect("the book the window closed on");
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a close");
        assert_eq!(
            approve(&serving.core, &pc, PHONE_TOKEN),
            (404, "not-found".to_string()),
            "a bot approval given again did not come back after a close"
        );

        assert!(
            serving
                .core
                .book
                .lock()
                .unwrap()
                .set_can_approve_bots(PHONE, false)
        );
        home.persist(&serving.core)
            .expect("the bot approval taken back is written");
        roads.shut();
        let taken_back = std::fs::read(&home.path).expect("the book");
        std::fs::write(&home.path, &closed_on).expect("the book the window closed on");
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED),
            "a book the window closed on, put back after a change, came back"
        );

        std::fs::write(&home.path, &taken_back).expect("the book as written");
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a close");
        assert_eq!(
            approve(&serving.core, &pc, PHONE_TOKEN),
            (403, "bot-approval-not-allowed".to_string())
        );
        assert_eq!(grants(&serving.core, &pc, PHONE_TOKEN), (200, true, false));

        let mut disarmed = None;
        let off = roads.turn_off_with(|| disarmed = Some(home.disarm()));
        assert!(matches!(off, road::Off::Stopped(None)));
        assert_eq!(disarmed, Some(Ok(())));
        assert_eq!(
            up(&roads, &home, &pc, false).err(),
            Some(road::CANCELLED),
            "a restart after the person's off brought the road back"
        );
    }

    /// A road that stopped without the window's close, as a crash leaves it,
    /// brings back a book whose phones approve no bot as it brings back one
    /// whose phones do: each phone waits for the person at this PC, the one
    /// that only read and the one that answered alike. The same book the
    /// window closed on comes back with its phones as they were, and a token
    /// no phone holds is still one nobody knows.
    #[tokio::test]
    async fn after_a_crash_a_phone_that_reads_or_answers_waits_for_this_pc() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        let first = home_in(dir.path(), &store, true, None);
        let roads = Roads::new();
        let serving = up(&roads, &first, &pc, true).expect("the person's start");
        {
            let mut book = serving.core.book.lock().unwrap();
            book.pair("Reader", PHONE_TOKEN, PHONE.into(), 1_000);
            book.pair("Answerer", ANSWERER_TOKEN, ANSWERER.into(), 1_000);
            assert!(book.set_can_answer(ANSWERER, true));
        }
        first.persist(&serving.core).expect("two phones written");
        roads.shut();

        let home = home_in(dir.path(), &store, false, None);
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a close");
        assert_eq!(
            grants(&serving.core, &pc, PHONE_TOKEN),
            (200, false, false),
            "a restart after the window closed lost the phone that reads"
        );
        assert_eq!(
            grants(&serving.core, &pc, ANSWERER_TOKEN),
            (200, true, false),
            "a restart after the window closed lost the phone's answers"
        );
        // The road stops without the window's close, as a crash leaves it.
        roads.turn_off();

        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a crash");
        for (token, what) in [
            (PHONE_TOKEN, "a phone that only read"),
            (ANSWERER_TOKEN, "a phone that answered"),
        ] {
            waits(
                &serving.core,
                &home,
                token,
                &format!("{what}, back after a crash"),
            );
        }
        let unknown = serving.core.handle(
            pc.as_ref(),
            &api("GET", "/api/status", "fixture-token-unknown"),
        );
        assert_eq!(
            (
                unknown.status,
                String::from_utf8_lossy(&unknown.body).into_owned()
            ),
            (401, r#"{"error":"token"}"#.to_string()),
            "a token no phone holds was answered as a waiting phone's"
        );
        roads.shut();
    }

    /// After a crash each phone waits, and the person at this PC allows one
    /// again: that phone reads under the token it already holds and is
    /// granted nothing more, while the other still waits. A press on a
    /// waiting phone's row gives it nothing; once allowed, the phone takes
    /// grants as any phone does. The wait is written down: after the
    /// window's close the phone allowed again comes back as it was left and
    /// the other still waits, another crash makes both wait again, and a
    /// waiting phone revoked is a phone nobody knows.
    #[tokio::test]
    async fn the_pc_allows_one_waiting_phone_again_to_read_under_the_token_it_holds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
        let home = home_in(dir.path(), &store, false, None);
        let roads = Roads::new();
        up(&roads, &home, &pc, false).expect("a restart after a close");
        // The road stops without the window's close, as a crash leaves it.
        roads.turn_off();
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a crash");
        let core = Arc::clone(&serving.core);
        let views = || core.book.lock().unwrap().views();
        assert!(
            views().iter().all(|view| view.needs_reapproval
                && !view.can_answer
                && !view.can_approve_bots
                && !view.can_instruct),
            "{:?}",
            views()
        );

        {
            let mut book = core.book.lock().unwrap();
            book.set_grants(PHONE, true, Some(true));
            assert!(
                !book.set_can_instruct(PHONE, true),
                "a waiting phone was given sending work"
            );
        }
        home.persist(&core)
            .expect("a press that changed nothing is written");
        waits(
            &core,
            &home,
            PHONE_TOKEN,
            "a phone pressed on before the PC allowed it again",
        );

        assert_eq!(core.reapprove(PHONE), Ok(()));
        let read_only: Vec<(String, u16, String)> = READ_ONLY
            .iter()
            .map(|(asked, status, word)| (asked.to_string(), *status, word.to_string()))
            .collect();
        assert_eq!(
            words(&core, PHONE_TOKEN),
            read_only,
            "a phone the PC allowed again, under the token it held"
        );
        waits(
            &core,
            &home,
            ANSWERER_TOKEN,
            "the other phone, after the PC allowed one again",
        );
        let shown = views();
        assert!(
            !shown[0].needs_reapproval
                && !shown[0].can_answer
                && !shown[0].can_approve_bots
                && !shown[0].can_instruct
                && shown[1].needs_reapproval,
            "{shown:?}"
        );
        let written = book::load(&home.path);
        assert!(
            !written.devices[0].needs_reapproval && written.devices[1].needs_reapproval,
            "the PC's allowing was not written down as it stands"
        );
        assert_eq!(
            core.reapprove(PHONE),
            Err(NOT_WAITING.to_string()),
            "a phone allowed again was allowed twice"
        );

        {
            let mut book = core.book.lock().unwrap();
            assert!(
                book.set_can_answer(PHONE, true),
                "a phone allowed again took no answers"
            );
            assert!(
                !book.set_can_answer(ANSWERER, true),
                "a waiting phone took answers"
            );
        }
        home.persist(&core).expect("the answers given are written");
        assert_eq!(grants(&core, &pc, PHONE_TOKEN), (200, true, false));
        roads.shut();

        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a close");
        assert_eq!(
            grants(&serving.core, &pc, PHONE_TOKEN),
            (200, true, false),
            "a phone allowed again lost at the close what it was given"
        );
        waits(
            &serving.core,
            &home,
            ANSWERER_TOKEN,
            "a phone not allowed again, after a close",
        );
        // The road stops without the window's close again.
        roads.turn_off();

        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after another crash");
        for token in [PHONE_TOKEN, ANSWERER_TOKEN] {
            waits(&serving.core, &home, token, "a phone after another crash");
        }
        assert!(serving.core.book.lock().unwrap().revoke(ANSWERER));
        home.persist(&serving.core).expect("the revoke is written");
        assert_eq!(
            status_of(&serving.core, &pc, ANSWERER_TOKEN).0,
            401,
            "a waiting phone revoked kept its row"
        );
        assert_eq!(
            serving.core.reapprove(ANSWERER),
            Err(NOT_WAITING.to_string()),
            "a revoked phone was allowed again"
        );
        roads.shut();
    }

    /// Allowing a phone again is written down before the phone reads. While
    /// the store takes the seal of the book that allows it, no other save
    /// runs, the road's book — what any later save writes — still holds the
    /// phone waiting, and the phone's own request is still refused. A seal
    /// the store refuses, or a book the disk refuses, leaves the phone
    /// waiting, on disk and in this run, and says so. Once a write lands, a
    /// later request under the same token reads, through its own
    /// authorization.
    #[tokio::test]
    async fn allowing_a_phone_again_is_written_before_it_reads_and_a_failed_write_leaves_it_waiting()
     {
        type Watch = Option<(Arc<Core>, &'static str, &'static str)>;
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
        let saving = Arc::new(Mutex::new(()));
        // The store as the road reaches it for a write: armed with a core, a
        // phone's token and its id, it first notes what that core answers
        // the phone, whether its book holds the phone waiting, and whether
        // another save could run.
        let watch: Arc<Mutex<Watch>> = Arc::default();
        let noted: Arc<Mutex<Vec<(u16, bool, bool)>>> = Arc::default();
        let (watched, noting, kept, window, writing) = (
            Arc::clone(&watch),
            Arc::clone(&noted),
            Arc::clone(&store),
            Arc::clone(&pc),
            Arc::clone(&saving),
        );
        let home = Home {
            secrets: Arc::new(move || {
                let armed = watched.lock().unwrap().take();
                if let Some((core, token, id)) = armed {
                    let waiting = core
                        .book
                        .try_lock()
                        .expect("the road's book is free while the seal is written")
                        .devices
                        .iter()
                        .any(|row| row.id == id && row.needs_reapproval);
                    let other_save = writing.try_lock().is_ok();
                    let status = status_of(&core, &window, token).0;
                    noting.lock().unwrap().push((status, waiting, !other_save));
                }
                VerifiedSecretStore::with_store(Arc::clone(&kept) as Arc<dyn SecretStore>)
            }),
            saving: Arc::clone(&saving),
            ..home_in(dir.path(), &store, false, None)
        };
        let roads = Roads::new();
        up(&roads, &home, &pc, false).expect("a restart after a close");
        // The road stops without the window's close, as a crash leaves it.
        roads.turn_off();
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a crash");
        let core = Arc::clone(&serving.core);
        let arm = |token, id| *watch.lock().unwrap() = Some((Arc::clone(&core), token, id));
        let waits_on_disk = |id: &str| {
            book::load(&home.path)
                .devices
                .iter()
                .any(|row| row.id == id && row.needs_reapproval)
        };

        store.fail(SecretOperation::Write, SecretStoreErrorKind::Unavailable);
        arm(PHONE_TOKEN, PHONE);
        assert_eq!(
            core.reapprove(PHONE),
            Err(STILL_WAITING.to_string()),
            "a seal the store refused allowed the phone again"
        );
        store.allow(SecretOperation::Write);
        assert!(
            waits_on_disk(PHONE),
            "a seal the store refused wrote the phone allowed"
        );
        waits(
            &core,
            &home,
            PHONE_TOKEN,
            "a phone whose seal the store refused",
        );

        let staging = home.path.with_extension("json.tmp");
        std::fs::create_dir(&staging).expect("a blocking dir");
        arm(ANSWERER_TOKEN, ANSWERER);
        assert_eq!(
            core.reapprove(ANSWERER),
            Err(STILL_WAITING.to_string()),
            "a book the disk refused allowed the phone again"
        );
        std::fs::remove_dir(&staging).expect("the blocking dir goes");
        assert!(
            waits_on_disk(ANSWERER),
            "a book the disk refused was written"
        );
        waits(
            &core,
            &home,
            ANSWERER_TOKEN,
            "a phone whose book the disk refused",
        );

        arm(PHONE_TOKEN, PHONE);
        assert_eq!(core.reapprove(PHONE), Ok(()));
        assert_eq!(
            *noted.lock().unwrap(),
            [(403, true, true); 3],
            "while a phone's allowing was written, another save ran, the road's book let it read, or it read"
        );
        assert!(
            !waits_on_disk(PHONE),
            "the phone allowed again was not written down"
        );
        assert_eq!(
            status_of(&core, &pc, PHONE_TOKEN).0,
            200,
            "a later request under the same token could not read"
        );
        waits(
            &core,
            &home,
            ANSWERER_TOKEN,
            "the other phone, after the PC allowed one again",
        );
        roads.shut();
    }

    /// A grant the person gives a phone — answers to a phone that only
    /// reads, bot approval to one that answers — reaches it only once the
    /// book that gives it is sealed and written. While the store takes that
    /// seal the road's book is free, no other save runs, the phone is told
    /// what it was told before, and the other phone what it was; what a
    /// change takes away is gone already. A grant whose seal the store
    /// refuses never reaches the phone: the road's trust ends instead.
    #[tokio::test]
    async fn a_grant_reaches_the_phone_only_once_written_and_one_the_store_refused_never_does() {
        type Grants = (u16, bool, bool);
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
        let saving = Arc::new(Mutex::new(()));
        // The store as the road reaches it for a write: armed with a core, it
        // first notes what that core tells each phone it may do, and whether
        // another save could run.
        let watch: Arc<Mutex<Option<Arc<Core>>>> = Arc::default();
        let noted: Arc<Mutex<Vec<(Grants, Grants, bool)>>> = Arc::default();
        let (watched, noting, kept, window, writing) = (
            Arc::clone(&watch),
            Arc::clone(&noted),
            Arc::clone(&store),
            Arc::clone(&pc),
            Arc::clone(&saving),
        );
        let home = Home {
            secrets: Arc::new(move || {
                let armed = watched.lock().unwrap().take();
                if let Some(core) = armed {
                    drop(
                        core.book
                            .try_lock()
                            .expect("the road's book is free while the seal is written"),
                    );
                    let other_save = writing.try_lock().is_ok();
                    noting.lock().unwrap().push((
                        grants(&core, &window, PHONE_TOKEN),
                        grants(&core, &window, ANSWERER_TOKEN),
                        other_save,
                    ));
                }
                VerifiedSecretStore::with_store(Arc::clone(&kept) as Arc<dyn SecretStore>)
            }),
            saving: Arc::clone(&saving),
            ..home_in(dir.path(), &store, false, None)
        };
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a close");
        let core = Arc::clone(&serving.core);
        assert_eq!(grants(&core, &pc, PHONE_TOKEN), (200, true, true));
        assert_eq!(grants(&core, &pc, ANSWERER_TOKEN), (200, true, false));
        // The person's change in the older book, before the single mobile grant:
        // its answer, and what was noted while its seal was written.
        let press = |change: BookChange<()>| {
            *watch.lock().unwrap() = Some(Arc::clone(&core));
            let answered = change_trust(&roads, tailscale_road, Some(&home), change).err();
            let seen: Vec<(Grants, Grants, bool)> = noted.lock().unwrap().drain(..).collect();
            (answered, seen)
        };

        assert_eq!(
            press(|book: &mut book::Book| book.set_grants(PHONE, false, None)),
            (None, vec![((200, false, false), (200, true, false), false)]),
            "while a phone made read-only was written, it still answered, the other phone \
             changed, or another save ran"
        );
        assert_eq!(
            press(|book: &mut book::Book| book.set_grants(PHONE, true, None)),
            (None, vec![((200, false, false), (200, true, false), false)]),
            "a phone could answer before the book that lets it was written"
        );
        assert_eq!(
            grants(&core, &pc, PHONE_TOKEN),
            (200, true, false),
            "answers written down were not given"
        );
        assert_eq!(
            press(|book: &mut book::Book| book.set_grants(PHONE, true, Some(true))),
            (None, vec![((200, true, false), (200, true, false), false)]),
            "a phone could approve a bot before the book that lets it was written"
        );
        assert_eq!(
            grants(&core, &pc, PHONE_TOKEN),
            (200, true, true),
            "bot approval written down was not given"
        );
        let written = book::load(&home.path);
        assert!(
            written.can_answer(PHONE) && written.can_approve_bots(PHONE),
            "the grants given were not written down"
        );

        store.fail(SecretOperation::Write, SecretStoreErrorKind::Unavailable);
        assert_eq!(
            press(|book: &mut book::Book| book.set_grants(ANSWERER, true, Some(true))),
            (
                Some(UNSAVED.to_string()),
                vec![((200, true, true), (200, true, false), false)]
            ),
            "a bot approval whose seal the store refused reached the phone while it was tried"
        );
        store.allow(SecretOperation::Write);
        assert_eq!(
            grants(&core, &pc, ANSWERER_TOKEN).0,
            401,
            "a grant the store refused left its phone trusted"
        );
        roads.shut();
    }

    /// A phone revoked while a grant to it is written stays revoked: the
    /// revoke takes it away at once, the grant's write gives it nothing
    /// back, and the revoke is written after it. What changed in the book
    /// meanwhile without a write of its own — a phone that paired, another
    /// phone's grant to send work — stays as it is.
    #[tokio::test]
    async fn a_phone_revoked_while_a_grant_to_it_is_written_stays_revoked() {
        use std::sync::mpsc::{Receiver, Sender, channel};

        const NEWCOMER_TOKEN: &str = "fixture-token-newcomer";
        const NEWCOMER: &str = "d-newcomer";
        type Watch = Option<(Arc<Core>, Sender<()>, Receiver<()>)>;
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
        // The store as the road reaches it for a write: armed with a core and
        // a revoke's two ends, it lets the revoke be pressed, waits until the
        // revoke has taken its phone away, changes the book as a pairing and
        // a grant to send work do, and notes what the revoked phone is told.
        let watch: Arc<Mutex<Watch>> = Arc::default();
        let noted: Arc<Mutex<Vec<u16>>> = Arc::default();
        let (watched, noting, kept, window) = (
            Arc::clone(&watch),
            Arc::clone(&noted),
            Arc::clone(&store),
            Arc::clone(&pc),
        );
        let home = Home {
            secrets: Arc::new(move || {
                let armed = watched.lock().unwrap().take();
                if let Some((core, press, taken)) = armed {
                    press
                        .send(())
                        .expect("the revoke waits for the grant's seal");
                    taken.recv().expect("the revoke took its phone away");
                    {
                        let mut book = core.book.lock().unwrap();
                        book.pair("Newcomer", NEWCOMER_TOKEN, NEWCOMER.into(), 1_000);
                        assert!(book.set_can_instruct(PHONE, true));
                    }
                    noting
                        .lock()
                        .unwrap()
                        .push(status_of(&core, &window, ANSWERER_TOKEN).0);
                }
                VerifiedSecretStore::with_store(Arc::clone(&kept) as Arc<dyn SecretStore>)
            }),
            ..home_in(dir.path(), &store, false, None)
        };
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a close");
        let core = Arc::clone(&serving.core);
        let (press, pressing) = channel();
        let (took, taken) = channel();
        *watch.lock().unwrap() = Some((Arc::clone(&core), press, taken));
        let (roads_at, home_at) = (&roads, &home);
        let (granted, revoked) = std::thread::scope(|scope| {
            let revoking = scope.spawn(move || {
                pressing
                    .recv()
                    .map_err(|_| "the grant's seal was never written".to_string())?;
                change_trust(
                    roads_at,
                    tailscale_road,
                    Some(home_at),
                    |book: &mut book::Book| {
                        let _ = took.send(());
                        book.revoke(ANSWERER);
                    },
                )
                .map(|_| ())
            });
            let granted = change_trust(
                &roads,
                tailscale_road,
                Some(&home),
                |book: &mut book::Book| book.set_grants(ANSWERER, true, Some(true)),
            )
            .map(|_| ());
            // A seal never written leaves the revoke unpressed.
            *watch.lock().unwrap() = None;
            (granted, revoking.join().expect("the revoke"))
        });

        assert_eq!(granted, Ok(()), "the grant was not written");
        assert_eq!(revoked, Ok(()), "the revoke was not written");
        assert_eq!(
            *noted.lock().unwrap(),
            [401],
            "a phone revoked while a grant to it was written was still served"
        );
        assert_eq!(
            status_of(&core, &pc, ANSWERER_TOKEN).0,
            401,
            "the grant's write gave a revoked phone back"
        );
        assert_eq!(
            grants(&core, &pc, PHONE_TOKEN),
            (200, true, true),
            "the other phone's grants changed"
        );
        assert!(
            core.book.lock().unwrap().can_instruct(PHONE),
            "a grant to send work given meanwhile went"
        );
        assert_eq!(
            status_of(&core, &pc, NEWCOMER_TOKEN).0,
            200,
            "a phone that paired meanwhile went"
        );
        assert_eq!(
            ids(&book::load(&home.path)),
            [PHONE, NEWCOMER],
            "the revoke was not written after the grant"
        );
        roads.shut();
    }

    /// Allowing a phone again reaches only a phone the phone app's open road
    /// holds waiting: another road's phone, a phone that does not wait or no
    /// such phone, and any phone of a road turned off are refused, and
    /// nothing changes.
    #[tokio::test]
    async fn allowing_again_refuses_another_road_a_closed_road_and_a_phone_that_does_not_wait() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut waiting = book::Book::default();
        waiting.pair("Phone", PHONE_TOKEN, PHONE.into(), 1_000);
        waiting.hold_for_reapproval();
        let tailscale_book = dir.path().join(book::BOOK_FILE);
        let tailscale = Core::new(Some(tailscale_book.clone()), waiting.clone());
        let browser = Core::tls(
            tls::LAN,
            "https://phone.example.test".into(),
            "phone.example.test".into(),
            Duration::from_secs(5),
        );
        *browser.book.lock().unwrap() = waiting.clone();
        for (road, core) in [
            ("the Tailscale road", &tailscale),
            ("a browser's road", &browser),
        ] {
            assert_eq!(
                core.reapprove(PHONE),
                Err(NOT_WAITING.to_string()),
                "{road} allowed a phone again"
            );
            assert_eq!(*core.book.lock().unwrap(), waiting, "{road} changed");
        }
        assert!(
            !tailscale_book.exists(),
            "the Tailscale road's book was written"
        );

        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
        let home = home_in(dir.path(), &store, false, None);
        let roads = Roads::new();
        up(&roads, &home, &pc, false).expect("a restart after a close");
        // The road stops without the window's close, as a crash leaves it.
        roads.turn_off();
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a crash");
        assert_eq!(
            serving.core.reapprove("d-missing"),
            Err(NOT_WAITING.to_string())
        );
        assert_eq!(serving.core.reapprove(PHONE), Ok(()));
        assert_eq!(
            serving.core.reapprove(PHONE),
            Err(NOT_WAITING.to_string()),
            "a phone that reads was allowed again"
        );
        roads.turn_off();
        let written = std::fs::read(&home.path).expect("the book");
        assert_eq!(
            serving.core.reapprove(ANSWERER),
            Err(road::CANCELLED.to_string()),
            "a road turned off allowed a phone again"
        );
        assert_eq!(
            std::fs::read(&home.path).expect("the book"),
            written,
            "a road turned off wrote its book"
        );
        assert!(
            serving
                .core
                .book
                .lock()
                .unwrap()
                .devices
                .iter()
                .any(|row| row.id == ANSWERER && row.needs_reapproval),
            "a road turned off let a phone stop waiting"
        );
    }

    /// A phone's wait is sealed with its book, and the window's close keeps
    /// it: the next start finds the phone still waiting. A book whose wait
    /// was taken out by hand, or whose waiting phone was given a grant by
    /// hand, brings no road back, nor does a copy of the book from before
    /// the crash.
    #[tokio::test]
    async fn a_phones_wait_is_sealed_with_its_book() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_phone(&home_in(dir.path(), &store, true, None), &pc);
        let home = home_in(dir.path(), &store, false, None);
        let roads = Roads::new();
        up(&roads, &home, &pc, false).expect("a restart after a close");
        let before = std::fs::read(&home.path).expect("the book before the crash");
        // The road stops without the window's close, as a crash leaves it.
        roads.turn_off();
        let roads = Roads::new();
        up(&roads, &home, &pc, false).expect("a restart after a crash");
        roads.shut();
        let waiting = std::fs::read(&home.path).expect("the book the window closed on");
        assert!(book::load(&home.path).devices[0].needs_reapproval);

        let mut unheld = book::load(&home.path);
        unheld.devices[0].needs_reapproval = false;
        book::save(&home.path, &unheld).expect("a wait taken out by hand");
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED),
            "a wait taken out by hand brought the road back"
        );
        let mut granted: book::Book = serde_json::from_slice(&waiting).expect("the book");
        granted.devices[0].can_answer = true;
        book::save(&home.path, &granted).expect("a grant set by hand");
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED),
            "a grant set by hand on a waiting phone brought the road back"
        );
        std::fs::write(&home.path, &before).expect("the copy from before the crash");
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED),
            "a copy from before the crash brought the road back"
        );

        std::fs::write(&home.path, &waiting).expect("the book as the PC wrote it");
        let core = restart(dir.path(), &store, None).expect("the book as the PC wrote it");
        waits(
            &core,
            &home,
            PHONE_TOKEN,
            "a phone still waiting when the window closed",
        );
    }

    /// A restart serves only once the store holds the seal of a running road
    /// for its book: the window's close left another, and a store that
    /// cannot take the new one keeps the road off, so no crash of a road it
    /// served is taken for the window's close.
    #[tokio::test]
    async fn a_restart_serves_only_once_the_store_holds_the_seal_of_a_running_road() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_phone(&home_in(dir.path(), &store, true, None), &pc);
        let home = home_in(dir.path(), &store, false, None);
        store.fail(SecretOperation::Write, SecretStoreErrorKind::Unavailable);
        let roads = Roads::new();
        assert_eq!(
            up(&roads, &home, &pc, false).err(),
            Some(road::LISTEN),
            "a restart served under the seal of the window's close"
        );
        assert!(
            roads.serving().is_none(),
            "a restart that could not seal its road served it"
        );
        store.allow(SecretOperation::Write);
    }

    /// While a phone waits for the PC, a new phone pairs as any phone does:
    /// the person allows it at this PC, its first status writes it down, and
    /// it reads. The waiting phone stays refused over the same connection
    /// a phone dials.
    #[tokio::test]
    async fn a_new_phone_pairs_and_reads_while_another_waits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_phone(&home_in(dir.path(), &store, true, None), &pc);
        let quiet = home_in(dir.path(), &store, false, None);
        let roads = Roads::new();
        up(&roads, &quiet, &pc, false).expect("a restart after a close");
        // The road stops without the window's close, as a crash leaves it.
        roads.turn_off();
        let port = book::load(&quiet.path).port.expect("the kept port");
        free(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await;
        let home = home_in(dir.path(), &store, true, None);
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a crash");
        let qr = scan(&serving);
        let (pinned, at) = (pinned_of(&qr), dialled(&qr));

        let (token, device) = pair(&serving, &pc, at, &pinned).await;
        let status = ask(at, &pinned, &head("GET", "/api/status", Some(&token)), "").await;
        assert_eq!(status.0, 200, "a new phone's first status: {}", status.1);
        assert!(
            book::load(&home.path)
                .devices
                .iter()
                .any(|row| row.id == device && !row.needs_reapproval),
            "the new phone was not written down as one that reads"
        );
        let waiting = ask(
            at,
            &pinned,
            &head("GET", "/api/status", Some(PHONE_TOKEN)),
            "",
        )
        .await;
        assert_eq!(
            waiting,
            (403, serde_json::json!({ "error": "reapproval-required" })),
            "the waiting phone read once a new one paired"
        );
        roads.shut();
    }

    /// The Tailscale road as a test's change in trust reaches it: a word of
    /// its own, told apart from every refusal — the link no test makes
    /// answers `phone link is not ready`.
    const TAILSCALE_ROAD: &str = "fixture-tailscale-road";

    fn tailscale_road() -> Result<&'static Link, String> {
        Err(TAILSCALE_ROAD.to_string())
    }

    /// The person's changes in trust, as `phone_link_revoke` and
    /// changes to an older book make them: [`PHONE`] revoked, its
    /// bot approval taken back, or the phone made read-only, and bot
    /// approval given to the other phone, which answers.
    fn trust_changes() -> [(&'static str, BookChange<()>); 4] {
        [
            ("a revoke", |book: &mut book::Book| {
                book.revoke(PHONE);
            }),
            ("a bot approval taken back", |book: &mut book::Book| {
                book.set_grants(PHONE, true, Some(false));
            }),
            ("a phone made read-only", |book: &mut book::Book| {
                book.set_grants(PHONE, false, None);
            }),
            ("a bot approval given", |book: &mut book::Book| {
                book.set_grants(ANSWERER, true, Some(true));
            }),
        ]
    }

    /// A change in a phone's trust that finds its road only after the
    /// window's close ended the phone app's road never reaches the Tailscale
    /// road, whose book holds none of the app's phones and would answer it
    /// as done. The app's book takes no write after the close, so the change
    /// ends its trust as an unwritten one does: it answers [`UNSAVED`], the
    /// seal and the book go, and the next start brings no bot approval back
    /// — after a second close too. With the window open, after the person's
    /// off, or at a close with no app road serving, the change is the
    /// Tailscale road's and the app's book stays as it was; a revoke while
    /// the road serves, on again after the off, is written and stays past
    /// the close, while the phone it left, back without a close, still
    /// waits for the PC.
    #[tokio::test]
    async fn a_change_after_the_window_closed_the_app_road_never_reaches_the_tailscale_road() {
        let revoke = trust_changes()[0].1;
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
        let home = home_in(dir.path(), &store, false, None);
        let kept = || (std::fs::read(&home.path).ok(), store.secret(SEAL_ACCOUNT));
        let closed_on = kept();
        let roads = Roads::new();
        assert_eq!(
            change_trust(&roads, tailscale_road, Some(&home), revoke)
                .err()
                .as_deref(),
            Some(TAILSCALE_ROAD),
            "with the window open and no road serving, a change missed the Tailscale road"
        );
        let closing = Roads::new();
        assert!(matches!(closing.shut(), road::Off::Already));
        assert_eq!(
            change_trust(&closing, tailscale_road, Some(&home), revoke)
                .err()
                .as_deref(),
            Some(TAILSCALE_ROAD),
            "a close with no app road serving kept a change from the Tailscale road"
        );
        assert_eq!(
            kept(),
            closed_on,
            "a change for the Tailscale road touched the app's book or seal"
        );

        up(&roads, &home, &pc, false).expect("a restart after a close");
        assert!(matches!(roads.turn_off(), road::Off::Stopped(None)));
        let off = kept();
        assert_eq!(
            change_trust(&roads, tailscale_road, Some(&home), revoke)
                .err()
                .as_deref(),
            Some(TAILSCALE_ROAD),
            "after the person's off, a change missed the Tailscale road"
        );
        assert_eq!(
            kept(),
            off,
            "a change after the person's off touched the app's book"
        );
        up(&roads, &home, &pc, false).expect("the road on again after the off");
        assert!(
            matches!(
                change_trust(&roads, tailscale_road, Some(&home), revoke),
                Ok(Active::Tls(_))
            ),
            "a revoke while the road serves was not written there"
        );
        roads.shut();
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after the revoke");
        assert_eq!(
            approve(&serving.core, &pc, PHONE_TOKEN),
            (401, "token".to_string()),
            "a revoke written before the window closed came undone"
        );
        // The road came on again without the window's close since the start
        // before, so the phone the revoke left still waits for the PC.
        waits(
            &serving.core,
            &home,
            ANSWERER_TOKEN,
            "the other phone, after a road that came on again without the close",
        );
        roads.shut();

        for (what, change) in trust_changes() {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = Arc::new(MemorySecretStore::default());
            let pc = Arc::new(Pc::default());
            start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
            let home = home_in(dir.path(), &store, false, None);
            let roads = Roads::new();
            let serving = up(&roads, &home, &pc, false).expect("a restart after a close");
            assert_eq!(
                approve(&serving.core, &pc, PHONE_TOKEN),
                (404, "not-found".to_string()),
                "a restart after the window closed lost the bot approval"
            );
            assert!(matches!(roads.shut(), road::Off::Stopped(None)));
            assert!(matches!(roads.shut(), road::Off::Already));
            assert_eq!(
                change_trust(&roads, tailscale_road, Some(&home), change)
                    .err()
                    .as_deref(),
                Some(UNSAVED),
                "{what} after the window closed the app road reached another road"
            );
            assert_eq!(
                store.secret(SEAL_ACCOUNT),
                None,
                "{what} after the close left the app's seal"
            );
            assert!(
                !home.path.exists(),
                "{what} after the close left the app's book"
            );
            assert_eq!(
                restart(dir.path(), &store, None).err(),
                Some(road::CANCELLED),
                "{what} after the close, the next start brought the phone back"
            );
        }
    }

    /// A change in a phone's trust that found the phone app's road while it
    /// served, and reaches the road's book only after the window's close:
    /// the closed road writes nothing more, so the change ends its trust as
    /// an unwritten one does — it answers [`UNSAVED`], the seal the close
    /// left and the book go, and the next start brings no bot approval back.
    #[tokio::test]
    async fn a_change_the_windows_close_overtook_on_the_app_road_still_ends_its_trust() {
        for (what, change) in trust_changes() {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = Arc::new(MemorySecretStore::default());
            let pc = Arc::new(Pc::default());
            start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
            let home = home_in(dir.path(), &store, false, None);
            let roads = Roads::new();
            let serving = up(&roads, &home, &pc, false).expect("a restart after a close");
            assert_eq!(
                approve(&serving.core, &pc, PHONE_TOKEN),
                (404, "not-found".to_string()),
                "a restart after the window closed lost the bot approval"
            );
            // The change found the road while it served; the window closes
            // it before the change reaches the book.
            let found = Active::Tls(serving);
            assert!(matches!(roads.shut(), road::Off::Stopped(None)));
            assert!(
                store.secret(SEAL_ACCOUNT).is_some(),
                "the window's close left no seal"
            );
            assert_eq!(
                found.write_book(Some(&home), change),
                Err(UNSAVED.to_string()),
                "{what} the close overtook did not end the trust as unwritten"
            );
            assert_eq!(
                store.secret(SEAL_ACCOUNT),
                None,
                "{what} the close overtook left the app's seal"
            );
            assert!(
                !home.path.exists(),
                "{what} the close overtook left the app's book"
            );
            assert_eq!(
                restart(dir.path(), &store, None).err(),
                Some(road::CANCELLED),
                "{what} the close overtook, the next start brought the phone back"
            );
        }
    }

    /// A revoke the window's clean close overtook, where the credential
    /// store deletes nothing — neither the seal the close left nor the
    /// leaf — and the book could not be removed either, so it stays as the
    /// window closed on it: the revoke still answers [`UNSAVED`], no restart
    /// brings the road back, and the person's next start trusts none of its
    /// phones, whether the revoke found the road after the close or while it
    /// still served.
    #[tokio::test]
    async fn a_revoke_after_the_close_with_a_store_that_deletes_nothing_brings_no_phone_back() {
        let revoke = trust_changes()[0].1;
        for (what, served) in [
            ("a revoke that found the road closed", false),
            ("a revoke the close overtook", true),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = Arc::new(MemorySecretStore::default());
            let pc = Arc::new(Pc::default());
            start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
            let home = home_in(dir.path(), &store, false, None);
            let roads = Roads::new();
            let serving = up(&roads, &home, &pc, false).expect("a restart after a close");
            assert_eq!(
                approve(&serving.core, &pc, PHONE_TOKEN),
                (404, "not-found".to_string()),
                "a restart after the window closed lost the bot approval"
            );
            assert!(matches!(roads.shut(), road::Off::Stopped(None)));
            let closed_on = std::fs::read(&home.path).expect("the book the window closed on");
            let leaf = store.secret(IDENTITY_ACCOUNT).expect("the leaf");
            store.fail(SecretOperation::Delete, SecretStoreErrorKind::Unavailable);
            // A revoke that found the road while it served reaches the book
            // only after the close.
            let answered = if served {
                Active::Tls(serving).write_book(Some(&home), revoke).err()
            } else {
                change_trust(&roads, tailscale_road, Some(&home), revoke).err()
            };
            assert_eq!(
                answered.as_deref(),
                Some(UNSAVED),
                "{what} with a store that deletes nothing answered as written"
            );
            assert_eq!(
                store.secret(IDENTITY_ACCOUNT),
                Some(leaf),
                "the store deleted the leaf it was to refuse"
            );
            assert!(
                store.secret(SEAL_ACCOUNT).is_some(),
                "the store deleted the seal it was to refuse"
            );
            // The book could not be removed either: it stays as it was.
            std::fs::write(&home.path, &closed_on).expect("the book as it was");
            assert_eq!(
                restart(dir.path(), &store, None).err(),
                Some(road::CANCELLED),
                "{what}, with a store that deletes nothing, came undone at the next start"
            );
            let window: Arc<dyn Window> = Arc::clone(&pc) as Arc<dyn Window>;
            let opened = open(&home_in(dir.path(), &store, true, None), window, true)
                .expect("the person's next start");
            for token in [PHONE_TOKEN, ANSWERER_TOKEN] {
                assert_eq!(
                    status_of(&opened.serving.core, &pc, token).0,
                    401,
                    "{what}: the person's next start trusted a phone"
                );
            }
            assert_eq!(
                approve(&opened.serving.core, &pc, PHONE_TOKEN),
                (401, "token".to_string()),
                "{what}: the person's next start let the phone approve a bot"
            );
        }
    }

    /// A credential store that reads and writes what `0` keeps, and answers
    /// every delete as done while it deletes nothing, as the macOS keychain
    /// store does when the keychain refuses a delete.
    #[derive(Debug)]
    struct KeepsDeleted(Arc<MemorySecretStore>);

    impl SecretStore for KeepsDeleted {
        fn protection(&self) -> SecretProtection {
            self.0.protection()
        }
        fn standing(&self, account: &str) -> SecretStanding {
            self.0.standing(account)
        }
        fn read(&self, account: &str) -> SecretResult<Vec<u8>> {
            self.0.read(account)
        }
        fn write(&self, account: &str, secret: &[u8]) -> SecretResult<()> {
            self.0.write(account, secret)
        }
        fn delete(&self, _account: &str) -> SecretResult<()> {
            Ok(())
        }
    }

    /// A revoke the window's clean close overtook, where the credential
    /// store answers every delete as done but keeps both the seal the close
    /// left and the leaf, and the book could not be removed either, so it
    /// stays as the window closed on it: the revoke still answers
    /// [`UNSAVED`], no restart brings the road back, and the person's next
    /// start trusts none of its phones, whether the revoke found the road
    /// after the close or while it still served.
    #[tokio::test]
    async fn a_revoke_after_a_delete_that_reports_success_but_keeps_the_seal_stays_revoked() {
        let revoke = trust_changes()[0].1;
        for (what, served) in [
            ("a revoke that found the road closed", false),
            ("a revoke the close overtook", true),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = Arc::new(MemorySecretStore::default());
            let pc = Arc::new(Pc::default());
            start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
            let keeps: Arc<dyn SecretStore> = Arc::new(KeepsDeleted(Arc::clone(&store)));
            let home = Home {
                secrets: Arc::new(move || VerifiedSecretStore::with_store(Arc::clone(&keeps))),
                ..home_in(dir.path(), &store, false, None)
            };
            let roads = Roads::new();
            let serving = up(&roads, &home, &pc, false).expect("a restart after a close");
            assert_eq!(
                approve(&serving.core, &pc, PHONE_TOKEN),
                (404, "not-found".to_string()),
                "a restart after the window closed lost the bot approval"
            );
            assert!(matches!(roads.shut(), road::Off::Stopped(None)));
            let closed_on = std::fs::read(&home.path).expect("the book the window closed on");
            let leaf = store.secret(IDENTITY_ACCOUNT).expect("the leaf");
            let seal = store.secret(SEAL_ACCOUNT).expect("the seal the close left");
            let secrets = (home.secrets)();
            assert!(
                secrets.delete(SEAL_ACCOUNT).is_ok() && secrets.delete(IDENTITY_ACCOUNT).is_ok(),
                "the store did not answer its deletes as done"
            );
            assert_eq!(
                (store.secret(SEAL_ACCOUNT), store.secret(IDENTITY_ACCOUNT)),
                (Some(seal), Some(leaf.clone())),
                "the store deleted what it answered as deleted"
            );
            // A revoke that found the road while it served reaches the book
            // only after the close.
            let answered = if served {
                Active::Tls(serving).write_book(Some(&home), revoke).err()
            } else {
                change_trust(&roads, tailscale_road, Some(&home), revoke).err()
            };
            assert_eq!(
                answered.as_deref(),
                Some(UNSAVED),
                "{what} with a store that keeps what it deletes answered as written"
            );
            assert_eq!(
                store.secret(IDENTITY_ACCOUNT),
                Some(leaf),
                "the store deleted the leaf it was to keep"
            );
            assert!(
                store.secret(SEAL_ACCOUNT).is_some(),
                "the store deleted the seal it was to keep"
            );
            // The book could not be removed either: it stays as it was.
            std::fs::write(&home.path, &closed_on).expect("the book as it was");
            assert_eq!(
                restart(dir.path(), &store, None).err(),
                Some(road::CANCELLED),
                "{what}, with a store that keeps what it deletes, came undone at the next start"
            );
            let window: Arc<dyn Window> = Arc::clone(&pc) as Arc<dyn Window>;
            let opened = open(&home_in(dir.path(), &store, true, None), window, true)
                .expect("the person's next start");
            for token in [PHONE_TOKEN, ANSWERER_TOKEN] {
                assert_eq!(
                    status_of(&opened.serving.core, &pc, token).0,
                    401,
                    "{what}: the person's next start trusted a phone"
                );
            }
            assert_eq!(
                approve(&opened.serving.core, &pc, PHONE_TOKEN),
                (401, "token".to_string()),
                "{what}: the person's next start let the phone approve a bot"
            );
        }
    }

    /// A change in a phone's trust once the window's close has stopped the
    /// phone app's road, while the credential store refuses every probe,
    /// read, write and delete, so neither the seal nor the leaf can go: the
    /// change answers [`UNSAVED`], whether it found the road closed or while
    /// it still served. The store comes back before the window's clean exit,
    /// which seals nothing for that book, so the book put back as it was
    /// brings each phone back waiting for the person at this PC; the phone
    /// the PC allows again only reads, and the other still waits.
    #[tokio::test]
    async fn a_change_after_the_close_with_a_locked_store_brings_every_phone_back_waiting() {
        let locked = [
            SecretOperation::Probe,
            SecretOperation::Read,
            SecretOperation::Write,
            SecretOperation::Delete,
        ];
        for (what, change) in trust_changes() {
            for (found, served) in [
                ("that found the road closed", false),
                ("the close overtook", true),
            ] {
                let case = format!("{what} {found}");
                let dir = tempfile::tempdir().expect("tempdir");
                let store = Arc::new(MemorySecretStore::default());
                let pc = Arc::new(Pc::default());
                start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
                let home = home_in(dir.path(), &store, false, None);
                let roads = Roads::new();
                let serving = up(&roads, &home, &pc, false).expect("a restart after a close");
                assert_eq!(
                    grants(&serving.core, &pc, PHONE_TOKEN),
                    (200, true, true),
                    "a restart after the window closed lost the phone's grants"
                );
                // A change that found the road while it served reaches the
                // book only after the close.
                let active = Active::Tls(serving);
                assert!(matches!(roads.shut_for_exit(), road::Off::Stopped(None)));
                let closed_on = std::fs::read(&home.path).expect("the book the window closed on");
                let leaf = store.secret(IDENTITY_ACCOUNT).expect("the leaf");
                for operation in locked {
                    store.fail(operation, SecretStoreErrorKind::AccessDenied);
                }
                let answered = if served {
                    active.write_book(Some(&home), change).err()
                } else {
                    change_trust(&roads, tailscale_road, Some(&home), change).err()
                };
                assert_eq!(
                    answered.as_deref(),
                    Some(UNSAVED),
                    "{case}, with a locked store, answered as written or reached another road"
                );
                assert_eq!(
                    store.secret(IDENTITY_ACCOUNT),
                    Some(leaf),
                    "the locked store deleted the leaf"
                );
                for operation in locked {
                    store.allow(operation);
                }
                roads.seal_at_clean_exit();
                // The book could not be removed either: it stays as it was.
                std::fs::write(&home.path, &closed_on).expect("the book as it was");
                let roads = Roads::new();
                let serving =
                    up(&roads, &home, &pc, false).expect("a restart with the book as it was");
                for token in [PHONE_TOKEN, ANSWERER_TOKEN] {
                    waits(
                        &serving.core,
                        &home,
                        token,
                        &format!("{case}: a phone back at the next start"),
                    );
                }
                assert_eq!(serving.core.reapprove(PHONE), Ok(()));
                assert_eq!(
                    grants(&serving.core, &pc, PHONE_TOKEN),
                    (200, false, false),
                    "{case}: the phone the PC allowed again took more than reading"
                );
                waits(
                    &serving.core,
                    &home,
                    ANSWERER_TOKEN,
                    &format!("{case}: the other phone, once one was allowed again"),
                );
                roads.turn_off();
            }
        }
    }

    /// The window's close seals the phone app's book as one its phones come
    /// back under as they were only at the clean exit's last step: a close
    /// that stopped the road twice, then exited cleanly twice, brings every
    /// grant back, while a close that stopped the road and never exited
    /// cleanly brings each phone back waiting for the person at this PC.
    #[tokio::test]
    async fn only_a_clean_exit_after_the_close_brings_the_phones_back_as_they_were() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
        let home = home_in(dir.path(), &store, false, None);
        let roads = Roads::new();
        up(&roads, &home, &pc, false).expect("a restart after a close");
        assert!(matches!(roads.shut_for_exit(), road::Off::Stopped(None)));
        assert!(matches!(roads.shut_for_exit(), road::Off::Already));
        roads.seal_at_clean_exit();
        let sealed = store.secret(SEAL_ACCOUNT);
        roads.seal_at_clean_exit();
        assert_eq!(
            store.secret(SEAL_ACCOUNT),
            sealed,
            "a second clean exit changed the seal"
        );
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a clean exit");
        assert_eq!(
            grants(&serving.core, &pc, PHONE_TOKEN),
            (200, true, true),
            "a clean exit after a second close lost the phone's grants"
        );
        assert_eq!(
            grants(&serving.core, &pc, ANSWERER_TOKEN),
            (200, true, false),
            "a clean exit after a second close lost the other phone's answers"
        );

        // The window stops the road and goes without its clean exit.
        assert!(matches!(roads.shut_for_exit(), road::Off::Stopped(None)));
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("a restart after a close cut short");
        for token in [PHONE_TOKEN, ANSWERER_TOKEN] {
            waits(
                &serving.core,
                &home,
                token,
                "a phone back after a close that never exited cleanly",
            );
        }
        roads.turn_off();
    }

    /// The person's off between the window's close and its clean exit: the
    /// off takes the seal away, the clean exit seals nothing after it, and a
    /// copy of the book from before the off brings no phone back.
    #[tokio::test]
    async fn an_off_between_the_close_and_its_clean_exit_leaves_nothing_to_seal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        start_with_approver(&home_in(dir.path(), &store, true, None), &pc);
        let home = home_in(dir.path(), &store, false, None);
        let roads = Roads::new();
        up(&roads, &home, &pc, false).expect("a restart after a close");
        assert!(matches!(roads.shut_for_exit(), road::Off::Stopped(None)));
        let closed_on = std::fs::read(&home.path).expect("the book the window closed on");
        let mut disarmed = None;
        let off = roads.turn_off_with(|| disarmed = Some(home.disarm()));
        assert!(matches!(off, road::Off::Already));
        assert_eq!(disarmed, Some(Ok(())));
        assert_eq!(store.secret(SEAL_ACCOUNT), None, "the off left a seal");
        roads.seal_at_clean_exit();
        assert_eq!(
            store.secret(SEAL_ACCOUNT),
            None,
            "the clean exit after the person's off sealed the book again"
        );
        std::fs::write(&home.path, &closed_on).expect("the book from before the off");
        assert_eq!(
            restart(dir.path(), &store, None).err(),
            Some(road::CANCELLED),
            "a book from before the off came back after the clean exit"
        );
        let window: Arc<dyn Window> = Arc::clone(&pc) as Arc<dyn Window>;
        let opened = open(&home_in(dir.path(), &store, true, None), window, true)
            .expect("the person's next start");
        for token in [PHONE_TOKEN, ANSWERER_TOKEN] {
            assert_eq!(
                status_of(&opened.serving.core, &pc, token).0,
                401,
                "the person's next start trusted a phone from before the off"
            );
        }
    }

    fn ids(book: &book::Book) -> Vec<String> {
        book.devices.iter().map(|row| row.id.clone()).collect()
    }

    /// The person allows a pairing whose reply the phone may never read: it
    /// takes no phone's place and is written nowhere, and its token opens
    /// nothing, until the phone's first authorized status. Only two wait at
    /// once, and none past its wait.
    #[tokio::test]
    async fn a_pairing_whose_reply_may_be_lost_takes_no_place_until_its_first_status() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        let roads = Roads::new();
        let home = home_in(dir.path(), &store, true, None);
        let serving = up(&roads, &home, &pc, true).expect("the person's start");
        let full: Vec<String> = (0..book::MAX_DEVICES).map(|n| format!("d-{n}")).collect();
        {
            let mut book = serving.core.book.lock().unwrap();
            for (n, id) in full.iter().enumerate() {
                let seen = 1_000 + i64::try_from(n).expect("a small count");
                book.pair("Phone", &format!("fixture-token-{n}"), id.clone(), seen);
            }
        }
        home.persist(&serving.core).expect("a full book");
        let qr = scan(&serving);
        let pinned = pinned_of(&qr);
        let at = dialled(&qr);

        let (token, device) = pair(&serving, &pc, at, &pinned).await;
        assert_eq!(
            ids(&serving.core.book.lock().unwrap()),
            full,
            "an unconfirmed phone took a place"
        );
        assert_eq!(
            ids(&book::load(&home.path)),
            full,
            "an unconfirmed phone was written down"
        );
        let panes = ask(at, &pinned, &head("GET", "/api/panes", Some(&token)), "").await;
        assert_eq!(panes.0, 401, "an unconfirmed token opened the panes");

        let status = ask(at, &pinned, &head("GET", "/api/status", Some(&token)), "").await;
        assert_eq!(status.0, 200, "{}", status.1);
        let joined = ids(&book::load(&home.path));
        assert_eq!(joined.len(), book::MAX_DEVICES);
        assert!(joined.contains(&device), "the first status left it out");
        assert!(
            !joined.contains(&full[0]),
            "the least recently seen phone kept its place"
        );
        let panes = ask(at, &pinned, &head("GET", "/api/panes", Some(&token)), "").await;
        assert_eq!(panes.0, 200, "{}", panes.1);

        let mut held = Vec::new();
        for _ in 0..3 {
            serving
                .core
                .pairing
                .lock()
                .unwrap()
                .issue_exact(CODE, 1_000);
            held.push(pair(&serving, &pc, at, &pinned).await.0);
        }
        let status_with = |token: &str| head("GET", "/api/status", Some(token));
        let oldest = ask(at, &pinned, &status_with(&held[0]), "").await;
        assert_eq!(oldest.0, 401, "more pairings waited than the bound");
        let second = ask(at, &pinned, &status_with(&held[1]), "").await;
        assert_eq!(second.0, 200, "{}", second.1);
        pc.later.store(UNCONFIRMED_MS, Ordering::SeqCst);
        let late = ask(at, &pinned, &status_with(&held[2]), "").await;
        assert_eq!(late.0, 401, "a pairing outlived its wait");
        roads.shut();
    }

    /// An authorized status names the app protocol and the routes a paired
    /// phone keeps — the direct seat where it is now, and the configured
    /// relay even while it reconnects — and nothing private. A browser
    /// road's status is as it was.
    #[tokio::test]
    async fn an_authorized_status_names_the_app_protocol_and_the_routes_to_this_pc() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        let roads = Roads::new();
        let relay: Arc<dyn Remote> = Arc::new(DownRelay(RELAY_AT));
        let home = home_in(dir.path(), &store, true, Some(relay));
        let serving = up(&roads, &home, &pc, true).expect("the person's start");
        let qr = scan(&serving);
        let pinned = pinned_of(&qr);
        let at = dialled(&qr);
        let (token, _) = pair(&serving, &pc, at, &pinned).await;
        let live = serving.app.as_ref().expect("an app road");
        assert!(!live.relay_online());
        let status_head = head("GET", "/api/status", Some(&token));

        let (code, status) = ask(at, &pinned, &status_head, "").await;
        assert_eq!(code, 200, "{status}");
        assert_eq!(status["appProtocol"], 1);
        let direct = qr["direct"].clone();
        assert_eq!(
            status["appRoutes"],
            serde_json::json!({ "direct": direct, "relay": RELAY_AT }),
            "a relay that reconnects is named too"
        );
        let mut keys: Vec<&str> = status
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "appProtocol",
                "appRoutes",
                "name",
                "vapidPublicKey",
                "version"
            ]
        );
        let text = status.to_string();
        for private in [qr["cert"].as_str().expect("cert"), token.as_str(), CODE] {
            assert!(!text.contains(private), "the status carried {private}");
        }

        let moved = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 3), at.port());
        live.set_direct(Some(moved));
        let (_, refreshed) = ask(at, &pinned, &status_head, "").await;
        assert_eq!(
            refreshed["appRoutes"],
            serde_json::json!({ "direct": moved.to_string(), "relay": RELAY_AT })
        );
        live.set_direct(None);
        let (_, relay_only) = ask(at, &pinned, &status_head, "").await;
        assert_eq!(
            relay_only["appRoutes"],
            serde_json::json!({ "relay": RELAY_AT }),
            "a seat that is not bound was named"
        );
        let refused = ask(at, &pinned, &head("GET", "/api/status", None), "").await;
        assert_eq!(refused.0, 401);
        assert!(refused.1.get("appRoutes").is_none());

        let lan = Core::tls(
            tls::LAN,
            "https://phone.example.test".into(),
            "phone.example.test".into(),
            Duration::from_secs(5),
        );
        lan.book.lock().unwrap().pair(
            "Browser",
            "fixture-token-browser",
            "d-browser".into(),
            1_000,
        );
        let request = Request {
            method: "GET".into(),
            path: "/api/status".into(),
            headers: vec![
                ("host".into(), "phone.example.test".into()),
                (
                    "authorization".into(),
                    "Bearer fixture-token-browser".into(),
                ),
            ],
            body: Vec::new(),
        };
        let answer = lan.handle(pc.as_ref(), &request);
        assert_eq!(answer.status, 200);
        let body: serde_json::Value = serde_json::from_slice(&answer.body).expect("JSON");
        assert!(
            body.get("appProtocol").is_none() && body.get("appRoutes").is_none(),
            "{body}"
        );
        roads.shut();
    }

    /// Wrong codes through the relay close the code to the relay alone: a
    /// phone on the LAN still pairs with it, and once spent it pairs nothing
    /// through either road.
    #[tokio::test]
    async fn wrong_codes_through_the_relay_never_burn_the_code_for_the_direct_seat() {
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
        let pinned = pinned_of(&qr);
        let at = dialled(&qr);
        let relayed = SocketAddr::from((Ipv4Addr::LOCALHOST, relay_port));
        let pair_head = head("POST", "/api/pair", None);
        let guess = format!(r#"{{"code":"ZZZZZZZZ","name":"Guess","matchCode":"{MATCH}"}}"#);
        for _ in 1..book::CODE_ATTEMPTS {
            let wrong = ask(relayed, &pinned, &pair_head, &guess).await;
            assert_eq!(wrong.0, 403, "{}", wrong.1);
        }
        let last = ask(relayed, &pinned, &pair_head, &guess).await;
        assert_eq!(last.1["error"], "burned", "{}", last.1);
        let right = format!(r#"{{"code":"{CODE}","name":"Relay","matchCode":"{MATCH}"}}"#);
        let closed_relay = ask(relayed, &pinned, &pair_head, &right).await;
        assert_eq!(closed_relay.0, 410, "the relay was not closed to the code");
        assert!(pc.cards.lock().unwrap().is_empty(), "a card was shown");

        let (token, _) = pair(&serving, &pc, at, &pinned).await;
        let through = ask(
            relayed,
            &pinned,
            &head("GET", "/api/status", Some(&token)),
            "",
        )
        .await;
        assert_eq!(through.0, 200, "{}", through.1);
        let spent = ask(relayed, &pinned, &pair_head, &right).await;
        assert_eq!(spent.0, 410, "a spent code paired again through the relay");
        roads.shut();
    }

    /// A start with Tailscale alone — no LAN, no relay — serves the tailnet
    /// seat and names it alone. A pairing through it is refused before the
    /// code is spent or a card shown unless Tailscale, read again now, names
    /// the connection's own peer a device of this PC's owner's own: never a
    /// tagged or another user's device, a node elsewhere, a CLI that fails,
    /// an owner who changed under the seat, or a header that says it is the
    /// owner. The owner's phone then pairs with the same leaf and code, and
    /// its token alone carries it after: no more questions to Tailscale. A
    /// restart brings the seat back on its port; the person's off ends it,
    /// and a road turned off reads Tailscale no more.
    #[tokio::test]
    async fn only_the_owners_own_device_pairs_through_the_tailnet_seat() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        let roads = Roads::new();
        let tailscale = FakeTailscale::running();
        let home = tailnet_home(dir.path(), &store, &tailscale);

        let serving = up(&roads, &home, &pc, true).expect("a start with Tailscale alone");
        let qr = scan(&serving);
        assert!(
            qr.get("direct").is_none() && qr.get("relay").is_none(),
            "{qr}"
        );
        let named: SocketAddrV4 = qr["tailnet"]
            .as_str()
            .expect("the tailnet seat")
            .parse()
            .expect("an address");
        assert_eq!(*named.ip(), TAILNET_AT);
        let at = SocketAddr::from((Ipv4Addr::LOCALHOST, named.port()));
        let pinned = pinned_of(&qr);
        let shown = serde_json::to_value(super::super::tls_status(&serving)).expect("JSON");
        assert_eq!(
            [
                &shown["listening"],
                &shown["appTailnet"],
                &shown["appDirect"]
            ],
            [
                &serde_json::json!(true),
                &serde_json::json!(true),
                &serde_json::json!(false)
            ],
            "{shown}"
        );

        let claimed = format!(
            "{}\r\nTailscale-User-Login: owner@example.test",
            head("POST", "/api/pair", None)
        );
        let body = format!(r#"{{"code":"{CODE}","name":"Tailnet phone","matchCode":"{MATCH}"}}"#);
        for who in [Who::Tagged, Who::Foreign, Who::Fails, Who::Elsewhere] {
            *tailscale.who.lock().unwrap() = who;
            let (status, said) = ask(at, &pinned, &claimed, &body).await;
            assert_eq!(
                (status, &said["error"]),
                (403, &serde_json::json!("owner")),
                "{who:?} was let pair"
            );
        }
        // More wrong guesses than the code takes, from a device that is not
        // the owner's: refused before the code is spent, so it stays.
        *tailscale.who.lock().unwrap() = Who::Foreign;
        let guess = format!(r#"{{"code":"ZZZZZZZZ","name":"Guess","matchCode":"{MATCH}"}}"#);
        for _ in 0..=book::CODE_ATTEMPTS {
            let wrong = ask(at, &pinned, &claimed, &guess).await;
            assert_eq!(
                wrong.1["error"], "owner",
                "a guess reached the code: {}",
                wrong.1
            );
        }
        *tailscale.who.lock().unwrap() = Who::Owner;
        let before = tailscale.status.lock().unwrap().clone();
        {
            let mut status = tailscale.status.lock().unwrap();
            status["Self"]["UserID"] = serde_json::json!(43);
            status["User"]["43"] =
                serde_json::json!({ "ID": 43, "LoginName": "other@example.test" });
        }
        let moved = ask(at, &pinned, &claimed, &body).await;
        assert_eq!(
            moved.0, 403,
            "a seat whose owner changed let the old owner's phone pair"
        );
        *tailscale.status.lock().unwrap() = before;
        let live = serving.app.as_ref().expect("an app road");
        let asking = Arc::clone(&live.asking)
            .try_acquire_owned()
            .expect("the one question");
        let busy = ask(at, &pinned, &claimed, &body).await;
        assert_eq!(
            (busy.0, &busy.1["error"]),
            (429, &serde_json::json!("busy"))
        );
        drop(asking);
        assert!(
            pc.cards.lock().unwrap().is_empty(),
            "a refused peer reached the person"
        );
        assert!(
            tailscale
                .asked
                .lock()
                .unwrap()
                .iter()
                .all(|peer| *peer == Ipv4Addr::LOCALHOST),
            "Tailscale was asked of another address than the connection's own peer"
        );

        let (token, _) = pair(&serving, &pc, at, &pinned).await;
        let asked = tailscale.asked.lock().unwrap().len();
        let status_head = head("GET", "/api/status", Some(&token));
        for _ in 0..2 {
            let (code, status) = ask(at, &pinned, &status_head, "").await;
            assert_eq!(code, 200, "{status}");
            assert_eq!(
                status["appRoutes"],
                serde_json::json!({ "tailnet": qr["tailnet"] })
            );
        }
        assert_eq!(
            tailscale.asked.lock().unwrap().len(),
            asked,
            "a paired phone's request asked Tailscale"
        );

        assert!(matches!(roads.shut(), road::Off::Stopped(None)));
        free(at).await;
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, false).expect("the restart's start");
        assert_eq!(
            scan(&serving)["tailnet"],
            qr["tailnet"],
            "a restart moved the tailnet seat"
        );
        let again = ask(at, &pinned, &status_head, "").await;
        assert_eq!(again.0, 200, "the phone had to pair again: {}", again.1);

        let mut disarmed = None;
        let off = roads.turn_off_with(|| disarmed = Some(home.disarm()));
        assert!(matches!(off, road::Off::Stopped(None)));
        assert_eq!(disarmed, Some(Ok(())));
        closed(at).await;
        let looks = tailscale.looks.load(Ordering::SeqCst);
        assert_eq!(
            up(&roads, &home, &pc, false).err(),
            Some(road::CANCELLED),
            "a restart after the off brought the tailnet seat back"
        );
        assert_eq!(
            tailscale.looks.load(Ordering::SeqCst),
            looks,
            "a road the person turned off read Tailscale"
        );
    }

    /// A Tailscale that is not there, or whose address this PC cannot bind,
    /// changes nothing of the LAN and the relay: the start serves them as
    /// before, and the QR and the status name no tailnet seat; with neither
    /// of them a start is `tls-listen`. A bound seat stands between the
    /// direct seat and the relay in the QR and the authorized status, and
    /// only while it is bound.
    #[tokio::test]
    async fn the_tailnet_seat_never_stands_in_the_way_of_the_lan_or_the_relay() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(MemorySecretStore::default());
        let pc = Arc::new(Pc::default());
        let relay: Arc<dyn Remote> = Arc::new(DownRelay(RELAY_AT));
        let unbound: FindTailnet = Arc::new(|| {
            Some(Tailnet {
                bind: Ipv4Addr::new(192, 0, 2, 1),
                named: TAILNET_AT,
                owner: OWNER,
            })
        });
        let absent: FindTailnet = Arc::new(|| None::<Tailnet>);
        for (what, tailnet) in [
            ("no Tailscale", absent),
            ("an address not this PC's", Arc::clone(&unbound)),
        ] {
            let roads = Roads::new();
            let home = Home {
                tailnet,
                ..home_in(dir.path(), &store, true, Some(Arc::clone(&relay)))
            };
            let serving = up(&roads, &home, &pc, true).expect(what);
            let qr = scan(&serving);
            assert!(qr.get("tailnet").is_none(), "{what}: {qr}");
            assert!(
                qr["direct"].is_string() && qr["relay"] == RELAY_AT,
                "{what}: {qr}"
            );
            let shown = serde_json::to_value(super::super::tls_status(&serving)).expect("JSON");
            assert_eq!(
                [&shown["appDirect"], &shown["appTailnet"]],
                [&serde_json::json!(true), &serde_json::json!(false)],
                "{what}: {shown}"
            );
            roads.shut();
            free(dialled(&qr)).await;
        }
        let home = Home {
            tailnet: unbound,
            ..home_in(dir.path(), &store, false, None)
        };
        assert_eq!(
            up(&Roads::new(), &home, &pc, true).err(),
            Some(road::LISTEN),
            "a start with no road it could bind"
        );

        let tailscale = FakeTailscale::running();
        let fake = tailnet_home(dir.path(), &store, &tailscale);
        let home = Home {
            tailnet: fake.tailnet,
            whois: fake.whois,
            ..home_in(dir.path(), &store, false, Some(Arc::clone(&relay)))
        };
        let roads = Roads::new();
        let serving = up(&roads, &home, &pc, true).expect("Tailscale and a relay");
        let qr = scan(&serving);
        let live = serving.app.as_ref().expect("an app road");
        let seat = live.tailnet().expect("a bound tailnet seat");
        let at = SocketAddr::from((Ipv4Addr::LOCALHOST, seat.port()));
        // A phone with no token is refused on the seat as on the other
        // roads; that answer also shows the seat's own task runs, so nothing
        // below races its naming of the seat.
        let unpaired = ask(at, &pinned_of(&qr), &head("GET", "/api/status", None), "").await;
        assert_eq!(unpaired.0, 401);
        let direct = SocketAddrV4::new(STAND_IN, seat.port());
        live.set_direct(Some(direct));
        let text = live.payload(CODE).expect("a QR");
        let order: Vec<usize> = [r#""direct":"#, r#""tailnet":"#, r#""relay":"#]
            .iter()
            .map(|key| text.find(key).expect(key))
            .collect();
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{text}");
        assert_eq!(
            serde_json::to_value(live.routes()).expect("JSON"),
            serde_json::json!({ "direct": direct.to_string(), "tailnet": seat.to_string(), "relay": RELAY_AT })
        );
        live.set_tailnet(None);
        assert_eq!(
            serde_json::to_value(live.routes()).expect("JSON"),
            serde_json::json!({ "direct": direct.to_string(), "relay": RELAY_AT }),
            "a tailnet seat that is not bound was named"
        );
        assert!(!live.payload(CODE).expect("a QR").contains("tailnet"));
        roads.shut();
    }

    /// A hand-run bridge for the phone app's own tests, on loopback only:
    /// it serves the road with a memory credential store in a scratch
    /// folder, writes the QR's text to `ZEROIDE_APP_SMOKE_QR`, and allows
    /// every pairing — the only place anything allows one without a person.
    /// As on a PC, a pairing joins the book at its phone's first authorized
    /// `GET /api/status`, which names `appProtocol` and `appRoutes`.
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
