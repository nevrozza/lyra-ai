//! Serialize owner pairing operations and connection epochs. The HTTP handler
//! only submits an action; cancelling the browser request cannot interrupt
//! enrollment persistence or detach a supervisor during teardown.
use std::{collections::BTreeMap, io, net::SocketAddr, sync::Arc};

use lyra_protocol::{
    client_connection::{self, ClientStatus},
    client_link::{Handle, Link},
    client_store::{ClientStore, Credentials},
    client_tls::{self, Peer},
};
use tokio::{sync::{mpsc, oneshot, watch}, task::JoinHandle};

use super::{node_access, projects, task_queue, workspace};

#[derive(Clone, Default)]
pub(super) struct View {
    pub endpoint: Option<SocketAddr>,
    pub node_id: Option<String>,
    pub probed_endpoint: Option<SocketAddr>,
    pub probed_node_id: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
    pub failed_cleanup: bool,
    pub credential_error: bool,
}

pub(super) enum Action {
    Probe(SocketAddr),
    Pair { endpoint: SocketAddr, code: String },
    Relocate(SocketAddr), Reconnect, Forget, Access(bool),
}

struct Command {
    action: Action,
    reply: oneshot::Sender<io::Result<()>>,
}

pub(super) struct Controller {
    pub status: watch::Receiver<ClientStatus>,
    pub ready: watch::Receiver<Option<Handle>>,
    pub synced: watch::Receiver<BTreeMap<String, u64>>,
    pub view: watch::Receiver<View>,
    commands: mpsc::Sender<Command>,
}

struct Running {
    stop: watch::Sender<bool>,
    task: JoinHandle<io::Result<()>>,
}

impl Running {
    async fn stop(self) -> io::Result<()> {
        self.stop.send_replace(true);
        self.task.await.map_err(io::Error::other)?
    }
}

pub(super) struct Manager {
    store: ClientStore,
    projects: Arc<projects::Live>,
    queue: Arc<task_queue::Queue>,
    status: watch::Sender<ClientStatus>,
    ready: watch::Sender<Option<Handle>>,
    synced: watch::Sender<BTreeMap<String, u64>>,
    view: watch::Sender<View>,
    commands: mpsc::Receiver<Command>,
    initial: Option<Credentials>,
    probed: Option<(Peer, std::time::Instant)>,
    allow_workspace: bool,
}

impl Controller {
    pub(super) fn new(store: ClientStore, projects: Arc<projects::Live>, queue: Arc<task_queue::Queue>) -> io::Result<(Self, Manager)> {
        Self::with_workspace(store,projects,queue,true)
    }

    pub(super) fn with_workspace(store: ClientStore, projects: Arc<projects::Live>, queue: Arc<task_queue::Queue>, allow_workspace: bool) -> io::Result<(Self, Manager)> {
        let (initial, credential_error) = match store.load() {
            Ok(saved) => (saved, false),
            Err(error) => {
                eprintln!("Saved client credential unavailable: {:?}", error.kind());
                // Never connect using damaged credentials. Keep the owner
                // interface available for an explicit local forget action.
                (None, true)
            }
        };
        let (status, status_rx) = watch::channel(ClientStatus::Stopped);
        let (ready, ready_rx) = watch::channel(None);
        let (synced, synced_rx) = watch::channel(BTreeMap::new());
        let (view, view_rx) = watch::channel(View {
            endpoint: initial.as_ref().map(|value| value.peer.endpoint()),
            node_id: initial.as_ref().map(|value| format!("pc:{}", value.peer.fingerprint())),
            credential_error,
            error: credential_error.then(|| "Saved pairing cannot be read. Forget it locally and revoke the old pairing on the PC.".into()),
            ..View::default()
        });
        let (commands, receiver) = mpsc::channel(1);
        Ok((Self { status: status_rx, ready: ready_rx, synced: synced_rx, view: view_rx, commands },
            Manager { store, projects, queue, status, ready, synced, view, commands: receiver, initial, probed: None, allow_workspace }))
    }

