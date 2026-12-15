//! The phone link's own TLS seats: one on a private LAN address of this
//! machine, one on 127.0.0.1 behind a relay the person runs themselves.
//!
//! Tailscale Serve terminates TLS for the tailnet road (`tailscale.rs`). These
//! two roads have nothing in front, so this process terminates it, with the
//! certificate the person's phone already trusts for that name: one PEM
//! bundle, chosen in the native panel at the moment the person opens the
//! seat, read into memory and never kept. No warning is clicked through — the
//! phone checks the name against a certificate it trusts, or it does not
//! connect.
//!
//! The LAN seat listens on the one RFC 1918 address the person named, on the
//! port its origin names. The relay seat listens on 127.0.0.1 only; the relay
//! is a TCP passthrough the person configured outside this app (frpc and the
//! like), so it carries ciphertext and never holds the key. Neither seat
//! forwards anywhere: what an [`Endpoint`] accepts goes to the phone router in
//! this process, and nothing here touches the network settings or starts the
//! relay.

use std::io::Read as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::sync::Arc;

use rustls_pki_types::pem::{PemObject, SectionKind};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use zerocode_core::pick::{PickKind, PickRequest};
use zeroize::Zeroizing;

/// The LAN seat: one private IPv4 address of this machine.
pub(super) const LAN: &str = "lan";
/// The relay seat: 127.0.0.1, behind a passthrough the person runs.
pub(super) const RELAY: &str = "relay";
/// The phone app's road (`app.rs`): this PC's own leaf, on one private LAN
/// address, on this PC's own Tailscale address and through the operator's
/// relay.
pub(super) const APP: &str = "app";

/// A chain and one key are a few kilobytes; a file past this is not a bundle.
const MAX_BUNDLE_BYTES: usize = 64 * 1024;

// What `open` answers when it does not open. The window words them.
/// The mode is neither `lan` nor `relay`.
pub(super) const MODE_INVALID: &str = "tls_mode_invalid";
/// The origin is not `https://host[:port]` with nothing else.
pub(super) const ORIGIN_INVALID: &str = "tls_origin_invalid";
/// The bind is not `a.b.c.d:port` with a port of 1024 or more.
pub(super) const BIND_INVALID: &str = "tls_bind_invalid";
/// The origin and the bind do not belong together for this mode.
pub(super) const ADDRESS_MISMATCH: &str = "tls_address_mismatch";
/// The person closed the panel without choosing.
pub(super) const PICK_CANCELLED: &str = "tls_pick_cancelled";
/// Another panel is already standing; it was brought forward.
pub(super) const PICK_BUSY: &str = "tls_pick_busy";
/// The panel could not be opened.
pub(super) const PICK_FAILED: &str = "tls_pick_failed";
/// The chosen file could not be read, or is not a regular file.
pub(super) const FILE_UNREADABLE: &str = "tls_file_unreadable";
/// The chosen file is larger than a bundle can be.
pub(super) const FILE_TOO_LARGE: &str = "tls_file_too_large";
/// The file is not certificates and exactly one unencrypted private key.
pub(super) const BUNDLE_INVALID: &str = "tls_bundle_invalid";
/// The first certificate does not parse.
pub(super) const CERT_INVALID: &str = "tls_cert_invalid";
/// The certificate does not name the origin's host.
pub(super) const NAME_MISMATCH: &str = "tls_name_mismatch";
/// The private key cannot be used.
pub(super) const KEY_INVALID: &str = "tls_key_invalid";
/// The private key is not the certificate's.
pub(super) const KEY_MISMATCH: &str = "tls_key_mismatch";
/// The TLS configuration could not be built.
pub(super) const SETUP_FAILED: &str = "tls_setup_failed";
/// The address could not be bound: taken, or not this machine's.
pub(super) const BIND_FAILED: &str = "tls_bind_failed";

/// One open seat: the socket, the acceptor holding the person's certificate,
/// and the origin the phone sees.
pub(super) struct Endpoint {
    /// Bound and non-blocking, for `tokio::net::TcpListener::from_std`.
    pub(super) listener: std::net::TcpListener,
    pub(super) acceptor: tokio_rustls::TlsAcceptor,
    /// `https://host[:port]`, lowercase, no trailing slash.
    pub(super) origin: String,
    /// `host[:port]` as a `Host` header carries it; `:443` is left out.
    pub(super) authority: String,
}

