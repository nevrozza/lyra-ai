//! Owner-enabled, read-only HTTPS viewer. No general dashboard router,
//! no local-project state, no paired RPC or launcher operations.
use std::{convert::Infallible, io, net::{IpAddr, SocketAddr}, sync::{Arc, atomic::{AtomicBool, Ordering}}, time::Duration};
use axum::{Json, body::Body, http::{Method, Request, StatusCode, header}, response::{Html, IntoResponse, Response}};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use lyra_protocol::client_pairing::Token;
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::Mutex, task::{JoinHandle, JoinSet}};
use tokio_rustls::{TlsAcceptor, rustls::{self, ServerConfig, pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer}}};

use super::paired_dashboard::Dashboard;

const PORT: u16 = 8791;
const MAX_CONNECTIONS: usize = 16;
const PAGE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/network-dashboard.html"));
const SCRIPT: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/network-dashboard.js"));
const CSS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/app.css"));
const ICON: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/lyra.svg"));

struct Running {
    url: String,
    fingerprint: String,
    certificate: String,
    enabled: Arc<AtomicBool>,
    task: JoinHandle<()>,
}
impl Drop for Running {
    fn drop(&mut self) {
        self.enabled.store(false, Ordering::Release);
        self.task.abort();
    }
}

pub(super) struct NetworkDashboard {
    address: SocketAddr,
    dashboard: Arc<Dashboard>,
    running: Mutex<Option<Running>>,
}

impl NetworkDashboard {
    pub(super) fn new(endpoint: SocketAddr, dashboard: Arc<Dashboard>) -> Self {
        Self { address: SocketAddr::new(endpoint.ip(), PORT), dashboard, running: Mutex::new(None) }
    }
    fn available(&self) -> bool {
        matches!(self.address.ip(), IpAddr::V4(ip) if ip.is_private())
    }
    fn describe(&self, running: Option<&Running>) -> Value {
        if let Some(running) = running.filter(|running| !running.task.is_finished()) {
            json!({"available":true, "enabled":true, "url":running.url,
                "fingerprint":running.fingerprint, "certificate_der":running.certificate})
        } else {
            json!({"available": self.available(), "enabled":false})
        }
    }
    pub(super) async fn status(&self) -> Value {
        let running = self.running.lock().await;
        self.describe(running.as_ref())
    }
    pub(super) async fn set_enabled(&self, enabled: bool) -> Result<Value, (StatusCode, &'static str)> {
        let mut running = self.running.lock().await;
        if !enabled {
            if let Some(old) = running.take() {
                old.enabled.store(false, Ordering::Release);
                old.task.abort();
                // Wait for the listener's JoinSet to be dropped. Its child
                // connections are aborted too; there is no reusable token.
                let _ = tokio::time::timeout(Duration::from_secs(2), async {
                    while !old.task.is_finished() { tokio::time::sleep(Duration::from_millis(10)).await; }
                }).await;
            }
            return Ok(self.describe(None));
        }
        if !self.available() {
            return Err((StatusCode::BAD_REQUEST, "Select a private LAN IPv4 address first"));
        }
        if running.as_ref().is_some_and(|running| !running.task.is_finished()) {
            return Ok(self.describe(running.as_ref()));
        }
        *running = None;
        let listener = TcpListener::bind(self.address).await
            .map_err(|_| (StatusCode::CONFLICT, "Could not bind HTTPS viewer port 8791 on selected address"))?;
        let (acceptor, certificate, fingerprint) = identity(self.address.ip())
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Could not create network dashboard TLS identity"))?;
        let token = Arc::new(Token::generate().map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Could not create viewer key"))?);
        let url = format!("https://{}/#{}", self.address, token.expose());
        let enabled = Arc::new(AtomicBool::new(true));
        let task = tokio::spawn(serve(listener, acceptor, token, enabled.clone(), self.dashboard.clone(), self.address.to_string()));
        *running = Some(Running { url, fingerprint, certificate, enabled, task });
        Ok(self.describe(running.as_ref()))
    }
}

fn identity(ip: IpAddr) -> io::Result<(TlsAcceptor, String, String)> {
    // rcgen interprets the textual IP as an IP SAN, not a DNS name.
    let rcgen::CertifiedKey { cert, signing_key } =
        rcgen::generate_simple_self_signed(vec![ip.to_string()]).map_err(io::Error::other)?;
    let bytes = cert.der().to_vec();
    let fingerprint = ring::digest::digest(&ring::digest::SHA256, &bytes).as_ref().iter()
        .map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":");
    let certificate = STANDARD.encode(&bytes);
    let mut config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13]).map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(bytes)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(signing_key.serialize_der()))).map_err(io::Error::other)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config.send_tls13_tickets = 0;
    config.max_early_data_size = 0;
    Ok((TlsAcceptor::from(Arc::new(config)), certificate, fingerprint))
}

