//! Bounded, symmetric RPC over an already authenticated, encrypted byte stream.
//! This layer does not establish trust or open sockets. The transport adapter
//! must finish pairing/authentication before starting a Link. A Link is one
//! connection epoch: never transfer outstanding calls to a replacement stream.
use std::{collections::BTreeMap, io, sync::{Arc, Mutex}, time::{Duration, Instant}};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, oneshot, watch},
};

const VERSION: u16 = 1;
static NEXT_LOCAL_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
// Existing Node frames are bounded to 32 MiB. Allow room for the link envelope.
const MAX_FRAME: usize = 32 * 1024 * 1024 + 64 * 1024;
const MAX_CALLS: usize = 4;
// Leave one client-side slot for manifest synchronization, even when
// local HTTP callers occupy all of their available capacity.
const MAX_CLIENT_CALLS: usize = MAX_CALLS - 1;
const MAX_STATUS_FRAME: usize = 128 * 1024;
const STATUS_MAX_AGE: Duration = Duration::from_secs(20);
const FRAME_TIMEOUT: Duration = Duration::from_secs(30);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
fn disconnected() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted,
        "Lyra link lost; outcome may be unknown, inspect state before retrying")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role { Client, Compute }

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Mcp { message: Value },
    // Owner chat UI only. Fixed operations, never an arbitrary HTTP proxy.
    ClientChat { action: ClientChat },
    // Initial or additive epoch manifest; the host never interprets these paths locally.
    Projects { projects: Vec<Project> },
    // Fixed provider lifecycle operations, not a command or path surface.
    EngineControl { engine: Engine, action: EngineAction },
    // Identifiers refer to client-owned, already approved projects. A compute
    // peer cannot submit a path or change local workspace authorization.
    OpenWorkspace { project_id: String },
    Workspace { session_id: u64, message: Value },
    CloseWorkspace { session_id: u64 },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientChat {
    Read { project_id: Option<u64>, session_id: Option<u64> },
    Create { project_id: u64, name: String, mode: String },
    SetNodeDuties { project_id: u64, node_id: String, duties: String },
    Send { project_id: u64, session_id: u64, model: String, mode: String, prompt: String, request_id: String },
    Stop { project_id: u64, session_id: u64, delegation_id: u64 },
}
impl ClientChat {
    pub fn valid(&self) -> bool {
        let mode_ok = |mode: &str| matches!(mode, "chat" | "work");
        match self {
            Self::Read { project_id, session_id } => match (project_id, session_id) {
                (None,None) => true, (Some(p),Some(s)) => *p != 0 && *s != 0, _ => false,
            },
            Self::SetNodeDuties { project_id, node_id, duties } => *project_id != 0 && node_id == "compute" && duties.len() <= 8000 && !duties.contains('\0'),
            Self::Create { project_id, name, mode } => *project_id != 0 && !name.trim().is_empty() && name.len() <= 480 && mode_ok(mode),
            Self::Send { project_id, session_id, model, mode, prompt, request_id } =>
                *project_id != 0 && *session_id != 0 && !model.trim().is_empty() && model.len() <= 512
                && mode_ok(mode) && !prompt.trim().is_empty() && prompt.len() <= 1024 * 1024
                && (1..=80).contains(&request_id.len()) && request_id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            Self::Stop { project_id, session_id, delegation_id } => *project_id != 0 && *session_id != 0 && *delegation_id != 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub root: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine { Ollama, RustingStrata }

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineAction { Start, Stop }

pub fn valid_device_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

impl Request {
    fn allowed_from(&self, role: Role) -> bool {
        match (role, self) {
            (Role::Client, Self::Mcp { message }) => message.is_object(),
            (Role::Client, Self::ClientChat { action }) => action.valid(),
            (Role::Client, Self::Projects { projects }) => projects.len() <= 64,
            (Role::Client, Self::EngineControl { .. }) => true,
            (Role::Compute, Self::OpenWorkspace { project_id }) =>
                !project_id.is_empty() && project_id.len() <= 64
                    && project_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            (Role::Compute, Self::Workspace { session_id, message }) =>
                *session_id != 0 && message.is_object(),
            (Role::Compute, Self::CloseWorkspace { session_id }) => *session_id != 0,
            _ => false,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", content = "value", rename_all = "snake_case")]
pub enum Outcome {
    Ok(Value),
    Error(String),
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Message {
    Heartbeat,
    // Optional one-way display metadata; negotiated in the manifest reply.
    DeviceName { name: String },
    ComputeStatus { snapshot: Value },
    Request { id: u64, request: Request },
    Reply { id: u64, outcome: Outcome },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u16,
    message: Message,
}

fn encode(message: Message) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(&Envelope { version: VERSION, message })?;
    if bytes.len() > MAX_FRAME {
        return Err(invalid("Oversized Lyra link frame"));
    }
    Ok(bytes)
}

async fn read_frame(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Envelope> {
    // Both endpoints send heartbeats even when no application calls are
    // pending. A silent/half-open connection must not keep an epoch alive.
    let first = tokio::time::timeout(IDLE_TIMEOUT, reader.read_u8()).await
        .map_err(|_| {
            crate::client_connection::connection_log("transport: heartbeat receive deadline expired");
            io::Error::new(io::ErrorKind::TimedOut, "Lyra link heartbeat lost")
        })??;
    tokio::time::timeout(FRAME_TIMEOUT, async {
        let mut header = [first, 0, 0, 0];
        reader.read_exact(&mut header[1..]).await?;
        let len = u32::from_be_bytes(header) as usize;
        if len == 0 || len > MAX_FRAME { return Err(invalid("Invalid Lyra link frame size")); }
        let mut bytes = vec![0; len];
        reader.read_exact(&mut bytes).await?;
        let envelope: Envelope = serde_json::from_slice(&bytes)?;
        if envelope.version != VERSION { return Err(invalid("Unsupported Lyra link protocol")); }
        Ok(envelope)
    }).await.map_err(|_| {
        crate::client_connection::connection_log("transport: frame receive deadline expired");
        invalid("Incomplete Lyra link frame timed out")
    })?
}

struct PendingCall {
    manifest: bool,
    sender: oneshot::Sender<Outcome>,
}

struct State {
    closed: bool,
    next_id: u64,
    pending: BTreeMap<u64, PendingCall>,
    incoming: usize,
}

struct Shared {
    role: Role,
    local_epoch: u64,
    state: Mutex<State>,
    closed: watch::Sender<bool>,
    requests: mpsc::Sender<Vec<u8>>,
    replies: mpsc::Sender<Vec<u8>>,
    status_out: watch::Sender<Option<Vec<u8>>>,
    status_in: watch::Sender<Option<(Instant, Value)>>,
    device_name: watch::Sender<Option<String>>,
}

impl Shared {
    fn close(&self) { self.close_with_reason("local close"); }

    fn close_with_reason(&self, reason: &str) {
        let mut state = self.state.lock().expect("link state");
        if !state.closed {
            state.closed = true;
            crate::client_connection::connection_log(&format!("{:?}: link closed: {reason}", self.role));
            state.pending.clear();
            self.status_in.send_replace(None);
            self.closed.send_replace(true);
        }
    }
}

// Cancellation after submission cannot prove whether the peer applied a
// mutation. Close the epoch, not just its waiter; no implicit retry.
struct UncertainCall(Option<Arc<Shared>>);
impl Drop for UncertainCall {
    fn drop(&mut self) {
        if let Some(shared) = self.0.take() { shared.close_with_reason("submitted RPC cancelled or timed out"); }
    }
}

#[derive(Clone)]
pub struct Handle(Arc<Shared>);

impl Handle {
    pub fn closed(&self) -> watch::Receiver<bool> { self.0.closed.subscribe() }

    pub fn local_epoch(&self) -> u64 { self.0.local_epoch }

    pub fn close(&self) { self.0.close(); }

    /// Display metadata is one-way and consumes no RPC capacity or timeout.
    /// Call only after the remote manifest advertises support.
    pub fn publish_device_name(&self, name: String) -> io::Result<()> {
        if self.0.role != Role::Client || !valid_device_name(&name) {
            return Err(invalid("Invalid client device name"));
        }
        let frame = encode(Message::DeviceName { name })?;
        let state = self.0.state.lock().expect("link state");
        if state.closed { return Err(disconnected()); }
        self.0.status_out.send_replace(Some(frame));
        Ok(())
    }

    pub fn device_name(&self) -> watch::Receiver<Option<String>> {
        self.0.device_name.subscribe()
    }

    /// One-way, coalesced, best-effort status publication. Never consumes an
    /// RPC slot or waits for an acknowledgement. Only compute may publish.
    pub fn publish_status(&self, snapshot: Value) -> io::Result<()> {
        if self.0.role != Role::Compute || !snapshot.is_object() {
            return Err(invalid("Invalid compute status direction or shape"));
        }
        let frame = encode(Message::ComputeStatus { snapshot })?;
        if frame.len() > MAX_STATUS_FRAME { return Err(invalid("Compute status too large")); }
        let state = self.0.state.lock().expect("link state");
        if state.closed { return Err(disconnected()); }
        self.0.status_out.send_replace(Some(frame));
        Ok(())
    }

    /// The timestamp is local monotonic receipt time, not the peer's clock.
    /// Old snapshots and disconnected epochs are never represented as live.
    pub fn compute_status(&self) -> Option<Value> {
        if self.0.role != Role::Client { return None; }
        let state = self.0.state.lock().expect("link state");
        if state.closed { return None; }
        self.0.status_in.borrow().as_ref()
            .filter(|(at, _)| at.elapsed() <= STATUS_MAX_AGE)
            .map(|(_, snapshot)| snapshot.clone())
    }

    pub async fn call(&self, request: Request, timeout: Duration) -> io::Result<Outcome> {
        let shared = &self.0;
        if !request.allowed_from(shared.role) { return Err(invalid("Operation not allowed for this link role")); }
        let receiver = {
            let mut state = shared.state.lock().expect("link state");
            if state.closed { return Err(disconnected()); }
            let manifest = matches!(&request, Request::Projects { .. });
            let has_manifest = state.pending.values().any(|call| call.manifest);
            let ordinary = state.pending.values().filter(|call| !call.manifest).count();
            if state.pending.len() >= MAX_CALLS || (shared.role == Role::Client &&
                if manifest { has_manifest } else { ordinary >= MAX_CLIENT_CALLS }) {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "Lyra link request capacity reached"));
            }
            let id = state.next_id;
            let next_id = id.checked_add(1).ok_or_else(|| invalid("Lyra link request ID exhausted"))?;
            let frame = encode(Message::Request { id, request })?;
            let (sender, receiver) = oneshot::channel();
            // Enqueue and allocate IDs under the same lock, preserving their
            // order even when multiple local MCP requests start concurrently.
            state.pending.insert(id, PendingCall { manifest, sender });
            if shared.requests.try_send(frame).is_err() {
                state.pending.remove(&id);
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "Lyra link request not submitted"));
            }
            state.next_id = next_id;
            receiver
        };
        let mut guard = UncertainCall(Some(shared.clone()));
        let outcome = tokio::time::timeout(timeout, receiver).await
            .map_err(|_| {
                shared.close_with_reason("RPC response timeout");
                io::Error::new(io::ErrorKind::TimedOut,
                    "Lyra link request timed out; inspect actual state before retrying")
            })?
            .map_err(|_| disconnected())?;
        guard.0 = None;
        Ok(outcome)
    }
}

/// Each admitted request must be answered exactly once or the epoch closes.
/// The request handler must enforce the existing Compute/Node permissions;
/// role validation is a transport boundary, not workspace authorization.
pub struct Incoming {
    pub request: Request,
    reply: Reply,
}

impl Incoming {
    pub fn into_parts(self) -> (Request, Reply) { (self.request, self.reply) }
}

pub struct Reply {
    id: u64,
    shared: Option<Arc<Shared>>,
}

impl Reply {
    pub fn send(mut self, outcome: Outcome) -> io::Result<()> {
        let shared = self.shared.take().expect("reply already consumed");
        let result = (|| {
            let frame = encode(Message::Reply { id: self.id, outcome })?;
            let mut state = shared.state.lock().expect("link state");
            if state.closed { return Err(disconnected()); }
            shared.replies.try_send(frame).map_err(|_| invalid("Lyra link reply queue overflow"))?;
            state.incoming -= 1;
            Ok(())
        })();
        if result.is_err() { shared.close(); }
        result
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.take() { shared.close_with_reason("incoming RPC dropped without reply"); }
    }
}

/// Owner of the connection. Handlers should observe closed() and discard
/// logical workspace sessions on closure. Dropping Link always closes it.
pub struct Link {
    handle: Handle,
    incoming: mpsc::Receiver<Incoming>,
}

impl Link {
    pub fn start<S>(role: Role, stream: S) -> Self
    where S: AsyncRead + AsyncWrite + Unpin + Send + 'static {
        let (reader, writer) = tokio::io::split(stream);
        let (request_tx, request_rx) = mpsc::channel(MAX_CALLS);
        let (reply_tx, reply_rx) = mpsc::channel(MAX_CALLS);
        let (incoming_tx, incoming) = mpsc::channel(MAX_CALLS);
        let (closed, mut closed_rx) = watch::channel(false);
        let (status_out, status_rx) = watch::channel(None);
        let (status_in, _) = watch::channel(None);
        let (device_name, _) = watch::channel(None);
        let shared = Arc::new(Shared {
            role, local_epoch: NEXT_LOCAL_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            closed, requests: request_tx, replies: reply_tx, status_out, status_in, device_name,
            state: Mutex::new(State { closed: false, next_id: 1, pending: BTreeMap::new(), incoming: 0 }),
        });
        let driver = shared.clone();
        tokio::spawn(async move {
            let (stage, result) = tokio::select! {
                result = receive(reader, driver.clone(), incoming_tx) => ("read", result),
                result = transmit(writer, request_rx, reply_rx, status_rx) => ("write", result),
                _ = wait_closed(&mut closed_rx) => ("local shutdown", Ok(())),
            };
            // Error kinds only: never record peer-supplied payloads.
            if let Err(error) = result {
                driver.close_with_reason(&format!("{stage}: {:?}", error.kind()));
            } else {
                driver.close_with_reason(stage);
            }
        });
        Self { handle: Handle(shared), incoming }
    }

    pub fn handle(&self) -> Handle { self.handle.clone() }

    pub async fn recv(&mut self) -> Option<Incoming> {
        let mut closed = self.handle.closed();
        tokio::select! {
            biased;
            _ = wait_closed(&mut closed) => None,
            message = self.incoming.recv() => message,
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) { self.handle.close(); }
}

async fn wait_closed(closed: &mut watch::Receiver<bool>) {
    let _ = closed.wait_for(|closed| *closed).await;
}

async fn receive(
    mut reader: impl AsyncRead + Unpin,
    shared: Arc<Shared>,
    incoming: mpsc::Sender<Incoming>,
) -> io::Result<()> {
    let mut last_id = 0;
    let peer = match shared.role { Role::Client => Role::Compute, Role::Compute => Role::Client };
    loop {
        match read_frame(&mut reader).await?.message {
            Message::Heartbeat => {},
            Message::DeviceName { name } => {
                if shared.role != Role::Compute || !valid_device_name(&name) {
                    return Err(invalid("Invalid device name metadata"));
                }
                shared.device_name.send_replace(Some(name));
            }
            Message::ComputeStatus { snapshot } => {
                if shared.role != Role::Client || !snapshot.is_object()
                    || serde_json::to_vec(&snapshot)?.len() > MAX_STATUS_FRAME {
                    return Err(invalid("Invalid compute status"));
                }
                let state = shared.state.lock().expect("link state");
                if state.closed { return Err(disconnected()); }
                shared.status_in.send_replace(Some((Instant::now(), snapshot)));
            }
            Message::Request { id, request } => {
                if id <= last_id || !request.allowed_from(peer) {
                    return Err(invalid("Invalid Lyra link request ID or direction"));
                }
                last_id = id;
                {
                    let mut state = shared.state.lock().expect("link state");
                    if state.closed { return Err(disconnected()); }
                    if state.incoming >= MAX_CALLS { return Err(invalid("Lyra link peer exceeded request capacity")); }
                    state.incoming += 1;
                }
                // Never wait for handlers here: a long MCP wait can depend
                // on an RPC in the opposite direction on this same stream.
                incoming.try_send(Incoming { request, reply: Reply { id, shared: Some(shared.clone()) } })
                    .map_err(|_| invalid("Lyra link incoming queue overflow"))?;
            }
            Message::Reply { id, outcome } => {
                let sender = shared.state.lock().expect("link state").pending.remove(&id)
                    .ok_or_else(|| invalid("Unexpected or duplicate Lyra link reply"))?;
                sender.sender.send(outcome).map_err(|_| disconnected())?;
            }
        }
    }
}

async fn transmit(
    mut writer: impl AsyncWrite + Unpin,
    mut requests: mpsc::Receiver<Vec<u8>>,
    mut replies: mpsc::Receiver<Vec<u8>>,
    mut status: watch::Receiver<Option<Vec<u8>>>,
) -> io::Result<()> {
    loop {
        let frame = tokio::select! {
            biased;
            frame = replies.recv() => frame,
            frame = requests.recv() => frame,
            changed = status.changed() => {
                changed.map_err(|_| disconnected())?;
                status.borrow_and_update().clone()
            }
            _ = tokio::time::sleep(HEARTBEAT_INTERVAL) => Some(encode(Message::Heartbeat)?),
        }.ok_or_else(disconnected)?;
        tokio::time::timeout(FRAME_TIMEOUT, async {
            writer.write_all(&(frame.len() as u32).to_be_bytes()).await?;
            writer.write_all(&frame).await?;
            writer.flush().await
        }).await.map_err(|_| {
            crate::client_connection::connection_log("transport: frame write deadline expired");
            invalid("Lyra link write timed out")
        })??;
    }
}

#[cfg(test)]
mod client_chat_tests {
    use super::*;
    #[test]
    fn chat_operations_are_client_only_and_require_scoped_ids() {
        let read = Request::ClientChat { action: ClientChat::Read { project_id: Some(1), session_id: Some(2) } };
        assert!(read.allowed_from(Role::Client));
        assert!(!read.allowed_from(Role::Compute));
        assert!(!ClientChat::Read { project_id: Some(1), session_id: None }.valid());
        assert!(!ClientChat::Stop { project_id: 0, session_id: 2, delegation_id: 3 }.valid());
        let invalid = serde_json::from_value::<ClientChat>(serde_json::json!({"action":"read","project_id":1,"session_id":2,"path":"/shutdown"}));
        assert!(invalid.is_err());
    }
    #[test]
    fn chat_submission_requires_stable_receipt_id_and_valid_mode() {
        let send = |mode: &str, request_id: &str| ClientChat::Send { project_id: 1, session_id: 2, model: "model".into(), mode: mode.into(), prompt: "hello".into(), request_id: request_id.into() };
        assert!(send("work","safe-id").valid());
        assert!(!send("work","../bad").valid());
        assert!(!send("unknown","safe-id").valid());
    }
}