    pub(super) async fn submit(&self, action: Action) -> io::Result<()> {
        let (reply, result) = oneshot::channel();
        self.commands.try_send(Command { action, reply })
            .map_err(|_| io::Error::other("Connection settings are busy or stopped"))?;
        result.await.map_err(|_| io::Error::other("Connection settings stopped"))?
    }

    pub(super) fn handle(&self) -> Option<Handle> { self.status.borrow().handle() }
    pub(super) fn ready_handle(&self) -> Option<Handle> {
        self.ready.borrow().as_ref().filter(|handle| !*handle.closed().borrow()).cloned()
    }
}

impl Manager {
    fn start(&self, credentials: Credentials, initial: Option<Link>) -> Running {
        let (stop, stop_rx) = watch::channel(false);
        let projects = self.projects.clone();
        let queue = self.queue.clone();
        let status = self.status.clone();
        let ready = self.ready.clone();
        let synced = self.synced.clone();
        let allow_workspace = self.allow_workspace;
        let node_id=format!("pc:{}",credentials.peer.fingerprint());
        let task = tokio::spawn(async move {
            client_connection::run_client(&credentials, initial, stop_rx, status, move |link| {
                workspace::serve(link, projects.clone(), queue.clone(), ready.clone(), synced.clone(), allow_workspace,node_id.clone())
            }).await
        });
        Running { stop, task }
    }

    fn reset_status(&self) {
        self.status.send_replace(ClientStatus::Stopped);
        self.ready.send_replace(None);
        self.synced.send_replace(BTreeMap::new());
    }

    pub(super) async fn run(mut self, mut shutdown: watch::Receiver<bool>) -> io::Result<()> {
        let mut running = self.initial.take().map(|credentials| self.start(credentials, None));
        loop {
            tokio::select! {
                biased;
                _ = async { let _ = shutdown.wait_for(|value| *value).await; } => break,
                result = async { (&mut running.as_mut().expect("active supervisor").task).await }, if running.is_some() => {
                    running.take();
                    self.reset_status();
                    let error = match result {
                        Ok(Ok(())) => "Connection supervisor stopped unexpectedly".to_owned(),
                        Ok(Err(error)) => error.to_string(),
                        Err(error) => error.to_string(),
                    };
                    // A cleanup failure may leave blocking work alive. Revoke
                    // its generation and require fresh owner authorization on
                    // restart, in addition to latching this process stopped.
                    // Every paired PC may now have an admitted worker.
                    let error = match node_access::set_blocked(true) {
                        Ok(_) => error,
                        Err(block_error) => format!("{error}; could not persist workspace block: {block_error}"),
                    };
                    self.view.send_modify(|view| {
                        view.error = Some(error);
                        view.failed_cleanup = true;
                    });
                }
                command = self.commands.recv() => {
                    let Some(command) = command else { break; };
                    let view = self.view.borrow().clone();
                    // Blocking remains available after supervisor failure.
                    // Never restart or forget while cleanup is uncertain.
                    if view.failed_cleanup && !matches!(&command.action, Action::Access(false)) {
                        let _ = command.reply.send(Err(io::Error::other("Connection supervisor stopped; restart the client after checking local work")));
                        continue;
                    }
                    if view.credential_error && !matches!(&command.action, Action::Forget | Action::Access(false)) {
                        let _ = command.reply.send(Err(io::Error::other("Forget the unreadable saved pairing first")));
                        continue;
                    }
                    self.view.send_modify(|view| { view.busy = true; view.error = None; });
                    let result = self.apply(command.action, &mut running).await;
                    let endpoint = self.store.load().map(|saved| saved.map(|value| (value.peer.endpoint(), format!("pc:{}",value.peer.fingerprint()))));
                    if endpoint.is_err() && running.is_some() {
                        // Do not continue a live connection with a now
                        // unreadable record, even if it worked at startup.
                        let _ = node_access::set_blocked(true);
                        if let Err(error) = self.stop_current(&mut running).await {
                            eprintln!("Credential recovery cleanup failed: {:?}", error.kind());
                        }
                    }
                    self.view.send_modify(|view| {
                        view.busy = false;
                        match endpoint {
                            Ok(endpoint) => {
                                view.node_id = endpoint.as_ref().map(|(_,id)| id.clone());
                                view.endpoint = endpoint.map(|(address,_)| address);
                                view.credential_error = false;
                            }
                            Err(_) => {
                                view.endpoint = None;
                                view.node_id = None;
                                view.credential_error = true;
                                view.error = Some("Saved pairing cannot be read. Forget it locally and revoke the old pairing on the PC.".into());
                            }
                        }
                        if view.error.is_none() {
                            view.error = result.as_ref().err().map(ToString::to_string);
                        }
                    });
                    let _ = command.reply.send(result);
                }
            }
        }
        self.commands.close();
        if let Some(running) = running { running.stop().await?; }
        self.reset_status();
        Ok(())
    }

