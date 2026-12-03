//! Adapt one logical client-side session to the existing blocking, guarded
//! Node engine. No new filesystem operations or unrestricted terminal.
use std::{collections::BTreeMap, io, sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc}, time::Duration};

use lyra_protocol::client_link::{Handle, Link, Outcome, Reply, Request};
use serde_json::{Value, json};
use tokio::{sync::{mpsc as async_mpsc, watch}, task::JoinHandle};

use super::{node, node_access, projects::Approved, task_queue};

struct Session {
    id: u64,
    disconnected: Arc<AtomicBool>,
    input: Option<mpsc::SyncSender<io::Result<Vec<u8>>>>,
    responses: async_mpsc::Receiver<Vec<u8>>,
    worker: Option<JoinHandle<io::Result<()>>>,
    pending: Option<Reply>,
}

impl Session {
    fn start(id: u64, approved: &Approved, admission: node_access::Admission, queue: &task_queue::Queue, node_id: &str) -> io::Result<Self> {
        admission.check()?;
        // Acquire before acknowledging OpenWorkspace. Hold in the worker
        // until it exits, including cancellation or transport loss.
        let lease=queue.admit_workspace(node_id,&approved.project.id,|shared|super::workspace_locks::project_lease(&approved.project.id,shared))?;
        let guard = approved.guard.duplicate(&approved.profile.root)?;
        let profile = approved.profile.clone();
        let disconnected = Arc::new(AtomicBool::new(false));
        let flag = disconnected.clone();
        let (input, receiver) = mpsc::sync_channel(1);
        let (output, responses) = async_mpsc::channel(1);
        let worker = tokio::task::spawn_blocking(move || {
            node::serve_workspace(profile, admission, receiver, &flag, guard, lease, |frame| {
                output.try_send(frame.to_vec()).map_err(|_| io::Error::other("Workspace reply channel closed or full"))
            })
        });
        Ok(Self { id, disconnected, input: Some(input), responses, worker: Some(worker), pending: None })
    }

    fn send(&mut self, message: Value, reply: Reply) -> io::Result<()> {
        if self.pending.is_some() {
            return Err(io::Error::other("Concurrent workspace requests are forbidden"));
        }
        let frame = lyra_protocol::workspace_wire::encode_frame(&message)?;
        self.input.as_ref().ok_or_else(|| io::Error::other("Workspace session closed"))?
            .try_send(Ok(frame)).map_err(|_| io::Error::other("Workspace worker unavailable"))?;
        self.pending = Some(reply);
        Ok(())
    }

    async fn finish(mut self) -> io::Result<io::Result<()>> {
        self.cancel();
        // A joined worker that reports owner revocation or a refused file
        // operation has stopped; that is not an uncertain cleanup.
        match self.worker.take() {
            Some(worker) => worker.await.map_err(io::Error::other),
            None => Ok(Ok(())),
        }
    }

    fn cancel(&mut self) {
        self.disconnected.store(true, Ordering::Release);
        self.input.take();
    }
}

impl Drop for Session {
    fn drop(&mut self) { self.cancel(); }
}

struct Ready<'a>(&'a watch::Sender<Option<Handle>>, &'a watch::Sender<BTreeMap<String, u64>>);
impl Drop for Ready<'_> {
    fn drop(&mut self) { self.0.send_replace(None); self.1.send_replace(BTreeMap::new()); }
}

