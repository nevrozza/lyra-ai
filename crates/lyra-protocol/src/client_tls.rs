//! TLS transport authentication for the paired-client link. No listener or
//! file access is created here. The owner provisions/persists identity and
//! credentials in private storage via the explicit integration boundary.
use std::{io, net::SocketAddr, sync::{Arc, Mutex}, time::{Duration, Instant}};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore, watch},
};
use tokio_rustls::{
    TlsAcceptor, TlsConnector, client, server,
    rustls::{self, ClientConfig, RootCertStore, ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName}},
};

use crate::{client_link::{Handle, Incoming, Link, Role}, client_pairing::{Bundle, Offer, Token, allowed_endpoint}};

const NAME: &str = "lyra-compute.local";
const ALPN: &[u8] = b"lyra-client/1";
const VERSION: u16 = 1;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_AUTH: usize = 1024;
const MAX_CERT: usize = 4096;
const MAX_PAIRING: usize = 8192;
const ATTEMPT_INTERVAL: Duration = Duration::from_secs(1);

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid Lyra TLS identity or authentication")
}

fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "Lyra device is not authorized")
}

fn fingerprint(cert: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = ring::digest::digest(&ring::digest::SHA256, cert);
    let mut result = String::with_capacity(64);
    for b in digest.as_ref() { let _ = write!(result, "{b:02x}"); }
    result
}

/// Persist these bytes as an owner-private identity, then reload them on
/// restart. Never expose the private key in a pairing bundle.
pub struct Identity {
    certificate: Vec<u8>,
    key: Vec<u8>,
    config: Arc<ServerConfig>,
}

impl Identity {
    pub fn generate() -> io::Result<Self> {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec![NAME.to_owned()]).map_err(io::Error::other)?;
        Self::from_der(cert.der().to_vec(), signing_key.serialize_der())
    }

    pub fn from_der(certificate: Vec<u8>, key: Vec<u8>) -> io::Result<Self> {
        if certificate.is_empty() || certificate.len() > MAX_CERT || key.is_empty() || key.len() > MAX_CERT {
            return Err(invalid());
        }
        let mut config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13]).map_err(io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(certificate.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.clone())))
            .map_err(io::Error::other)?;
        config.alpn_protocols = vec![ALPN.to_vec()];
        config.send_tls13_tickets = 0;
        config.max_early_data_size = 0;
        Ok(Self { certificate, key, config: Arc::new(config) })
    }

    pub fn certificate_der(&self) -> &[u8] { &self.certificate }
    pub fn private_key_der(&self) -> &[u8] { &self.key }
}

/// A pinned public certificate and network endpoint. This is safe to persist
/// alongside the private device credential. An endpoint change retains the
/// exact pinned certificate; a different identity requires re-pairing.
pub struct Peer {
    endpoint: SocketAddr,
    certificate: Vec<u8>,
}

impl Peer {
    pub fn from_der(endpoint: SocketAddr, certificate: Vec<u8>) -> io::Result<Self> {
        if !allowed_endpoint(endpoint)
            || certificate.is_empty() || certificate.len() > MAX_CERT {
            return Err(invalid());
        }
        // Validate that the exact public certificate is usable as a trust root.
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(certificate.clone())).map_err(io::Error::other)?;
        Ok(Self { endpoint, certificate })
    }

    /// Owner-directed relocation of the same identity, not a new pairing.
    /// Match the paired host's explicit private IPv4 listener restriction.
    pub fn relocated(&self, endpoint: SocketAddr) -> io::Result<Self> {
        if !allowed_endpoint(endpoint) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput,
                "Use the compute PC's private IPv4 address and port"));
        }
        Self::from_der(endpoint, self.certificate.clone())
    }

    pub fn endpoint(&self) -> SocketAddr { self.endpoint }
    pub fn certificate_der(&self) -> &[u8] { &self.certificate }

    async fn tls(&self) -> io::Result<client::TlsStream<TcpStream>> {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(self.certificate.clone())).map_err(io::Error::other)?;
        let mut config = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13]).map_err(io::Error::other)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![ALPN.to_vec()];
        config.resumption = rustls::client::Resumption::disabled();
        config.enable_early_data = false;
        let connector = TlsConnector::from(Arc::new(config));
        let stream = TcpStream::connect(self.endpoint).await?;
        stream.set_nodelay(true)?;
        let tls = connector.connect(ServerName::try_from(NAME).map_err(|_| invalid())?, stream).await?;
        let (_, connection) = tls.get_ref();
        // Keep normal certificate/signature/name/validity validation, AND
        // require the exact paired leaf, not another cert issued by it.
        if connection.alpn_protocol() != Some(ALPN)
            || !connection.peer_certificates().is_some_and(|certs|
                certs.len() == 1 && certs[0].as_ref() == self.certificate.as_slice()) {
            return Err(invalid());
        }
        Ok(tls)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PairingWire {
    version: u16,
    offer: String,
    certificate_der: String,
}