/// What the three words of `open` came to, before any file is read.
struct Plan {
    bind: SocketAddrV4,
    origin: String,
    authority: String,
    name: ServerName<'static>,
}

/// Open the seat for `mode`. Only a command a person pressed on this PC may
/// call it, because it opens the native panel.
///
/// The words are checked before the panel opens, the panel asks for one PEM
/// file holding the chain and its key, and the port is bound last, so a
/// refusal leaves nothing listening. The file's path and contents go no
/// further than this call — not logged, not returned, not stored — and the
/// read buffer is wiped when it ends.
pub(super) async fn open(
    app: &tauri::AppHandle,
    mode: &str,
    origin: &str,
    bind: &str,
) -> Result<Endpoint, String> {
    let plan = plan(mode, origin, bind, false)?;
    let request = PickRequest::new(PickKind::File).filtered("PEM", &["pem"]);
    let mut picked = match crate::pick_paths(app, request).await {
        Ok(picked) => picked,
        Err(said) if said == crate::FOLDER_PANEL_STANDING => return Err(PICK_BUSY.to_string()),
        Err(_) => return Err(PICK_FAILED.to_string()),
    };
    let Some(path) = picked.pop() else {
        return Err(PICK_CANCELLED.to_string());
    };
    tauri::async_runtime::spawn_blocking(move || {
        let pem = read_bundle(&path)?;
        build(plan, &pem)
    })
    .await
    .map_err(|_| SETUP_FAILED.to_string())?
}

/// Whether a connection from `ip` may reach the seat of `mode` at all — the
/// first check on accept, before any TLS. The LAN seat and the phone app's
/// direct seat take private IPv4 peers only; the relay seat takes this
/// machine only, where the person's passthrough connects from. Tests run the
/// LAN and direct seats on loopback.
pub(super) fn peer_allowed(mode: &str, ip: IpAddr) -> bool {
    let IpAddr::V4(ip) = ip.to_canonical() else {
        return false;
    };
    match mode {
        LAN | APP => ip.is_private() || (cfg!(test) && ip.is_loopback()),
        RELAY => ip.is_loopback(),
        _ => false,
    }
}

/// The seat's address and name from the person's words. The LAN seat binds
/// a private address on the origin's own port, and an address origin must be
/// that address; the relay seat binds 127.0.0.1 and its origin is a DNS
/// name. `loopback` lets a test put the LAN seat on loopback.
fn plan(mode: &str, origin: &str, bind: &str, loopback: bool) -> Result<Plan, String> {
    let lan = match mode {
        LAN => true,
        RELAY => false,
        _ => return Err(MODE_INVALID.to_string()),
    };
    let (host, port) = parse_origin(origin).ok_or(ORIGIN_INVALID)?;
    let parsed: SocketAddrV4 = bind.parse().map_err(|_| BIND_INVALID)?;
    if parsed.to_string() != bind || parsed.port() < 1024 {
        return Err(BIND_INVALID.to_string());
    }
    let ip = *parsed.ip();
    let literal = host.parse::<Ipv4Addr>().ok();
    let fits = if lan {
        (ip.is_private() || (loopback && ip.is_loopback()))
            && parsed.port() == port
            && literal.is_none_or(|literal| literal == ip)
    } else {
        ip == Ipv4Addr::LOCALHOST && literal.is_none()
    };
    if !fits {
        return Err(ADDRESS_MISMATCH.to_string());
    }
    let name = ServerName::try_from(host.clone()).map_err(|_| ORIGIN_INVALID)?;
    let authority = if port == 443 {
        host
    } else {
        format!("{host}:{port}")
    };
    Ok(Plan {
        bind: parsed,
        origin: format!("https://{authority}"),
        authority,
        name,
    })
}

/// `https://host[:port]`, at most a trailing `/`, nothing else a URL may
/// carry. The host is a dotted-quad IPv4 address or a DNS name.
fn parse_origin(origin: &str) -> Option<(String, u16)> {
    let rest = origin.strip_prefix("https://")?;
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (host, port) = match rest.split_once(':') {
        Some((host, port)) => (host, parse_port(port)?),
        None => (rest, 443),
    };
    let host = host.to_ascii_lowercase();
    (host.parse::<Ipv4Addr>().is_ok() || is_dns_name(&host)).then_some((host, port))
}

pub(super) fn parse_port(port: &str) -> Option<u16> {
    if port.starts_with('0') || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    port.parse().ok()
}