    async fn stop_current(&self, running: &mut Option<Running>) -> io::Result<()> {
        if let Some(old) = running.take() {
            if let Err(error) = old.stop().await {
                self.reset_status();
                self.view.send_modify(|view| view.failed_cleanup = true);
                // Failed teardown is not a reason to preserve the old
                // workspace grant for a future client process.
                if let Err(block_error) = node_access::set_blocked(true) {
                    return Err(io::Error::other(format!("{error}; could not persist workspace block: {block_error}")));
                }
                return Err(error);
            }
        }
        self.reset_status();
        Ok(())
    }

    async fn relocate(&mut self, endpoint: SocketAddr, running: &mut Option<Running>) -> io::Result<()> {
        let old = self.store.load()?.ok_or_else(|| io::Error::other("Pair a compute PC first"))?;
        let previous = old.peer.endpoint();
        if previous == endpoint && running.is_some() { return Ok(()); }
        let peer = old.peer.relocated(endpoint)?;
        // Do not leave competing supervisors or workspace workers active.
        // Existing local workspace permission belongs to this enrollment;
        // it need not be widened or reset for a verified address change.
        self.stop_current(running).await?;
        self.status.send_replace(ClientStatus::Connecting);
        // Allow the previous authenticated host epoch to finish cleanup.
        // These are fresh authentication attempts, not replayed work.
        let mut link = None;
        for attempt in 0..3 {
            if attempt != 0 { tokio::time::sleep(std::time::Duration::from_secs(2)).await; }
            if let Ok(connected) = client_tls::connect(&peer, &old.token).await {
                link = Some(connected);
                break;
            }
        }
        let Some(link) = link else {
            *running = Some(self.start(old, None));
            return Err(io::Error::other("Could not authenticate the saved PC at the new address. Previous address retained."));
        };
        // TLS already verified the exact original certificate before
        // transmitting the existing device token, and host accepted it.
        // Never install unverified credentials or downgrade TLS.
        if let Err(error) = self.store.relocate(previous, endpoint) {
            drop(link);
            self.reset_status();
            // The atomic file may have been replaced before a later sync
            // failed. Do not guess which endpoint is now durable.
            self.view.send_modify(|view| view.failed_cleanup = true);
            return Err(io::Error::other(format!("Address persistence failed; restart after checking local storage: {error}")));
        }
        *running = Some(self.start(Credentials { peer, token: old.token }, Some(link)));
        Ok(())
    }

