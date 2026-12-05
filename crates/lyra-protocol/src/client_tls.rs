//! TLS transport authentication for the paired-client link. No listener or
//! file access is created here. The owner provisions/persists identity and
//! credentials in private storage via the explicit integration boundary.
use std::{collections::BTreeMap,io, net::SocketAddr, sync::{Arc, Mutex}, time::{Duration, Instant}};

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

use crate::{client_link::{Handle, Incoming, Link, Role}, client_pairing::{Bundle, Offer, ShortOffer, Token, normalize_code}};

const NAME: &str = "lyra-compute.local";
const ALPN: &[u8] = b"lyra-client/1";
const VERSION: u16 = 1;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_AUTH: usize = 1024;
const MAX_CERT: usize = 4096;
const MAX_PAIRING: usize = 8192;
const ATTEMPT_INTERVAL: Duration = Duration::from_secs(1);
const DISCOVERY: &[u8] = b"LYRA-PAIR-1\n";
const EXPORTER: &[u8] = b"EXPORTER-Lyra-SPAKE2-v1";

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

fn allowed_peer_endpoint(endpoint: SocketAddr) -> bool {
    matches!(endpoint, SocketAddr::V4(address) if address.port() != 0
        && (1..=223).contains(&address.ip().octets()[0]) && !address.ip().is_link_local())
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
        if !allowed_peer_endpoint(endpoint)
            || certificate.is_empty() || certificate.len() > MAX_CERT {
            return Err(invalid());
        }
        // Validate that the exact public certificate is usable as a trust root.
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(certificate.clone())).map_err(io::Error::other)?;
        Ok(Self { endpoint, certificate })
    }

    /// Owner-directed relocation of the same identity, not a new pairing.
    pub fn relocated(&self, endpoint: SocketAddr) -> io::Result<Self> {
        if !allowed_peer_endpoint(endpoint) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput,
                "Use a unicast IPv4 address and nonzero TCP port for Compute"));
        }
        Self::from_der(endpoint, self.certificate.clone())
    }

    pub fn endpoint(&self) -> SocketAddr { self.endpoint }
    pub fn fingerprint(&self) -> String { fingerprint(&self.certificate) }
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
enum Kind { Enroll, Connect, EnrollCode }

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
    CodeChallenge { version: u16, share: String, proof: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeConfirmation { proof: String }

fn share_bytes(value: &str) -> io::Result<Vec<u8>> {
    let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| invalid())?;
    validate_share(&bytes)?;
    Ok(bytes)
}

// spake2 0.4.0 decompresses Edwards points without checking subgroup
// membership. Its fixed masking points belong to the prime-order subgroup;
// restrict received points to canonical nonidentity members as well.
fn validate_share(bytes: &[u8]) -> io::Result<()> {
    use curve25519_dalek::{edwards::CompressedEdwardsY, traits::IsIdentity};
    if bytes.len() != 33 { return Err(invalid()); }
    let encoded: [u8; 32] = bytes[1..].try_into().map_err(|_| invalid())?;
    let point = CompressedEdwardsY(encoded).decompress().ok_or_else(invalid)?;
    if point.compress().to_bytes() != encoded || point.is_identity() || !point.is_torsion_free() {
        return Err(invalid());
    }
    Ok(())
}

fn pake_start(code: &str, client_side: bool) -> (spake2::Spake2<spake2::Ed25519Group>, Vec<u8>) {
    let password = spake2::Password::new(code.as_bytes());
    let client = spake2::Identity::new(b"lyra-client-pair-v1");
    let host = spake2::Identity::new(b"lyra-host-pair-v1");
    if client_side { spake2::Spake2::start_a(&password, &client, &host) }
    else { spake2::Spake2::start_b(&password, &client, &host) }
}

fn proof_input(binding: &[u8; 32], client_side: bool) -> Vec<u8> {
    let mut message = if client_side { b"lyra-client-confirm-v1".to_vec() }
        else { b"lyra-host-confirm-v1".to_vec() };
    message.extend_from_slice(binding);
    message
}

fn proof(key: &[u8], binding: &[u8; 32], client_side: bool) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key);
    URL_SAFE_NO_PAD.encode(ring::hmac::sign(&key, &proof_input(binding, client_side)).as_ref())
}

