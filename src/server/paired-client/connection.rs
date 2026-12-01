//! Serialize owner pairing operations and connection epochs. The HTTP handler
//! only submits an action; cancelling the browser request cannot interrupt
//! enrollment persistence or detach a supervisor during teardown.
use std::{collections::BTreeMap, io, net::SocketAddr, sync::Arc};

use lyra_agent::{
    client_connection::{self, ClientStatus},
    client_link::{Handle, Link},
    client_store::{ClientStore, Credentials},
    client_tls::{self, Pairing},
};
use tokio::{sync::{mpsc, oneshot, watch}, task::JoinHandle};

use super::{node_access, projects, workspace};

#[derive(Clone, Default)]
pub(super) struct View {
    pub endpoint: Option<SocketAddr>,
    pub busy: bool,
    pub error: Option<String>,
    pub failed_cleanup: bool,
}

pub(super) enum Action { Pair(String), Forget }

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
    status: watch::Sender<ClientStatus>,
    ready: watch::Sender<Option<Handle>>,
    synced: watch::Sender<BTreeMap<String, u64>>,
    view: watch::Sender<View>,
    commands: mpsc::Receiver<Command>,
    initial: Option<Credentials>,
}

impl Controller {
    pub(super) fn new(store: ClientStore, projects: Arc<projects::Live>) -> io::Result<(Self, Manager)> {
        let initial = store.load()?;
        let (status, status_rx) = watch::channel(ClientStatus::Stopped);
        let (ready, ready_rx) = watch::channel(None);
        let (synced, synced_rx) = watch::channel(BTreeMap::new());
        let (view, view_rx) = watch::channel(View {
            endpoint: initial.as_ref().map(|value| value.peer.endpoint()), ..View::default()
        });
        let (commands, receiver) = mpsc::channel(1);
        Ok((Self { status: status_rx, ready: ready_rx, synced: synced_rx, view: view_rx, commands },
            Manager { store, projects, status, ready, synced, view, commands: receiver, initial }))
    }

    pub(super) async fn submit(&self, action: Action) -> io::Result<()> {
        let (reply, result) = oneshot::channel();
        self.commands.try_send(Command { action, reply })
            .map_err(|_| io::Error::other("Connection settings are busy or stopped"))?;
        result.await.map_err(|_| io::Error::other("Connection settings stopped"))?
    }

    pub(super) fn handle(&self) -> Option<Handle> { self.status.borrow().handle() }
}

impl Manager {
    fn start(&self, credentials: Credentials, initial: Option<Link>) -> Running {
        let (stop, stop_rx) = watch::channel(false);
        let projects = self.projects.clone();
        let status = self.status.clone();
        let ready = self.ready.clone();
        let synced = self.synced.clone();
        let task = tokio::spawn(async move {
            client_connection::run_client(&credentials, initial, stop_rx, status, move |link| {
                workspace::serve(link, projects.subscribe(), ready.clone(), synced.clone())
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
                _ = shutdown.wait_for(|value| *value) => break,
                result = async { (&mut running.as_mut().expect("active supervisor").task).await }, if running.is_some() => {
                    running.take();
                    self.reset_status();
                    let error = match result {
                        Ok(Ok(())) => "Connection supervisor stopped unexpectedly".to_owned(),
                        Ok(Err(error)) => error.to_string(),
                        Err(error) => error.to_string(),
                    };
                    // A cleanup failure may leave blocking work alive. Do
                    // not start a replacement supervisor in this process.
                    self.view.send_modify(|view| {
                        view.error = Some(error);
                        view.failed_cleanup = true;
                    });
                }
                command = self.commands.recv() => {
                    let Some(command) = command else { break; };
                    if self.view.borrow().failed_cleanup {
                        let _ = command.reply.send(Err(io::Error::other("Connection supervisor stopped; restart the client after checking local work")));
                        continue;
                    }
                    self.view.send_modify(|view| { view.busy = true; view.error = None; });
                    let result = self.apply(command.action, &mut running).await;
                    let endpoint = self.store.load().map(|saved| saved.map(|value| value.peer.endpoint()));
                    self.view.send_modify(|view| {
                        view.busy = false;
                        match endpoint {
                            Ok(endpoint) => view.endpoint = endpoint,
                            Err(_) => {
                                view.failed_cleanup = true;
                                view.error = Some("Credential store could not be read; repair it before restarting".into());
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

    async fn apply(&mut self, action: Action, running: &mut Option<Running>) -> io::Result<()> {
        match action {
            Action::Pair(bundle) => {
                if running.is_some() || self.store.load()?.is_some() {
                    return Err(io::Error::other("Forget the existing compute PC first"));
                }
                let pairing = Pairing::parse(bundle.trim())?;
                // Never automatically grant the new PC the previous peer's
                // project permissions. Owner must enable access explicitly.
                node_access::set_blocked(true)?;
                let link = client_tls::enroll(pairing, |peer, token| self.store.save(peer, token)).await
                    .map_err(|_| io::Error::other("Pairing failed. Check the code and PC; if it shows paired, revoke there and generate a new code."))?;
                let credentials = self.store.load()?.ok_or_else(|| io::Error::other("Saved pairing could not be loaded"))?;
                *running = Some(self.start(credentials, Some(link)));
                Ok(())
            }
            Action::Forget => {
                node_access::set_blocked(true)?;
                if let Some(old) = running.take() {
                    if let Err(error) = old.stop().await {
                        self.reset_status();
                        self.view.send_modify(|view| view.failed_cleanup = true);
                        return Err(error);
                    }
                }
                self.reset_status();
                self.store.clear()
            }
        }
    }
}
