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
        _ = stopped(stop) => None,
        _ = closed.wait_for(|value| *value) => None,
        result = &mut handler => Some(result),
    };
    handle.close();
    match result {
        Some(result) => result,
        None => tokio::time::timeout(CLEANUP_TIMEOUT, &mut handler).await
            .map_err(|_| io::Error::other("Lyra link cleanup timed out; supervision stopped"))?,
    }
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
                status.send_replace(ClientStatus::Authenticated(handle.clone()));
                drive(handle, stop, handler(link)).await?;
                if started.elapsed() >= STABLE { retry = MIN_RETRY; attempt = 0; }
            }
            Err(error) => {
                // No token, certificate, endpoint or peer-supplied error text.
                eprintln!("Lyra client authentication failed: {:?}", error.kind());
            }
        }
        attempt = attempt.saturating_add(1);
        status.send_replace(ClientStatus::Reconnecting { attempt, delay: retry });
        if !delay(stop, retry).await { return Ok(()); }
        retry = (retry * 2).min(MAX_RETRY);
    }
}

#[derive(Clone, Debug)]
pub enum HostStatus {
    Listening,
    Authenticating,
    Authenticated { device_id: String },
    Stopped,
}

/// Run an explicitly owner-bound listener. It accepts at most one socket
/// into application memory at a time, and holds the authenticated host
/// lease until its handler has completed cleanup. The kernel backlog and
/// TLS admission are not a general denial-of-service defense.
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
    Fut: Future<Output = io::Result<()>>,
{
    let result = async {
        loop {
            status.send_replace(HostStatus::Listening);
            let socket = tokio::select! {
                biased;
                _ = stopped(&mut stop) => return Ok(()),
                result = listener.accept() => result?.0,
            };
            status.send_replace(HostStatus::Authenticating);
            let link = tokio::select! {
                biased;
                _ = stopped(&mut stop) => return Ok(()),
                result = host.accept(socket, |token| store.enroll(token)) => result,
            };
            match link {
                Ok(link) => {
                    let handle = link.handle();
                    status.send_replace(HostStatus::Authenticated { device_id: link.device_id().to_owned() });
                    drive(handle, &mut stop, handler(link)).await?;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {},
                Err(error) => {
                    eprintln!("Lyra host authentication failed: {:?}", error.kind());
                    if !delay(&mut stop, Duration::from_secs(1)).await { return Ok(()); }
                }
            }
        }
    }.await;
    status.send_replace(HostStatus::Stopped);
    result
}