/// Two or more letter-digit-hyphen labels, the last one not a number, and
/// not `localhost` or a name under it.
pub(super) fn is_dns_name(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let Some(last) = labels.last() else {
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
        && last.bytes().any(|byte| byte.is_ascii_lowercase())
        && *last != "localhost"
}

/// The chosen file, whole, in memory that is wiped when it is dropped.
fn read_bundle(path: &Path) -> Result<Zeroizing<Vec<u8>>, String> {
    // Asked before the open, so a FIFO is refused rather than waited on.
    if !std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Err(FILE_UNREADABLE.to_string());
    }
    let file = std::fs::File::open(path).map_err(|_| FILE_UNREADABLE)?;
    let meta = file.metadata().map_err(|_| FILE_UNREADABLE)?;
    if !meta.is_file() {
        return Err(FILE_UNREADABLE.to_string());
    }
    if meta.len() > MAX_BUNDLE_BYTES as u64 {
        return Err(FILE_TOO_LARGE.to_string());
    }
    // Room for one byte past the limit up front: the read never grows the
    // buffer, so no unwiped copy is left behind.
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_BUNDLE_BYTES + 1));
    file.take(MAX_BUNDLE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FILE_UNREADABLE)?;
    if bytes.len() > MAX_BUNDLE_BYTES {
        return Err(FILE_TOO_LARGE.to_string());
    }
    Ok(bytes)
}

/// The chain, leaf first, and the one private key of a PEM bundle. Any other
/// kind of section, a second key or a broken section refuses the bundle.
fn parse_bundle(
    pem: &[u8],
) -> Result<
    (
        Vec<CertificateDer<'static>>,
        Zeroizing<PrivateKeyDer<'static>>,
    ),
    String,
> {
    let mut chain = Vec::new();
    let mut key = None;
    for section in <(SectionKind, Vec<u8>) as PemObject>::pem_slice_iter(pem) {
        let (kind, der) = section.map_err(|_| BUNDLE_INVALID)?;
        let found = match kind {
            SectionKind::Certificate => {
                chain.push(CertificateDer::from(der));
                continue;
            }
            SectionKind::PrivateKey => PrivateKeyDer::Pkcs8(der.into()),
            SectionKind::RsaPrivateKey => PrivateKeyDer::Pkcs1(der.into()),
            SectionKind::EcPrivateKey => PrivateKeyDer::Sec1(der.into()),
            _ => return Err(BUNDLE_INVALID.to_string()),
        };
        if key.replace(Zeroizing::new(found)).is_some() {
            return Err(BUNDLE_INVALID.to_string());
        }
    }
    match key {
        Some(key) if !chain.is_empty() => Ok((chain, key)),
        _ => Err(BUNDLE_INVALID.to_string()),
    }
}

/// Whether the leaf names `name` in its subjectAltName.
fn certifies(leaf: &CertificateDer<'_>, name: &ServerName<'_>) -> Result<(), String> {
    let leaf = rustls::server::ParsedCertificate::try_from(leaf).map_err(|_| CERT_INVALID)?;
    rustls::client::verify_server_name(&leaf, name).map_err(|_| NAME_MISMATCH.to_string())
}

/// The seat itself, from a plan and the bundle's bytes. The provider is named
/// because the lock carries both aws-lc-rs and ring, and rustls's own default
/// refuses to choose between them.
fn build(plan: Plan, pem: &[u8]) -> Result<Endpoint, String> {
    let (chain, key) = parse_bundle(pem)?;
    certifies(&chain[0], &plan.name)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| SETUP_FAILED)?
        .with_no_client_auth()
        .with_single_cert(chain, key.clone_key())
        .map_err(|error| match error {
            rustls::Error::InconsistentKeys(rustls::InconsistentKeys::KeyMismatch) => KEY_MISMATCH,
            _ => KEY_INVALID,
        })?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let listener = std::net::TcpListener::bind(plan.bind).map_err(|_| BIND_FAILED)?;
    listener.set_nonblocking(true).map_err(|_| BIND_FAILED)?;
    Ok(Endpoint {
        listener,
        acceptor: tokio_rustls::TlsAcceptor::from(Arc::new(config)),
        origin: plan.origin,
        authority: plan.authority,
    })
}

/// `open` without the panel: the bundle is handed in, and the LAN seat may
/// sit on loopback.
#[cfg(test)]
pub(super) fn open_with_bundle(
    mode: &str,
    origin: &str,
    bind: &str,
    pem: &[u8],
) -> Result<Endpoint, String> {
    build(plan(mode, origin, bind, true)?, pem)
}

