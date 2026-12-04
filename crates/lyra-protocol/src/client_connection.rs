//! Connection lifecycle shared by the standalone client and compute host.
//! No application routes are installed here. The owner chooses the listener
//! address and supplies handlers that enforce project/tool authorization.
use std::{future::Future, io, sync::Arc, time::Duration};

use tokio::{net::TcpListener, sync::watch};

use crate::{
    client_link::{Handle, Link},
    client_store::{Credentials, HostStore},
    client_tls::{self, Host, HostLink},
};

// Bounded local diagnostic journal. Only call with locally generated event
// labels and error kinds; never include wire payloads, endpoints or secrets.
static LOG_PATH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn init_connection_log(data: &std::path::Path) {
    let _ = LOG_PATH.set(data.join("connection.log"));
}

pub fn connection_log(event: &str) {
    use std::io::Write;
    eprintln!("Lyra connection: {event}");
    let Some(path) = LOG_PATH.get() else { return; };
    let Ok(_guard) = LOG_LOCK.lock() else { return; };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    if std::fs::metadata(path).is_ok_and(|meta| meta.len() >= 512 * 1024) {
        let old = path.with_extension("log.1");
        let _ = std::fs::remove_file(&old);
        if std::fs::rename(path, old).is_err() { return; }
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{}.{:03} {event}", now.as_secs(), now.subsec_millis());
    }
}

const MIN_RETRY: Duration = Duration::from_secs(2);
const MAX_RETRY: Duration = Duration::from_secs(60);
const STABLE: Duration = Duration::from_secs(120);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

async fn stopped(stop: &mut watch::Receiver<bool>) {
    // Dropping the owner of the stop signal also requests shutdown.
    let _ = stop.wait_for(|value| *value).await;
}

async fn delay(stop: &mut watch::Receiver<bool>, duration: Duration) -> bool {
    tokio::select! {
        biased;
        _ = stopped(stop) => false,
        _ = tokio::time::sleep(duration) => true,
    }
}

/// Give the application handler a bounded opportunity to close its logical
/// sessions and cancel outstanding approvals after the link closes. A failed
/// cleanup terminates supervision, not a reconnect to a new epoch.
async fn drive(
    handle: Handle,
    stop: &mut watch::Receiver<bool>,
    handler: impl Future<Output = io::Result<()>>,
) -> io::Result<()> {
    let mut closed = handle.closed();
    tokio::pin!(handler);
    let result = tokio::select! {
        biased;
        _ = stopped(stop) => { connection_log("supervisor: stop requested"); None },
        _ = closed.wait_for(|value| *value) => { connection_log("supervisor: transport closed; draining epoch"); None },
        result = &mut handler => { connection_log("supervisor: application handler ended"); Some(result) },
    };
    handle.close();
    let result = match result {
        Some(result) => result,
        None => match tokio::time::timeout(CLEANUP_TIMEOUT, &mut handler).await {
            Ok(result) => result,
            Err(_) => {
                connection_log("supervisor: cleanup timed out; stopped for safety");
                return Err(io::Error::other("Lyra link cleanup timed out; supervision stopped"));
            }
        },
    };
    match &result {
        Ok(()) => connection_log("supervisor: epoch drained"),
        Err(error) => connection_log(&format!("supervisor: handler failed: {:?}", error.kind())),
    }
    result
}

/// The status is transport-only: Authenticated does not imply the compute
/// runtime, MCP dispatch, models or workspace tools are ready.
#[derive(Clone)]
pub enum ClientStatus {
    Connecting,
    Authenticated(Handle),
    Reconnecting { attempt: u32, delay: Duration },
    Stopped,
}

impl ClientStatus {
    pub fn handle(&self) -> Option<Handle> {
        match self {
            Self::Authenticated(handle) if !*handle.closed().borrow() => Some(handle.clone()),
            _ => None,
        }
    }
}

/// Run one outbound authenticated link at a time. Pass the fresh enrollment
/// link as initial only if it belongs to these saved credentials. Subsequent
/// attempts use the saved certificate and token; no queued RPC is retried.
/// The owner must stop and join this supervisor before forgetting/re-pairing.
pub async fn run_client<F, Fut>(
    credentials: &Credentials,
    initial: Option<Link>,
    mut stop: watch::Receiver<bool>,
    status: watch::Sender<ClientStatus>,
    mut handler: F,
) -> io::Result<()>
where
    F: FnMut(Link) -> Fut,
    Fut: Future<Output = io::Result<()>>,
{
    let result = client_loop(credentials, initial, &mut stop, &status, &mut handler).await;
    status.send_replace(ClientStatus::Stopped);
    result
}