/// Publish additions in place. Removals rotate the admission generation and
/// force a new epoch. Never transfer a Node session across reconnects.
pub(super) async fn serve(
    mut link: Link,
    projects: Arc<super::projects::Live>,
    queue: Arc<task_queue::Queue>,
    ready: watch::Sender<Option<Handle>>,
    synced: watch::Sender<BTreeMap<String, u64>>,
    primary: bool,
    node_id: String,
) -> io::Result<()> {
    let handle=link.handle();
    let (admission,mut updates)=projects.epoch()?;
    let approved=updates.borrow_and_update().clone();
    let initial=approved.iter().filter(|p|admission.is_some()&&(primary||p.worker_nodes.contains(&node_id))).collect::<Vec<_>>();
    if admission.as_ref().is_some_and(|a|a.revoked()){handle.close();return Ok(())}
    let mapping = match publish(&handle, &initial, true).await {
        Ok(mapping) => mapping,
        Err(error) if error.kind() == io::ErrorKind::InvalidData => return Err(error),
        Err(_) => return Ok(()),
    };
    if admission.as_ref().is_some_and(|admission| admission.revoked()) {
        handle.close();
        return Ok(());
    }
    synced.send_replace(mapping);
    lyra_protocol::client_connection::connection_log("client: project manifest synchronized");
    ready.send_replace(Some(handle.clone()));
    let _ready = Ready(&ready, &synced);
    let mut incoming_projects = updates.clone();
    let sync = sync_additions(&handle, &mut updates, &synced, admission.as_ref(),primary,&node_id);
    tokio::pin!(sync);
    let mut session: Option<Session> = None;
    let mut next_id = 1u64;
    let mut revocation = tokio::time::interval(Duration::from_millis(250));
    revocation.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let result: io::Result<()> = async {
        loop {
            let has_session = session.is_some();
            tokio::select! {
                biased;
                _ = revocation.tick() => {
                    if admission.as_ref().map_or_else(||node_access::status().is_ok_and(|s|!s.blocked),|a|a.revoked()) {
                        break;
                    }
                }
                updated = &mut sync => { updated?; break; }
                incoming = link.recv() => {
                    let Some(incoming) = incoming else { break; };
                    let (request, reply) = incoming.into_parts();
                    match request {
                        Request::OpenWorkspace { project_id } => {
                            if session.is_some() {
                                reply.send(Outcome::Error("A workspace session is already active".into()))?;
                                continue;
                            }
                            let Some(admission) = admission.as_ref() else {
                                reply.send(Outcome::Error("Local workspace access is disabled".into()))?;
                                continue;
                            };
                            let approved = incoming_projects.borrow_and_update().clone();
                            let Some(project) = approved.iter().find(|project| project.project.id == project_id && (primary||project.worker_nodes.contains(&node_id))) else {
                                reply.send(Outcome::Error("Project not approved on this client".into()))?;
                                continue;
                            };
                            if admission.revoked() || !synced.borrow().contains_key(&project_id) {
                                reply.send(Outcome::Error("Project grant revoked or not synchronized".into()))?;continue;
                            }
                            let id = next_id;
                            next_id = next_id.checked_add(1).ok_or_else(|| io::Error::other("Workspace session ID exhausted"))?;
                            match Session::start(id, project, admission.clone(), &queue, &node_id) {
                                Ok(open) => {
                                    session = Some(open);
                                    reply.send(Outcome::Ok(json!({"session_id": id})))?;
                                }
                                Err(error) if error.kind()==io::ErrorKind::WouldBlock => reply.send(Outcome::Error("Project reserved by another execution node; inspect and reconcile the existing Client assignment".into()))?,
                                Err(_) => reply.send(Outcome::Error("Local workspace unavailable or revoked".into()))?,
                            }
                        }
                        Request::Workspace { session_id, message } => {
                            let Some(open) = session.as_mut().filter(|open| open.id == session_id) else {
                                reply.send(Outcome::Error("Invalid workspace session".into()))?;
                                continue;
                            };
                            open.send(message, reply)?;
                        }
                        Request::CloseWorkspace { session_id } => {
                            if session.as_ref().is_none_or(|open| open.id != session_id || open.pending.is_some()) {
                                reply.send(Outcome::Error("Invalid or busy workspace session".into()))?;
                                continue;
                            }
                            let open = session.take().expect("checked session");
                            match open.finish().await? {
                                Ok(()) => reply.send(Outcome::Ok(Value::Null))?,
                                Err(_) => {
                                    reply.send(Outcome::Error("Guarded workspace session ended with an error".into()))?;
                                    break;
                                }
                            }
                        }
                        _ => {
                            reply.send(Outcome::Error("Unsupported client operation".into()))?;
                        }
                    }
                }
                response = async { session.as_mut().expect("active session").responses.recv().await }, if has_session => {
                    let Some(frame) = response else { return Err(io::Error::other("Guarded workspace worker stopped")); };
                    let reply = session.as_mut().expect("active session").pending.take()
                        .ok_or_else(|| io::Error::other("Unexpected workspace reply"))?;
                    let value = serde_json::from_slice::<Value>(&frame)?;
                    reply.send(Outcome::Ok(value))?;
                }
            }
        }
        Ok(())
    }.await;
    handle.close();
    if let Some(open) = session.take() {
        if let Err(error) = open.finish().await? {
            eprintln!("Guarded workspace worker stopped: {:?}", error.kind());
        }
    }
    // A transport error should reconnect; a failed worker cleanup should
    // stop supervision, rather than let another session race the old one.
    if let Err(error) = result {
        if error.kind() == io::ErrorKind::InvalidData { return Err(error); }
        eprintln!("Client workspace epoch ended: {:?}", error.kind());
    }
    Ok(())
}