pub struct Pairing {
    peer: Peer,
    enrollment_token: Token,
}

impl Pairing {
    pub fn parse(text: &str) -> io::Result<Self> {
        if text.len() > MAX_PAIRING { return Err(invalid()); }
        let wire: PairingWire = serde_json::from_str(text).map_err(|_| invalid())?;
        if wire.version != VERSION { return Err(invalid()); }
        let bundle = Bundle::parse(&wire.offer)?;
        let cert = URL_SAFE_NO_PAD.decode(wire.certificate_der).map_err(|_| invalid())?;
        if fingerprint(&cert) != bundle.certificate_sha256 { return Err(invalid()); }
        Ok(Self { peer: Peer::from_der(bundle.endpoint, cert)?, enrollment_token: bundle.enrollment_token })
    }

    pub fn peer(&self) -> &Peer { &self.peer }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind { Enroll, Connect }

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthRequest {
    version: u16,
    kind: Kind,
    token: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum AuthReply {
    Connected { version: u16 },
    Enrolled { version: u16, token: String },
}

async fn read<T: DeserializeOwned>(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<T> {
    let len = stream.read_u32().await? as usize;
    if len == 0 || len > MAX_AUTH { return Err(invalid()); }
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

async fn write<T: Serialize>(stream: &mut (impl AsyncWrite + Unpin), message: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(message).map_err(|_| invalid())?;
    if bytes.is_empty() || bytes.len() > MAX_AUTH { return Err(invalid()); }
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await
}

async fn timed<T>(future: impl std::future::Future<Output = io::Result<T>>) -> io::Result<T> {
    tokio::time::timeout(HANDSHAKE_TIMEOUT, future).await.map_err(|_|
        io::Error::new(io::ErrorKind::TimedOut, "Lyra TLS authentication timed out"))?
}

/// Enrollment and the subsequent RPC link use the same TLS connection.
pub async fn enroll(
    pairing: Pairing,
    persist: impl FnOnce(&Peer, &Token) -> io::Result<()>,
) -> io::Result<Link> {
    timed(async move {
        let mut tls = pairing.peer.tls().await?;
        write(&mut tls, &AuthRequest { version: VERSION, kind: Kind::Enroll,
            token: pairing.enrollment_token.expose() }).await?;
        let AuthReply::Enrolled { version: VERSION, token } = read(&mut tls).await? else {
            return Err(denied());
        };
        let token = Token::parse(&token)?;
        persist(&pairing.peer, &token)?;
        Ok(Link::start(Role::Client, tls))
    }).await
}

pub async fn connect(peer: &Peer, token: &Token) -> io::Result<Link> {
    timed(async {
        let mut tls = peer.tls().await?;
        write(&mut tls, &AuthRequest { version: VERSION, kind: Kind::Connect, token: token.expose() }).await?;
        if !matches!(read::<AuthReply>(&mut tls).await?, AuthReply::Connected { version: VERSION }) {
            return Err(denied());
        }
        Ok(Link::start(Role::Client, tls))
    }).await
}

struct State {
    offer: Option<Offer>,
    token: Option<Token>,
    revoked: Option<watch::Sender<bool>>,
    blocked: bool,
    engine_control: bool,
    next_attempt: Option<Instant>,
}

/// One locally paired client and one active connection. The listener must
/// separately bound socket admission. One handshake is allowed at a time
/// and attempts are globally spaced by at least one second. It must
/// also use owner-private durable storage for persistence callbacks.
pub struct Host {
    identity: Identity,
    state: Mutex<State>,
    slot: Arc<Semaphore>,
}

impl Host {
    pub fn new(identity: Identity, token: Option<Token>) -> Self {
        Self {
            identity,
            state: Mutex::new(State { offer: None, token, revoked: None, blocked: false, engine_control: false, next_attempt: None }),
            slot: Arc::new(Semaphore::new(1)),
        }
    }

    /// Local owner state only; never expose credentials or pending secrets.
    pub fn pairing_status(&self) -> (bool, bool) {
        let state = self.state.lock().expect("host auth");
        (state.token.is_some(), state.blocked)
    }

    /// Non-secret stable enrollment identifier for owner-local history routing.
    pub fn paired_device_id(&self) -> Option<String> {
        let state = self.state.lock().expect("host auth");
        if state.blocked { return None; }
        state.token.as_ref().map(|token| token.device_id())
    }

    /// Separate, process-lifetime permission, granted only by the PC owner.
    pub fn set_engine_control(&self, enabled: bool) -> io::Result<()> {
        let mut state = self.state.lock().expect("host auth");
        if enabled && (state.blocked || state.token.is_none()) { return Err(denied()); }
        state.engine_control = enabled;
        Ok(())
    }

    pub fn engine_control_enabled(&self) -> bool {
        let state = self.state.lock().expect("host auth");
        state.engine_control && !state.blocked && state.token.is_some()
    }

    pub fn engine_control_for(&self, device_id: &str) -> bool {
        let state = self.state.lock().expect("host auth");
        state.engine_control && !state.blocked
            && state.token.as_ref().is_some_and(|token| token.device_id() == device_id)
    }

    /// The caller invokes this only on explicit local owner action. Pairing
    /// a replacement client requires revoking the old identity first.
    pub fn offer(&self, endpoint: SocketAddr) -> io::Result<String> {
        let mut state = self.state.lock().expect("host auth");
        if state.blocked || state.token.is_some() { return Err(denied()); }
        let offer = Offer::new(endpoint, fingerprint(&self.identity.certificate))?;
        let bundle = serde_json::to_string(&PairingWire { version: VERSION,
            offer: offer.copy_bundle()?, certificate_der: URL_SAFE_NO_PAD.encode(&self.identity.certificate) })?;
        if bundle.len() > MAX_PAIRING { return Err(invalid()); }
        state.offer = Some(offer);
        Ok(bundle)
    }

    /// Turning the listener off invalidates a one-time offer without
    /// revoking a previously enrolled device or changing its permissions.
    pub fn cancel_offer(&self) {
        self.state.lock().expect("host auth").offer = None;
    }

    /// Revoke in memory even if disk clearing fails. The owner must resolve
    /// a persistence failure before restarting, or the old token could reload.
    pub fn revoke(&self, clear: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let mut state = self.state.lock().expect("host auth");
        state.offer = None;
        state.token = None;
        state.engine_control = false;
        if let Some(revoked) = state.revoked.take() { revoked.send_replace(true); }
        state.blocked = true;
        clear()?;
        state.blocked = false;
        Ok(())
    }

    pub async fn accept(
        &self,
        socket: TcpStream,
        persist: impl FnOnce(&Token) -> io::Result<()>,
    ) -> io::Result<HostLink> {
        let permit = self.slot.clone().try_acquire_owned().map_err(|_| denied())?;
        {
            let mut state = self.state.lock().expect("host auth");
            let now = Instant::now();
            if state.blocked || state.next_attempt.is_some_and(|next| now < next) { return Err(denied()); }
            state.next_attempt = Some(now + ATTEMPT_INTERVAL);
        }
        timed(async move {
            socket.set_nodelay(true)?;
            let mut tls = TlsAcceptor::from(self.identity.config.clone()).accept(socket).await?;
            if tls.get_ref().1.alpn_protocol() != Some(ALPN) { return Err(invalid()); }
            let request: AuthRequest = read(&mut tls).await?;
            if request.version != VERSION { return Err(denied()); }
            let (reply, device_id, mut revoked) = {
                let mut state = self.state.lock().expect("host auth");
                if state.blocked { return Err(denied()); }
                let reply = match request.kind {
                    Kind::Enroll if state.token.is_none() => {
                        let token = state.offer.as_mut().ok_or_else(denied)?.redeem(&request.token)?;
                        state.offer = None;
                        // Never acknowledge enrollment until the owner store
                        // has durably saved the independent device token.
                        state.blocked = true;
                        persist(&token)?;
                        state.blocked = false;
                        let reply = AuthReply::Enrolled { version: VERSION, token: token.expose() };
                        state.token = Some(token);
                        reply
                    }
                    Kind::Connect if state.token.as_ref().is_some_and(|token| token.matches(&request.token)) =>
                        AuthReply::Connected { version: VERSION },
                    _ => return Err(denied()),
                };
                let (sender, receiver) = watch::channel(false);
                state.revoked = Some(sender);
                let device_id = state.token.as_ref().ok_or_else(denied)?.device_id();
                (reply, device_id, receiver)
            };
            tokio::select! {
                biased;
                _ = revoked.wait_for(|value| *value) => return Err(denied()),
                result = write(&mut tls, &reply) => result?,
            }
            if *revoked.borrow() { return Err(denied()); }
            Ok(HostLink::new(tls, permit, device_id, revoked))
        }).await
    }
}

/// Keep this owner object alive for the lifetime of the authenticated link.
/// Dropping it closes the connection and releases admission for a fresh one.
pub struct HostLink {
    link: Link,
    device_id: String,
    _permit: OwnedSemaphorePermit,
}

impl HostLink {
    fn new(tls: server::TlsStream<TcpStream>, permit: OwnedSemaphorePermit, device_id: String, mut revoked: watch::Receiver<bool>) -> Self {
        let link = Link::start(Role::Compute, tls);
        let handle = link.handle();
        if *revoked.borrow() { handle.close(); }
        let mut closed = handle.closed();
        tokio::spawn(async move {
            tokio::select! {
                _ = revoked.wait_for(|value| *value) => handle.close(),
                _ = closed.wait_for(|value| *value) => {},
            }
        });
        Self { link, device_id, _permit: permit }
    }

    pub fn device_id(&self) -> &str { &self.device_id }
    pub fn handle(&self) -> Handle { self.link.handle() }
    pub async fn recv(&mut self) -> Option<Incoming> { self.link.recv().await }
}