async fn client_loop<F, Fut>(
    credentials: &Credentials,
    mut initial: Option<Link>,
    stop: &mut watch::Receiver<bool>,
    status: &watch::Sender<ClientStatus>,
    handler: &mut F,
) -> io::Result<()>
where
    F: FnMut(Link) -> Fut,
    Fut: Future<Output = io::Result<()>>,
{
    let mut retry = MIN_RETRY;
    let mut attempt = 0u32;
    loop {
        if *stop.borrow() { return Ok(()); }
        status.send_replace(ClientStatus::Connecting);
        let link = match initial.take() {
            Some(link) => Ok(link),
            None => tokio::select! {
                biased;
                _ = stopped(stop) => return Ok(()),
                result = client_tls::connect(&credentials.peer, &credentials.token) => result,
            },
        };
        match link {
            Ok(link) => {
                let started = tokio::time::Instant::now();
                let handle = link.handle();
                connection_log("client: authenticated");
                status.send_replace(ClientStatus::Authenticated(handle.clone()));
                drive(handle, stop, handler(link)).await?;
                if started.elapsed() >= STABLE { retry = MIN_RETRY; attempt = 0; }
            }
            Err(error) => {
                // No token, certificate, endpoint or peer-supplied error text.
                connection_log(&format!("client: authentication failed: {:?}", error.kind()));
            }
        }
        attempt = attempt.saturating_add(1);
        connection_log(&format!("client: retry {attempt} in {}s", retry.as_secs()));
        status.send_replace(ClientStatus::Reconnecting { attempt, delay: retry });
        if !delay(stop, retry).await { return Ok(()); }
        retry = (retry * 2).min(MAX_RETRY);
    }
}

#[derive(Clone, Debug)]
pub enum HostStatus {
    Listening,
    Authenticating,
    Authenticated,
    Stopped,
}

/// Bound authentication attempts independently of the active device leases.
pub async fn run_host<F, Fut>(
    listener: TcpListener,
    host: Arc<Host>,
    store: Arc<HostStore>,
    mut stop: watch::Receiver<bool>,
    status: watch::Sender<HostStatus>,
    mut handler: F,
) -> io::Result<()>
where
    F: FnMut(HostLink) -> Fut,
    Fut: Future<Output = io::Result<()>> + Send + 'static,
{
    let (shutdown, shutdown_rx) = watch::channel(false);
    let mut tasks = tokio::task::JoinSet::new();
    let result = async {
        loop {
            status.send_replace(if tasks.is_empty() { HostStatus::Listening } else { HostStatus::Authenticated });
            let socket = tokio::select! {
                biased;
                _ = stopped(&mut stop) => return Ok(()),
                joined = tasks.join_next(), if !tasks.is_empty() => {
                    if let Some(result) = joined { result.map_err(io::Error::other)??; }
                    continue;
                }
                result = listener.accept(), if tasks.len() < crate::client_tls::MAX_PAIRED_CLIENTS => result?.0,
            };
            if tasks.is_empty() { status.send_replace(HostStatus::Authenticating); }
            let link = tokio::select! {
                biased;
                _ = stopped(&mut stop) => return Ok(()),
                result = host.accept(socket, |token| store.enroll(token)) => result,
            };
            match link {
                Ok(link) => {
                    let handle = link.handle();
                    let future = handler(link);
                    let mut cancelled = shutdown_rx.clone();
                    connection_log("host: authenticated");
                    tasks.spawn(async move { drive(handle, &mut cancelled, future).await });
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {},
                Err(error) => {
                    connection_log(&format!("host: authentication failed: {:?}", error.kind()));
                    if !delay(&mut stop, Duration::from_secs(1)).await { return Ok(()); }
                }
            }
        }
    }.await;
    shutdown.send_replace(true);
    let mut result = result;
    while let Some(joined) = tasks.join_next().await {
        let drained = joined.map_err(io::Error::other).and_then(|value|value);
        if result.is_ok() { result = drained; }
    }
    status.send_replace(HostStatus::Stopped);
    result
}