fn verify_proof(key: &[u8], binding: &[u8; 32], client_side: bool, candidate: &str) -> io::Result<()> {
    let bytes = URL_SAFE_NO_PAD.decode(candidate).map_err(|_| denied())?;
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key);
    ring::hmac::verify(&key, &proof_input(binding, client_side), &bytes).map_err(|_| denied())
}

/// Unauthenticated discovery supplies a candidate certificate only. It
/// never creates a code or exposes credentials. PAKE authenticates the
/// exact TLS channel before the certificate is persisted.
pub async fn discover(endpoint: SocketAddr) -> io::Result<Peer> {
    if !allowed_peer_endpoint(endpoint) { return Err(invalid()); }
    timed(async move {
        let mut stream = TcpStream::connect(endpoint).await?;
        stream.write_all(DISCOVERY).await?;
        stream.flush().await?;
        let length = stream.read_u32().await? as usize;
        if length == 0 || length > MAX_CERT { return Err(invalid()); }
        let mut certificate = vec![0; length];
        stream.read_exact(&mut certificate).await?;
        Peer::from_der(endpoint, certificate)
    }).await
}

/// Initial certificate trust is granted only after mutual PAKE proof bound
/// to the TLS exporter. The short code never appears on the wire.
pub async fn enroll_code(
    peer: &Peer, code: &str, persist: impl FnOnce(&Peer, &Token) -> io::Result<()>,
) -> io::Result<Link> {
    let code = zeroize::Zeroizing::new(normalize_code(code)?);
    timed(async {
        let mut tls = peer.tls().await?;
        let binding = tls.get_ref().1.export_keying_material([0u8; 32], EXPORTER, None).map_err(io::Error::other)?;
        let (pake, share) = pake_start(&code, true);
        write(&mut tls, &AuthRequest { version: VERSION, kind: Kind::EnrollCode,
            token: URL_SAFE_NO_PAD.encode(share) }).await?;
        let AuthReply::CodeChallenge { version: VERSION, share, proof: host_proof } = read(&mut tls).await? else {
            return Err(denied());
        };
        let key = zeroize::Zeroizing::new(pake.finish(&share_bytes(&share)?).map_err(|_| denied())?);
        verify_proof(&key, &binding, false, &host_proof)?;
        write(&mut tls, &CodeConfirmation { proof: proof(&key, &binding, true) }).await?;
        let AuthReply::Enrolled { version: VERSION, token } = read(&mut tls).await? else {
            return Err(denied());
        };
        let token = Token::parse(&token)?;
        persist(peer, &token)?;
        Ok(Link::start(Role::Client, tls))
    }).await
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

pub const MAX_PAIRED_CLIENTS: usize = 8;

struct Device {
    token: Token,
    slot: Arc<Semaphore>,
    revoked: Option<watch::Sender<bool>>,
    engine_control: bool,
}

impl Device {
    fn new(token: Token) -> Self {
        Self { token, slot: Arc::new(Semaphore::new(1)), revoked: None, engine_control: false }
    }
}

struct State {
    offer: Option<Offer>,
    short_offer: Option<ShortOffer>,
    devices: BTreeMap<String, Device>,
    blocked: bool,
    viewer_enabled: bool,
    next_attempt: Option<Instant>,
}

/// Serialize authentication attempts, not authenticated connections. Each
/// enrolled device owns a separate connection lease until its epoch drains.
pub struct Host {
    identity: Identity,
    state: Mutex<State>,
    handshake: Arc<Semaphore>,
}

impl Host {
    pub fn new(identity: Identity, tokens: Vec<Token>) -> Self {
        assert!(tokens.len() <= MAX_PAIRED_CLIENTS);
        let devices = tokens.into_iter().map(|token| (token.device_id(), Device::new(token))).collect();
        Self {
            identity,
            state: Mutex::new(State { offer: None, short_offer: None, devices, blocked: false, viewer_enabled: false, next_attempt: None }),
            handshake: Arc::new(Semaphore::new(1)),
        }
    }

    pub fn pairing_status(&self) -> (bool, bool) {
        let state = self.state.lock().expect("host auth");
        (!state.devices.is_empty(), state.blocked)
    }

    pub fn paired_devices(&self) -> Vec<String> {
        self.state.lock().expect("host auth").devices.keys().cloned().collect()
    }

    /// Separate process-lifetime permission for the selected device only.
    pub fn set_engine_control(&self, device_id: &str, enabled: bool) -> io::Result<()> {
        let mut state = self.state.lock().expect("host auth");
        if state.blocked { return Err(denied()); }
        state.devices.get_mut(device_id).ok_or_else(denied)?.engine_control = enabled;
        Ok(())
    }

    pub fn set_viewer_enabled(&self, enabled: bool) {
        self.state.lock().expect("host auth").viewer_enabled = enabled;
    }

    pub fn viewer_enabled(&self) -> bool {
        let state = self.state.lock().expect("host auth");
        state.viewer_enabled && !state.blocked
    }

    pub fn viewer_enabled_for(&self, device_id: &str) -> bool {
        let state = self.state.lock().expect("host auth");
        state.viewer_enabled && !state.blocked && state.devices.contains_key(device_id)
    }

    pub fn engine_control_for(&self, device_id: &str) -> bool {
        let state = self.state.lock().expect("host auth");
        !state.blocked && state.devices.get(device_id).is_some_and(|device| device.engine_control)
    }

    /// Only explicit owner actions create offers; enrollment is bounded.
    pub fn offer(&self, endpoint: SocketAddr) -> io::Result<String> {
        let mut state = self.state.lock().expect("host auth");
        if state.blocked || state.devices.len() >= MAX_PAIRED_CLIENTS { return Err(denied()); }
        let offer = Offer::new(endpoint, fingerprint(&self.identity.certificate))?;
        let bundle = serde_json::to_string(&PairingWire { version: VERSION,
            offer: offer.copy_bundle()?, certificate_der: URL_SAFE_NO_PAD.encode(&self.identity.certificate) })?;
        if bundle.len() > MAX_PAIRING { return Err(invalid()); }
        state.short_offer = None;
        state.offer = Some(offer);
        Ok(bundle)
    }

    pub fn offer_code(&self) -> io::Result<(String, u64, u8)> {
        let mut state = self.state.lock().expect("host auth");
        if state.blocked || state.devices.len() >= MAX_PAIRED_CLIENTS { return Err(denied()); }
        let offer = ShortOffer::new()?;
        let view = offer.view().ok_or_else(denied)?;
        state.offer = None;
        state.short_offer = Some(offer);
        Ok(view)
    }

    pub fn code_status(&self) -> Option<(String, u64, u8)> {
        let state = self.state.lock().expect("host auth");
        if state.blocked || state.devices.len() >= MAX_PAIRED_CLIENTS { return None; }
        state.short_offer.as_ref()?.view()
    }

    /// Turning the listener off invalidates a one-time offer without
    /// revoking a previously enrolled device or changing its permissions.
    pub fn cancel_offer(&self) {
        let mut state = self.state.lock().expect("host auth");
        state.offer = None;
        state.short_offer = None;
    }

    /// Revoke one device without touching other grants or active links.
    /// On a durable storage failure, fail closed for the whole host.
    pub fn revoke_device(&self, id: &str, clear: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let mut state = self.state.lock().expect("host auth");
        if state.blocked { return Err(denied()); }
        let device = state.devices.remove(id).ok_or_else(denied)?;
        if let Some(revoked) = device.revoked { revoked.send_replace(true); }
        if let Err(error) = clear() {
            state.blocked = true;
            state.offer = None;
            state.short_offer = None;
            for device in state.devices.values_mut() {
                device.engine_control = false;
                if let Some(revoked) = device.revoked.take() { revoked.send_replace(true); }
            }
            return Err(error);
        }
        Ok(())
    }

    /// Explicit owner reset also recovers a blocked credential store.
    pub fn revoke_all(&self, clear: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let mut state = self.state.lock().expect("host auth");
        state.offer = None;
        state.short_offer = None;
        state.viewer_enabled = false;
        for (_, device) in std::mem::take(&mut state.devices) {
            if let Some(revoked) = device.revoked { revoked.send_replace(true); }
        }
        state.blocked = true;
        clear()?;
        state.blocked = false;
        Ok(())
    }

    pub async fn accept(
        &self,
        mut socket: TcpStream,
        persist: impl FnOnce(&Token) -> io::Result<()>,
    ) -> io::Result<HostLink> {
        let _handshake = self.handshake.clone().try_acquire_owned().map_err(|_| denied())?;
        {
            let mut state = self.state.lock().expect("host auth");
            let now = Instant::now();
            if state.blocked || state.next_attempt.is_some_and(|next| now < next) { return Err(denied()); }
            state.next_attempt = Some(now + ATTEMPT_INTERVAL);
        }
        timed(async move {
            socket.set_nodelay(true)?;
            let mut first = [0; 1];
            if socket.peek(&mut first).await? == 0 { return Err(invalid()); }
            if first[0] == DISCOVERY[0] {
                let mut magic = [0u8; DISCOVERY.len()];
                socket.read_exact(&mut magic).await?;
                if magic.as_slice() != DISCOVERY { return Err(invalid()); }
                socket.write_u32(self.identity.certificate.len() as u32).await?;
                socket.write_all(&self.identity.certificate).await?;
                socket.shutdown().await?;
                return Err(io::Error::from(io::ErrorKind::WouldBlock));
            }
            let mut tls = TlsAcceptor::from(self.identity.config.clone()).accept(socket).await?;
            if tls.get_ref().1.alpn_protocol() != Some(ALPN) { return Err(invalid()); }
            let request: AuthRequest = read(&mut tls).await?;
            if request.version != VERSION { return Err(denied()); }
            let code_generation = if matches!(&request.kind, Kind::EnrollCode) {
                let (code, generation) = {
                    let mut state = self.state.lock().expect("host auth");
                    if state.blocked || state.devices.len() >= MAX_PAIRED_CLIENTS { return Err(denied()); }
                    state.short_offer.as_mut().ok_or_else(denied)?.begin()?
                };
                let code = zeroize::Zeroizing::new(code);
                let binding = tls.get_ref().1.export_keying_material([0u8; 32], EXPORTER, None).map_err(io::Error::other)?;
                let (pake, share) = pake_start(&code, false);
                let key = zeroize::Zeroizing::new(pake.finish(&share_bytes(&request.token)?).map_err(|_| denied())?);
                write(&mut tls, &AuthReply::CodeChallenge { version: VERSION,
                    share: URL_SAFE_NO_PAD.encode(share), proof: proof(&key, &binding, false) }).await?;
                let confirmation: CodeConfirmation = read(&mut tls).await?;
                verify_proof(&key, &binding, true, &confirmation.proof)?;
                Some(generation)
            } else { None };
            let (reply, device_id, permit, mut revoked) = {
                let mut state = self.state.lock().expect("host auth");
                if state.blocked { return Err(denied()); }
                let (reply, device_id) = match request.kind {
                    Kind::Enroll | Kind::EnrollCode if state.devices.len() < MAX_PAIRED_CLIENTS => {
                        let token = if let Some(generation) = code_generation {
                            state.short_offer.as_ref().ok_or_else(denied)?.consume(&generation)?;
                            Token::generate()?
                        } else {
                            state.offer.as_mut().ok_or_else(denied)?.redeem(&request.token)?
                        };
                        state.offer = None;
                        state.short_offer = None;
                        let device_id = token.device_id();
                        if state.devices.contains_key(&device_id) { return Err(denied()); }
                        if let Err(error) = persist(&token) {
                            state.blocked = true;
                            for device in state.devices.values_mut() {
                                device.engine_control = false;
                                if let Some(revoked) = device.revoked.take() { revoked.send_replace(true); }
                            }
                            return Err(error);
                        }
                        let reply = AuthReply::Enrolled { version: VERSION, token: token.expose() };
                        state.devices.insert(device_id.clone(), Device::new(token));
                        (reply, device_id)
                    }
                    Kind::Connect => {
                        let id = state.devices.iter().find(|(_, device)| device.token.matches(&request.token))
                            .map(|(id, _)| id.clone()).ok_or_else(denied)?;
                        (AuthReply::Connected { version: VERSION }, id)
                    }
                    _ => return Err(denied()),
                };
                let device = state.devices.get_mut(&device_id).ok_or_else(denied)?;
                let permit = device.slot.clone().try_acquire_owned().map_err(|_| denied())?;
                let (sender, receiver) = watch::channel(false);
                device.revoked = Some(sender);
                (reply, device_id, permit, receiver)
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

#[cfg(test)]
mod pairing_proof_tests {
    use super::*;
    #[test]
    fn public_relay_address_preserves_the_pinned_compute_identity() {
        let local = "127.0.0.1:8789".parse().unwrap();
        let relay = "78.17.98.102:8789".parse().unwrap();
        let certificate = Identity::generate().unwrap().certificate_der().to_vec();
        let peer = Peer::from_der(local, certificate.clone()).unwrap();

        assert_eq!(Peer::from_der(relay, certificate).unwrap().endpoint(), relay);
        let relocated = peer.relocated(relay).unwrap();
        assert_eq!(relocated.endpoint(), relay);
        assert_eq!(relocated.certificate_der(), peer.certificate_der());
        assert!(!crate::client_pairing::allowed_endpoint(relay));

        for invalid in ["0.0.0.0:8789", "169.254.1.1:8789", "224.0.0.1:8789",
            "255.255.255.255:8789", "[::1]:8789", "78.17.98.102:0"] {
            assert!(peer.relocated(invalid.parse().unwrap()).is_err());
        }
    }

    #[tokio::test]
    async fn discovery_does_not_create_offer_and_enrollment_requires_code() {
        let host = Host::new(Identity::generate().unwrap(), vec![]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap();

        // A probe is unauthenticated and must not create an offer or a
        // device credential, even though it returns the public certificate.
        let (discovered, probe) = tokio::join!(discover(endpoint), async {
            let (socket, _) = listener.accept().await.unwrap();
            host.accept(socket, |_| panic!("Probe must not enroll")).await
        });
        let peer = discovered.unwrap();
        assert_eq!(peer.certificate_der(), host.identity.certificate_der());
        assert_eq!(probe.err().unwrap().kind(), io::ErrorKind::WouldBlock);
        assert!(host.code_status().is_none());
        assert_eq!(host.pairing_status(), (false, false));

        let (code, _, attempts) = host.offer_code().unwrap();
        assert_eq!(attempts, 5);
        let incorrect = if code == "ABC-DEF" { "ABC-DEG" } else { "ABC-DEF" };
        tokio::time::sleep(ATTEMPT_INTERVAL + Duration::from_millis(50)).await;
        let (client, server) = tokio::join!(
            enroll_code(&peer, incorrect, |_, _| panic!("Wrong code must not persist")),
            async {
                let (socket, _) = listener.accept().await.unwrap();
                host.accept(socket, |_| panic!("Wrong code must not enroll")).await
            }
        );
        assert!(client.is_err());
        assert!(server.is_err());
        assert_eq!(host.code_status().unwrap().2, 4);
        assert_eq!(host.pairing_status(), (false, false));

        tokio::time::sleep(ATTEMPT_INTERVAL + Duration::from_millis(50)).await;
        let mut client_device = None;
        let mut host_device = None;
        let (client, server) = tokio::join!(
            enroll_code(&peer, &code, |saved_peer, token| {
                assert_eq!(saved_peer.certificate_der(), host.identity.certificate_der());
                client_device = Some(token.device_id());
                Ok(())
            }),
            async {
                let (socket, _) = listener.accept().await.unwrap();
                host.accept(socket, |token| {
                    host_device = Some(token.device_id());
                    Ok(())
                }).await
            }
        );
        let client = client.unwrap();
        let server = server.unwrap();
        assert_eq!(client_device, host_device);
        assert_eq!(host.paired_devices(), vec![host_device.clone().unwrap()]);
        assert_eq!(host.pairing_status(), (true, false));
        assert!(host.code_status().is_none());
        assert_eq!(Some(server.device_id().to_owned()), host_device);
        drop(client);
        drop(server);
    }

    #[tokio::test]
    async fn two_clients_have_independent_connection_leases_and_grants() {
        let a=Token::generate().unwrap();
        let b=Token::generate().unwrap();
        let host=Host::new(Identity::generate().unwrap(),vec![Token::parse(&a.expose()).unwrap(),Token::parse(&b.expose()).unwrap()]);
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer=Peer::from_der(listener.local_addr().unwrap(),host.identity.certificate_der().to_vec()).unwrap();
        let (ca,ha)=tokio::join!(connect(&peer,&a),async{
            host.accept(listener.accept().await.unwrap().0, |_|panic!("Unexpected enrollment")).await
        });
        let (ca,ha)=(ca.unwrap(),ha.unwrap());
        tokio::time::sleep(ATTEMPT_INTERVAL+Duration::from_millis(50)).await;
        let (cb,hb)=tokio::join!(connect(&peer,&b),async{
            host.accept(listener.accept().await.unwrap().0, |_|panic!("Unexpected enrollment")).await
        });
        let (cb,hb)=(cb.unwrap(),hb.unwrap());
        assert_ne!(ha.device_id(),hb.device_id());
        host.set_engine_control(ha.device_id(),true).unwrap();
        assert!(host.engine_control_for(ha.device_id()));
        assert!(!host.engine_control_for(hb.device_id()));
        tokio::time::sleep(ATTEMPT_INTERVAL+Duration::from_millis(50)).await;
        let (duplicate,refused)=tokio::join!(connect(&peer,&a),async{
            host.accept(listener.accept().await.unwrap().0, |_|panic!("Unexpected enrollment")).await
        });
        assert!(duplicate.is_err()&&refused.is_err());
        let mut closed=ha.handle().closed();
        host.revoke_device(ha.device_id(),||Ok(())).unwrap();
        tokio::time::timeout(Duration::from_secs(2),closed.wait_for(|v|*v)).await.unwrap().unwrap();
        assert!(!*hb.handle().closed().borrow());
        assert_eq!(host.paired_devices(),vec![b.device_id()]);
        assert!(!host.engine_control_for(ha.device_id()));
        drop((ca,ha,cb,hb));
    }

    #[test]
    fn reject_invalid_or_non_prime_order_shares() {
        use curve25519_dalek::{constants::{ED25519_BASEPOINT_POINT, EIGHT_TORSION}, traits::IsIdentity};
        use spake2::{Ed25519Group, Group};
        for point in [Ed25519Group::const_m(), Ed25519Group::const_n(), Ed25519Group::const_s()] {
            assert!(point.is_torsion_free());
            assert!(!point.is_identity());
        }
        let mut encoded = vec![b'A'];
        encoded.extend_from_slice(ED25519_BASEPOINT_POINT.compress().as_bytes());
        assert!(validate_share(&encoded).is_ok());
        for point in EIGHT_TORSION {
            encoded.truncate(1);
            encoded.extend_from_slice(point.compress().as_bytes());
            assert!(validate_share(&encoded).is_err());
            if !point.is_identity() {
                encoded.truncate(1);
                encoded.extend_from_slice((ED25519_BASEPOINT_POINT + point).compress().as_bytes());
                assert!(validate_share(&encoded).is_err());
            }
        }
        let (_, share) = pake_start("ABC-DEF", true);
        assert!(validate_share(&share).is_ok());
        let (_, share) = pake_start("ABC-DEF", false);
        assert!(validate_share(&share).is_ok());
    }

    #[test]
    fn matching_password_and_channel_required() {
        let (a, a_share) = pake_start("ABC-DEF", true);
        let (b, b_share) = pake_start("ABC-DEF", false);
        let a = a.finish(&b_share).unwrap();
        let b = b.finish(&a_share).unwrap();
        let binding = [4; 32];
        let host = proof(&b, &binding, false);
        assert!(verify_proof(&a, &binding, false, &host).is_ok());
        assert!(verify_proof(&a, &[5; 32], false, &host).is_err());
        assert!(verify_proof(&a, &binding, true, &host).is_err());
        let (a, a_share) = pake_start("ABC-DEF", true);
        let (b, b_share) = pake_start("ABC-DEG", false);
        let a = a.finish(&b_share).unwrap();
        let b = b.finish(&a_share).unwrap();
        assert!(verify_proof(&a, &binding, false, &proof(&b, &binding, false)).is_err());
    }
}