fn device_name() -> Option<String> {
    #[cfg(target_os = "macos")]
    let name = std::process::Command::new("/usr/sbin/scutil").args(["--get", "ComputerName"])
        .output().ok().filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok());
    #[cfg(not(target_os = "macos"))]
    let name: Option<String> = None;
    name.or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::process::Command::new("hostname").output().ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok()))
        .map(|name| name.trim().to_owned())
        .filter(|name| lyra_protocol::client_link::valid_device_name(name))
}

async fn publish(handle: &Handle, approved: &[&Approved], announce_name: bool) -> io::Result<BTreeMap<String, u64>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Compute PC rejected or returned an invalid project manifest");
    for project in approved {
        project.guard.check().map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("Approved project changed: {error}")))?;
    }
    let projects = approved.iter().map(|project| project.project.clone()).collect::<Vec<_>>();
    let reply = loop {
        match handle.call(Request::Projects { projects: projects.clone() }, Duration::from_secs(60)).await {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            result => break result?,
        }
    };
    let Outcome::Ok(value) = reply else { return Err(invalid()); };
    let rows = value["projects"].as_array().ok_or_else(invalid)?;
    if rows.len() != projects.len() { return Err(invalid()); }
    let mut mapping = BTreeMap::new();
    let mut ids = std::collections::BTreeSet::new();
    for row in rows {
        let local = row["client_id"].as_str().ok_or_else(invalid)?;
        let remote = row["project_id"].as_u64().filter(|id| *id != 0).ok_or_else(invalid)?;
        if !projects.iter().any(|project| project.id == local)
            || !ids.insert(remote) || mapping.insert(local.to_owned(), remote).is_some() {
            return Err(invalid());
        }
    }
    // Older hosts never receive the new message. Keep metadata out of the
    // RPC lifecycle; no extra waiter can close an otherwise healthy epoch.
    if announce_name && value["device_name_supported"].as_bool() == Some(true) {
        let handle = handle.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(name) = device_name() {
                let _ = handle.publish_device_name(name);
            }
        });
    }
    Ok(mapping)
}

async fn sync_additions(
    handle: &Handle,
    updates: &mut watch::Receiver<Arc<Vec<Approved>>>,
    synced: &watch::Sender<BTreeMap<String, u64>>,
    admission: Option<&node_access::Admission>,
    primary:bool,node_id:&str,
) -> io::Result<()> {
    while updates.changed().await.is_ok() {
        let approved = updates.borrow_and_update().clone();
        let Some(admission) = admission else { continue; };
        if admission.revoked() { return Ok(()); }
        let selected=approved.iter().filter(|p|primary||p.worker_nodes.contains(node_id)).collect::<Vec<_>>();
        let mapping = publish(handle, &selected, false).await?;
        if admission.revoked() { return Ok(()); }
        // An existing numeric project ID must remain immutable.
        if synced.borrow().iter().any(|(local, remote)| mapping.get(local) != Some(remote)) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Compute project mapping changed"));
        }
        synced.send_replace(mapping);
    }
    Ok(())
}