/// A throwaway CA and a leaf it signed for some names, made in memory: the
/// stand-in for the certificate a person's phone trusts. Nothing is written
/// to disk.
#[cfg(test)]
pub(super) struct TestCert {
    /// The leaf, as PEM.
    pub(super) leaf: String,
    /// The CA that signed it, as PEM.
    pub(super) issuer: String,
    /// The leaf's private key, as PKCS#8 PEM.
    pub(super) key: Zeroizing<String>,
    /// What a test client trusts.
    pub(super) ca: CertificateDer<'static>,
}

#[cfg(test)]
impl TestCert {
    /// `names` are DNS names or IP addresses, as the leaf's subjectAltName.
    pub(super) fn new(names: &[&str]) -> Self {
        let ca_key = rcgen::KeyPair::generate().expect("CA key");
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).expect("CA");
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca_params.distinguished_name = rcgen::DistinguishedName::new();
        ca_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "phone link test CA");
        let ca = ca_params.self_signed(&ca_key).expect("CA certificate");
        let issuer = rcgen::Issuer::new(ca_params, ca_key);

        let key = rcgen::KeyPair::generate().expect("leaf key");
        let names: Vec<String> = names.iter().map(|name| (*name).to_string()).collect();
        let mut params = rcgen::CertificateParams::new(names).expect("leaf names");
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "phone link test leaf");
        params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
        let leaf = params.signed_by(&key, &issuer).expect("leaf certificate");
        Self {
            leaf: pem_section("CERTIFICATE", leaf.der()),
            issuer: pem_section("CERTIFICATE", ca.der()),
            key: Zeroizing::new(pem_section("PRIVATE KEY", key.serialized_der())),
            ca: ca.der().clone(),
        }
    }

    /// The bundle a person would pick: leaf, issuer, key.
    pub(super) fn bundle(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("{}{}{}", self.leaf, self.issuer, self.key.as_str()))
    }
}

#[cfg(test)]
fn pem_section(label: &str, der: &[u8]) -> String {
    use base64::Engine as _;
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let lines: Vec<&str> = body
        .as_bytes()
        .chunks(64)
        .map(|line| std::str::from_utf8(line).expect("base64 is ASCII"))
        .collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

/// A client that trusts only `ca`, as the phone trusts the person's CA.
#[cfg(test)]
pub(super) fn test_connector(ca: &CertificateDer<'static>) -> tokio_rustls::TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca.clone()).expect("test CA");
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    tokio_rustls::TlsConnector::from(Arc::new(config))
}

/// A loopback port nothing listens on right now, for a seat whose origin
/// names its port before it binds.
#[cfg(test)]
pub(super) fn free_loopback_port() -> u16 {
    std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .expect("loopback bind")
        .local_addr()
        .expect("loopback address")
        .port()
}

/// A relay as the person's passthrough is one: the bytes in go out to
/// `target` as they are, both ways. Answers where it listens and every byte
/// it carried, so a test can say none of it was plaintext.
#[cfg(test)]
pub(super) async fn passthrough(
    target: std::net::SocketAddr,
) -> (std::net::SocketAddr, Arc<std::sync::Mutex<Vec<u8>>>) {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("relay bind");
    let at = listener.local_addr().expect("relay address");
    let carried = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&carried);
    tokio::spawn(async move {
        while let Ok((mut inbound, _)) = listener.accept().await {
            let seen = Arc::clone(&seen);
            tokio::spawn(async move {
                let Ok(mut outbound) = tokio::net::TcpStream::connect(target).await else {
                    return;
                };
                let (mut in_read, mut in_write) = inbound.split();
                let (mut out_read, mut out_write) = outbound.split();
                tokio::join!(
                    carry(&mut in_read, &mut out_write, &seen),
                    carry(&mut out_read, &mut in_write, &seen),
                );
            });
        }
    });
    (at, carried)
}