    async fn apply(&mut self, action: Action, running: &mut Option<Running>) -> io::Result<()> {
        match action {
            Action::Probe(endpoint) => {
                if running.is_some() || self.store.load()?.is_some() {
                    return Err(io::Error::other("Forget the existing compute PC first"));
                }
                self.probed = None;
                self.view.send_modify(|view| { view.probed_endpoint = None; view.probed_node_id = None; });
                let peer = client_tls::discover(endpoint).await
                    .map_err(|_| io::Error::other("Lyra PC not found at this address. Check the IP, port and remote access."))?;
                let id = format!("pc:{}",peer.fingerprint());
                self.probed = Some((peer, std::time::Instant::now()));
                self.view.send_modify(|view| { view.probed_endpoint = Some(endpoint); view.probed_node_id = Some(id); });
                Ok(())
            }
            Action::Pair { endpoint, code } => {
                if running.is_some() || self.store.load()?.is_some() {
                    return Err(io::Error::other("Forget the existing compute PC first"));
                }
                let code = lyra_protocol::client_pairing::normalize_code(&code)?;
                let peer = self.probed.as_ref()
                    .filter(|(peer, checked)| peer.endpoint() == endpoint && checked.elapsed() < std::time::Duration::from_secs(300))
                    .map(|(peer, _)| peer)
                    .ok_or_else(|| io::Error::other("Check the PC address again before entering a pairing code"))?;
                // Pairing grants new projects by default, but never silently
                // transfer existing enabled workspace grants to a new PC.
                if self.allow_workspace { node_access::set_blocked(true)?; }
                // A fresh pairing never revives old additional grants,
                // including a pairing restored after credential corruption.
                self.projects.set_worker_grant(None,&format!("pc:{}",peer.fingerprint()),false)?;
                let mut persistence_failed = false;
                let enrolled = client_tls::enroll_code(peer, &code, |peer, token| {
                    let result = self.store.save(peer, token);
                    persistence_failed = result.is_err();
                    result
                }).await;
                if persistence_failed {
                    // A replacement may have occurred before its final
                    // sync failed. Do not start a supervisor on ambiguity.
                    return Err(io::Error::other("Pairing could not be saved. Forget the local record and revoke pairing on the PC before trying again."));
                }
                let link = enrolled.map_err(|_| io::Error::other("Pairing failed. Check the code and PC; if it shows paired, revoke there and generate a new code."))?;
                let credentials = self.store.load()?.ok_or_else(|| io::Error::other("Saved pairing could not be loaded"))?;
                self.probed = None;
                self.view.send_modify(|view| { view.probed_endpoint = None; view.probed_node_id = None; });
                let access = if !self.allow_workspace || self.projects.has_enabled_projects() {
                    Ok(())
                } else {
                    node_access::set_blocked(false).map(|_| ())
                };
                *running = Some(self.start(credentials, Some(link)));
                access
            }
            Action::Access(enabled) => {
                if !self.allow_workspace { return Err(io::Error::other("The master access gate is managed by the client owner")); }
                let result = node_access::set_blocked(!enabled);
                // Even a failed write must close the current epoch; its
                // permission outcome may be uncertain.
                if let Some(handle) = self.status.borrow().handle() { handle.close(); }
                if let Err(error) = result {
                    self.stop_current(running).await?;
                    self.view.send_modify(|view| view.failed_cleanup = true);
                    return Err(error);
                }
                Ok(())
            }
            Action::Reconnect => {
                let credentials = self.store.load()?.ok_or_else(|| io::Error::other("Pair a compute PC first"))?;
                client_connection::connection_log("client: manual reconnect requested");
                self.stop_current(running).await?;
                self.status.send_replace(ClientStatus::Connecting);
                *running = Some(self.start(credentials, None));
                Ok(())
            }
            Action::Relocate(endpoint) => self.relocate(endpoint, running).await,
            Action::Forget => {
                self.probed = None;
                self.view.send_modify(|view| { view.probed_endpoint = None; view.probed_node_id = None; });
                if self.allow_workspace { node_access::set_blocked(true)?; }
                if let Some(saved)=self.store.load().ok().flatten(){self.projects.set_worker_grant(None,&format!("pc:{}",saved.peer.fingerprint()),false)?;}
                self.stop_current(running).await?;
                self.store.clear()
            }
        }
    }
}