async fn serve(listener: TcpListener, acceptor: TlsAcceptor, token: Arc<Token>, enabled: Arc<AtomicBool>, dashboard: Arc<Dashboard>, host: String) {
    // The JoinSet owns every accepted connection; dropping the listener
    // task closes existing connections as well as future admission.
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = connections.join_next(), if !connections.is_empty() => {},
            accepted = listener.accept() => {
                let Ok((socket, peer)) = accepted else { break; };
                if connections.len() >= MAX_CONNECTIONS || !matches!(peer.ip(), IpAddr::V4(ip) if ip.is_private()) {
                    continue;
                }
                let (acceptor, token, enabled, dashboard, host) = (acceptor.clone(), token.clone(), enabled.clone(), dashboard.clone(), host.clone());
                connections.spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(20), async move {
                        let Ok(tls) = acceptor.accept(socket).await else { return; };
                        let service = service_fn(move |request| {
                            let (token, enabled, dashboard, host) = (token.clone(), enabled.clone(), dashboard.clone(), host.clone());
                            async move { Ok::<_, Infallible>(handle(request, &token, &enabled, &dashboard, &host).await) }
                        });
                        let _ = http1::Builder::new().keep_alive(false).max_buf_size(16384)
                            .serve_connection(TokioIo::new(tls), service).await;
                    }).await;
                });
            }
        }
    }
}

async fn handle(request: Request<Incoming>, token: &Token, enabled: &AtomicBool, dashboard: &Dashboard, host: &str) -> Response<Body> {
    let headers = request.headers();
    let origin = format!("https://{host}");
    let valid = enabled.load(Ordering::Acquire) && request.method() == Method::GET
        && headers.get(header::HOST).is_some_and(|value| value.as_bytes() == host.as_bytes())
        && headers.get(header::ORIGIN).is_none_or(|value| value.as_bytes() == origin.as_bytes())
        && request.uri().query().is_none();
    let response = if !valid {
        StatusCode::FORBIDDEN.into_response()
    } else {
        match request.uri().path() {
            "/" => Html(PAGE).into_response(),
            "/viewer.js" => ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], SCRIPT).into_response(),
            "/app.css" => ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], CSS).into_response(),
            "/lyra.svg" => ([(header::CONTENT_TYPE, "image/svg+xml")], ICON).into_response(),
            "/api/status" => {
                let authorized = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok())
                    .and_then(|value| value.strip_prefix("Bearer ")).is_some_and(|value| token.matches(value));
                if !authorized { StatusCode::UNAUTHORIZED.into_response() }
                else if let Some(status) = dashboard.network_overview().await {
                    if enabled.load(Ordering::Acquire) { Json(status).into_response() }
                    else { StatusCode::FORBIDDEN.into_response() }
                }
                else { StatusCode::SERVICE_UNAVAILABLE.into_response() }
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    };
    lyra_protocol::owner_http::protect(response)
}