#[cfg(test)]
async fn carry(
    from: &mut (impl tokio::io::AsyncRead + Unpin),
    to: &mut (impl tokio::io::AsyncWrite + Unpin),
    seen: &std::sync::Mutex<Vec<u8>>,
) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let mut buffer = [0u8; 4096];
    while let Ok(read) = from.read(&mut buffer).await {
        if read == 0 {
            break;
        }
        seen.lock()
            .expect("carried bytes")
            .extend_from_slice(&buffer[..read]);
        if to.write_all(&buffer[..read]).await.is_err() {
            break;
        }
    }
    let _ = to.shutdown().await;
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    const ASKED: &[u8] = b"zc-asked-in-plaintext";
    const ANSWERED: &[u8] = b"zc-answered-in-plaintext";
    /// How long a handshake test waits before it calls the seat stuck.
    const PATIENCE: Duration = Duration::from_secs(20);

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle)
    }

    /// One connection the way the phone router takes it: the peer check,
    /// TLS, one request head, one answer.
    async fn serve_one(
        listener: &tokio::net::TcpListener,
        acceptor: &tokio_rustls::TlsAcceptor,
        mode: &str,
    ) -> Result<Vec<u8>, String> {
        let (stream, peer) = listener.accept().await.map_err(|error| error.to_string())?;
        if !peer_allowed(mode, peer.ip()) {
            return Err(format!("{mode} refused {peer}"));
        }
        let mut tls = acceptor
            .accept(stream)
            .await
            .map_err(|error| error.to_string())?;
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(tls.read_u8().await.map_err(|error| error.to_string())?);
        }
        let mut answer = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            ANSWERED.len()
        )
        .into_bytes();
        answer.extend_from_slice(ANSWERED);
        tls.write_all(&answer)
            .await
            .map_err(|error| error.to_string())?;
        tls.shutdown().await.map_err(|error| error.to_string())?;
        Ok(head)
    }

    /// One request over TLS to `to` for the host `name`, as a phone sends it.
    async fn ask(
        connector: &tokio_rustls::TlsConnector,
        to: std::net::SocketAddr,
        name: &str,
    ) -> Result<Vec<u8>, String> {
        let stream = tokio::net::TcpStream::connect(to)
            .await
            .map_err(|error| error.to_string())?;
        let server = ServerName::try_from(name.to_string()).map_err(|error| error.to_string())?;
        let mut tls = connector
            .connect(server, stream)
            .await
            .map_err(|error| error.to_string())?;
        let mut request = b"GET /".to_vec();
        request.extend_from_slice(ASKED);
        request.extend_from_slice(format!(" HTTP/1.1\r\nhost: {name}\r\n\r\n").as_bytes());
        tls.write_all(&request)
            .await
            .map_err(|error| error.to_string())?;
        let mut answer = Vec::new();
        tls.read_to_end(&mut answer)
            .await
            .map_err(|error| error.to_string())?;
        Ok(answer)
    }

    #[test]
    fn open_refuses_a_wrong_mode_origin_or_bind_before_any_panel() {
        let refused = [
            (
                "wan",
                "https://pc.example.test:8443",
                "192.168.1.10:8443",
                MODE_INVALID,
            ),
            (
                "LAN",
                "https://pc.example.test:8443",
                "192.168.1.10:8443",
                MODE_INVALID,
            ),
            (
                "",
                "https://pc.example.test:8443",
                "192.168.1.10:8443",
                MODE_INVALID,
            ),
            (
                "lan",
                "http://192.168.1.10:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "HTTPS://192.168.1.10:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                " https://192.168.1.10:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:8443/phone",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:8443//",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:8443/?a=1",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:8443?a=1",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:8443#top",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://me@pc.example.test:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://me:pw@pc.example.test:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://pc%2eexample.test:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://pc.example.test\\@x.test:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://pc .example.test:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://pc.example.test.:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://*.example.test:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://-pc.example.test:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://pc:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://[::1]:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://192.168.1:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://3232235786:8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://pc.example.test:",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://pc.example.test:08443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://pc.example.test:99999",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://pc.example.test:+8443",
                "192.168.1.10:8443",
                ORIGIN_INVALID,
            ),
            (
                "relay",
                "https://localhost:8443",
                "127.0.0.1:8443",
                ORIGIN_INVALID,
            ),
            (
                "relay",
                "https://phone.localhost",
                "127.0.0.1:8443",
                ORIGIN_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:8443",
                "192.168.1.10",
                BIND_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:8443",
                "192.168.1.10:0",
                BIND_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:80",
                "192.168.1.10:80",
                BIND_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:1023",
                "192.168.1.10:1023",
                BIND_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:8443",
                "192.168.1.10:08443",
                BIND_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:8443",
                " 192.168.1.10:8443",
                BIND_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:8443",
                "[::1]:8443",
                BIND_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:8443",
                "pc.example.test:8443",
                BIND_INVALID,
            ),
            (
                "lan",
                "https://192.168.1.10:8443",
                "192.168.1.11:8443",
                ADDRESS_MISMATCH,
            ),
            (
                "lan",
                "https://192.168.1.10:8443",
                "192.168.1.10:9443",
                ADDRESS_MISMATCH,
            ),
            (
                "lan",
                "https://pc.example.test",
                "192.168.1.10:8443",
                ADDRESS_MISMATCH,
            ),
            (
                "lan",
                "https://198.51.100.7:8443",
                "198.51.100.7:8443",
                ADDRESS_MISMATCH,
            ),
            (
                "lan",
                "https://127.0.0.1:8443",
                "127.0.0.1:8443",
                ADDRESS_MISMATCH,
            ),
            (
                "lan",
                "https://pc.example.test:8443",
                "127.0.0.1:8443",
                ADDRESS_MISMATCH,
            ),
            (
                "lan",
                "https://pc.example.test:8443",
                "0.0.0.0:8443",
                ADDRESS_MISMATCH,
            ),
            (
                "relay",
                "https://192.168.1.10:8443",
                "127.0.0.1:8443",
                ADDRESS_MISMATCH,
            ),
            (
                "relay",
                "https://127.0.0.1:8443",
                "127.0.0.1:8443",
                ADDRESS_MISMATCH,
            ),
            (
                "relay",
                "https://phone.example.test",
                "192.168.1.10:8443",
                ADDRESS_MISMATCH,
            ),
            (
                "relay",
                "https://phone.example.test",
                "0.0.0.0:8443",
                ADDRESS_MISMATCH,
            ),
            (
                "relay",
                "https://phone.example.test",
                "127.0.0.2:8443",
                ADDRESS_MISMATCH,
            ),
        ];
        for (mode, origin, bind, code) in refused {
            assert_eq!(
                plan(mode, origin, bind, false).err().as_deref(),
                Some(code),
                "{mode:?} {origin:?} {bind:?}"
            );
        }
    }

    #[test]
    fn open_writes_each_origin_one_way() {
        let cases = [
            (
                "lan",
                "https://192.168.1.10:8443",
                "192.168.1.10:8443",
                "192.168.1.10:8443",
            ),
            (
                "lan",
                "https://PC.Example.test:8443/",
                "10.0.0.5:8443",
                "pc.example.test:8443",
            ),
            (
                "relay",
                "https://phone.example.test",
                "127.0.0.1:8443",
                "phone.example.test",
            ),
            (
                "relay",
                "https://phone.example.test:443/",
                "127.0.0.1:9443",
                "phone.example.test",
            ),
            (
                "relay",
                "https://phone.example.test:10443",
                "127.0.0.1:9443",
                "phone.example.test:10443",
            ),
        ];
        for (mode, origin, bind, authority) in cases {
            let planned =
                plan(mode, origin, bind, false).unwrap_or_else(|code| panic!("{origin}: {code}"));
            assert_eq!(planned.authority, authority);
            assert_eq!(planned.origin, format!("https://{authority}"));
            assert_eq!(planned.bind.to_string(), bind);
        }
    }

    #[test]
    fn only_private_peers_reach_the_lan_seat_and_only_this_machine_the_relay_seat() {
        let ip = |text: &str| text.parse::<IpAddr>().expect("address");
        // Loopback reaches the LAN seat in tests only, where it stands in for the LAN.
        for allowed in [
            "192.168.1.20",
            "10.1.2.3",
            "172.16.0.1",
            "::ffff:192.168.1.20",
            "127.0.0.1",
        ] {
            assert!(peer_allowed(LAN, ip(allowed)), "{allowed}");
        }
        for refused in ["198.51.100.7", "192.0.2.1", "169.254.0.1", "::1", "fe80::1"] {
            assert!(!peer_allowed(LAN, ip(refused)), "{refused}");
        }
        assert!(peer_allowed(RELAY, ip("127.0.0.1")));
        for refused in ["192.168.1.20", "198.51.100.7", "::1"] {
            assert!(!peer_allowed(RELAY, ip(refused)), "{refused}");
        }
        assert!(!peer_allowed("wan", ip("127.0.0.1")));
    }

    #[tokio::test]
    async fn a_lan_seat_completes_a_real_handshake_for_its_address() {
        let port = free_loopback_port();
        let cert = TestCert::new(&["127.0.0.1"]);
        let origin = format!("https://127.0.0.1:{port}");
        let endpoint = open_with_bundle(
            LAN,
            &origin,
            &format!("127.0.0.1:{port}"),
            cert.bundle().as_bytes(),
        )
        .expect("LAN seat");
        assert_eq!(endpoint.origin, origin);
        assert_eq!(endpoint.authority, format!("127.0.0.1:{port}"));
        let listener = tokio::net::TcpListener::from_std(endpoint.listener).expect("listener");
        let at = listener.local_addr().expect("address");
        let connector = test_connector(&cert.ca);
        let (served, answer) = tokio::time::timeout(PATIENCE, async {
            tokio::join!(
                serve_one(&listener, &endpoint.acceptor, LAN),
                ask(&connector, at, "127.0.0.1"),
            )
        })
        .await
        .expect("the handshake settles");
        assert!(contains(&served.expect("served"), ASKED));
        let answer = answer.expect("answered");
        assert!(answer.starts_with(b"HTTP/1.1 200 OK"));
        assert!(contains(&answer, ANSWERED));
    }

    #[tokio::test]
    async fn a_relay_seat_answers_through_a_passthrough_that_carries_only_ciphertext() {
        let port = free_loopback_port();
        let cert = TestCert::new(&["phone.example.test"]);
        let endpoint = open_with_bundle(
            RELAY,
            "https://phone.example.test",
            &format!("127.0.0.1:{port}"),
            cert.bundle().as_bytes(),
        )
        .expect("relay seat");
        assert_eq!(endpoint.origin, "https://phone.example.test");
        assert_eq!(endpoint.authority, "phone.example.test");
        let listener = tokio::net::TcpListener::from_std(endpoint.listener).expect("listener");
        let (relay, carried) = passthrough(listener.local_addr().expect("address")).await;
        let connector = test_connector(&cert.ca);
        let (served, answer) = tokio::time::timeout(PATIENCE, async {
            tokio::join!(
                serve_one(&listener, &endpoint.acceptor, RELAY),
                ask(&connector, relay, "phone.example.test"),
            )
        })
        .await
        .expect("the handshake settles");
        assert!(contains(&served.expect("served"), ASKED));
        assert!(contains(&answer.expect("answered"), ANSWERED));
        let carried = carried.lock().expect("carried bytes").clone();
        assert_eq!(
            carried.first(),
            Some(&0x16),
            "a TLS handshake record goes first"
        );
        assert!(!contains(&carried, ASKED));
        assert!(!contains(&carried, ANSWERED));
        assert!(!contains(&carried, b"HTTP/1.1"));
    }

    #[tokio::test]
    async fn a_client_refuses_a_seat_whose_certificate_names_another_host() {
        let port = free_loopback_port();
        let cert = TestCert::new(&["pc.example.test"]);
        let endpoint = open_with_bundle(
            LAN,
            &format!("https://pc.example.test:{port}"),
            &format!("127.0.0.1:{port}"),
            cert.bundle().as_bytes(),
        )
        .expect("LAN seat");
        let listener = tokio::net::TcpListener::from_std(endpoint.listener).expect("listener");
        let at = listener.local_addr().expect("address");
        let connector = test_connector(&cert.ca);
        let (served, answer) = tokio::time::timeout(PATIENCE, async {
            tokio::join!(
                serve_one(&listener, &endpoint.acceptor, LAN),
                ask(&connector, at, "other.example.test"),
            )
        })
        .await
        .expect("the handshake settles");
        let refusal = answer.expect_err("a certificate for another host");
        assert!(refusal.contains("not valid for name"), "{refusal}");
        assert!(served.is_err());
    }

    #[tokio::test]
    async fn a_seat_refuses_plaintext_http() {
        let port = free_loopback_port();
        let cert = TestCert::new(&["127.0.0.1"]);
        let endpoint = open_with_bundle(
            LAN,
            &format!("https://127.0.0.1:{port}"),
            &format!("127.0.0.1:{port}"),
            cert.bundle().as_bytes(),
        )
        .expect("LAN seat");
        let listener = tokio::net::TcpListener::from_std(endpoint.listener).expect("listener");
        let at = listener.local_addr().expect("address");
        let plain = async {
            let mut stream = tokio::net::TcpStream::connect(at).await.expect("connect");
            stream
                .write_all(b"GET / HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n")
                .await
                .expect("write");
            let mut answer = Vec::new();
            // A reset after the refusal is a refusal too; what came first is kept.
            let _ = stream.read_to_end(&mut answer).await;
            answer
        };
        let (served, answer) = tokio::time::timeout(PATIENCE, async {
            tokio::join!(serve_one(&listener, &endpoint.acceptor, LAN), plain)
        })
        .await
        .expect("the refusal settles");
        assert!(served.is_err());
        assert!(!contains(&answer, b"HTTP/1.1"));
        assert!(!contains(&answer, ANSWERED));
    }

    #[test]
    fn open_refuses_a_certificate_that_does_not_name_the_origin() {
        let port = free_loopback_port();
        let bind = format!("127.0.0.1:{port}");
        let other = TestCert::new(&["other.example.test"]);
        let bundle = other.bundle();
        for origin in [
            format!("https://pc.example.test:{port}"),
            format!("https://127.0.0.1:{port}"),
        ] {
            assert_eq!(
                open_with_bundle(LAN, &origin, &bind, bundle.as_bytes())
                    .err()
                    .as_deref(),
                Some(NAME_MISMATCH),
                "{origin}"
            );
        }
        assert_eq!(
            open_with_bundle(
                RELAY,
                "https://phone.example.test",
                &bind,
                bundle.as_bytes()
            )
            .err()
            .as_deref(),
            Some(NAME_MISMATCH)
        );
    }

    #[test]
    fn open_refuses_a_key_that_is_not_the_certificates() {
        let port = free_loopback_port();
        let cert = TestCert::new(&["pc.example.test"]);
        let stranger = TestCert::new(&["pc.example.test"]);
        let bundle = Zeroizing::new(format!(
            "{}{}{}",
            cert.leaf,
            cert.issuer,
            stranger.key.as_str()
        ));
        assert_eq!(
            open_with_bundle(
                LAN,
                &format!("https://pc.example.test:{port}"),
                &format!("127.0.0.1:{port}"),
                bundle.as_bytes(),
            )
            .err()
            .as_deref(),
            Some(KEY_MISMATCH)
        );
    }

    #[test]
    fn open_refuses_a_bundle_without_one_chain_and_exactly_one_key() {
        let port = free_loopback_port();
        let origin = format!("https://pc.example.test:{port}");
        let bind = format!("127.0.0.1:{port}");
        let cert = TestCert::new(&["pc.example.test"]);
        let other = TestCert::new(&["pc.example.test"]);
        let (leaf, key) = (cert.leaf.as_str(), cert.key.as_str());
        let bundles = [
            String::new(),
            "not a PEM file".to_string(),
            format!("{leaf}{}", cert.issuer),
            key.to_string(),
            format!("{leaf}{key}{}", other.key.as_str()),
            format!("{leaf}-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n{key}"),
            format!(
                "{leaf}-----BEGIN CERTIFICATE-----\nnot base64!\n-----END CERTIFICATE-----\n{key}"
            ),
            format!("{leaf}{}", key.replace("-----END PRIVATE KEY-----\n", "")),
        ];
        for (index, bundle) in bundles.iter().enumerate() {
            assert_eq!(
                open_with_bundle(LAN, &origin, &bind, bundle.as_bytes())
                    .err()
                    .as_deref(),
                Some(BUNDLE_INVALID),
                "bundle {index}"
            );
        }
    }

    #[test]
    fn open_says_when_the_port_is_taken() {
        let taken = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        let port = taken.local_addr().expect("address").port();
        let cert = TestCert::new(&["127.0.0.1"]);
        assert_eq!(
            open_with_bundle(
                LAN,
                &format!("https://127.0.0.1:{port}"),
                &format!("127.0.0.1:{port}"),
                cert.bundle().as_bytes(),
            )
            .err()
            .as_deref(),
            Some(BIND_FAILED)
        );
    }

    #[test]
    fn the_bundle_read_refuses_a_large_file_a_folder_and_a_missing_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let large = dir.path().join("large.pem");
        std::fs::write(&large, vec![b'#'; MAX_BUNDLE_BYTES + 1]).expect("write");
        assert_eq!(read_bundle(&large).err().as_deref(), Some(FILE_TOO_LARGE));
        let fits = dir.path().join("fits.pem");
        std::fs::write(&fits, b"no key in here").expect("write");
        assert_eq!(read_bundle(&fits).map(|bytes| bytes.len()), Ok(14));
        assert_eq!(
            read_bundle(dir.path()).err().as_deref(),
            Some(FILE_UNREADABLE)
        );
        assert_eq!(
            read_bundle(&dir.path().join("missing.pem"))
                .err()
                .as_deref(),
            Some(FILE_UNREADABLE)
        );
    }
}
