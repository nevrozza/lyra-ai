//! Optional authenticated remote listener. Its lifetime never owns the
//! local application or provider processes.
use std::{io, net::SocketAddrV4, path::{Path, PathBuf}, sync::Arc, time::Duration};

use axum::http::StatusCode;
use lyra_protocol::{
    client_connection::{self, HostStatus},
    client_link::{Outcome, Request},
    client_store::HostStore,
    client_tls::{Host, HostLink},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::{Mutex, watch}, task::{JoinHandle, JoinSet}};

use crate::{Options, run::Snapshot};
use super::{App, compute_worker, mcp, node, projects, remote_workspaces};
use super::{network_dashboard::NetworkDashboard, paired_dashboard::Dashboard};

fn runtime(options: &Options) -> io::Result<compute_worker::Runtime> {
    compute_worker::Runtime::new(
        options.paired_runtime.clone().ok_or_else(|| io::Error::other("Missing protected Pi runtime"))?,
        options.paired_entry.clone().ok_or_else(|| io::Error::other("Missing protected Pi entrypoint"))?,
    )
}

/// Resolve only local owner-controlled runtime inputs under the common server
/// lock. The network listener is not opened until preparation succeeds.
async fn prepare_runtime(options: &mut Options) -> io::Result<()> {
    match (&options.paired_runtime, &options.paired_entry) {
        (Some(_), Some(_)) => {
            runtime(options)?;
            return Ok(());
        }
        (None, None) => {},
        _ => return Err(io::Error::other("Supply both protected runtime and relative Pi entry")),
    }
    let selected = match super::managed_runtime::ensure_selected(options.install_pi_runtime).await? {
        Some(selected) => selected,
        None if super::managed_runtime::supported() => {
            return Err(io::Error::other("No managed Pi runtime. Start with --install-pi-runtime to authorize initial installation, or supply explicit runtime paths."));
        }
        None => return Err(io::Error::other("Managed Pi preparation is Windows-only; supply --paired-runtime and --paired-entry on this platform.")),
    };
    println!("Using managed Pi {} in protected Compute mode", selected.version);
    options.paired_runtime = Some(selected.root);
    options.paired_entry = Some(selected.entry);
    runtime(options)?;
    Ok(())
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    pub(super) enabled: bool,
    pub(super) endpoint: SocketAddrV4,
}

struct Running {
    stop: watch::Sender<bool>,
    status: watch::Receiver<HostStatus>,
    task: JoinHandle<io::Result<()>>,
    network: NetworkDashboard,
}

impl Running {
    async fn stop(mut self) {
        let _ = self.network.set_enabled(false).await;
        self.stop.send_replace(true);
        match (&mut self.task).await {
            Ok(Ok(())) => {},
            Ok(Err(error)) => eprintln!("Remote listener stopped: {error}"),
            Err(error) => eprintln!("Remote listener task failed: {error}"),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) { self.stop.send_replace(true); }
}

struct AccessState {
    config: Config,
    identity: Option<(Arc<HostStore>, Arc<Host>)>,
    running: Option<Running>,
    error: Option<String>,
}

pub(super) struct Access {
    options: Options,
    data: PathBuf,
    local: Arc<App>,
    pub(super) dashboard: Arc<Dashboard>,
    state: Mutex<AccessState>,
}

type HttpError = (StatusCode, String);
fn failed(error: impl std::fmt::Display) -> HttpError { (StatusCode::SERVICE_UNAVAILABLE, error.to_string()) }

impl Access {
    pub(super) fn new(mut options: Options, data: PathBuf, local: Arc<App>) -> Self {
        let fallback = Config {
            enabled: options.paired_listen.is_some(),
            endpoint: options.paired_listen.unwrap_or_else(|| "127.0.0.1:8789".parse().expect("default address")),
        };
        // Migrate old launcher arguments only if no independent setting exists.
        let (config, error) = match std::fs::read(data.join("remote-access.json")) {
            Ok(bytes) => match serde_json::from_slice::<Config>(&bytes) {
                Ok(config) => (config, None),
                Err(_) => (Config { enabled: false, ..fallback }, Some("Invalid remote access settings; configure again".into())),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => (fallback, None),
            Err(error) => (Config { enabled: false, ..fallback }, Some(error.to_string())),
        };
        // An ordinary server may prepare the managed runtime at startup.
        // Toggling a listener never silently installs or starts a provider.
        options.install_pi_runtime = false;
        let dashboard = Arc::new(Dashboard::new(local.clone()));
        Self { options, data, local, dashboard, state: Mutex::new(AccessState {
            config, identity: None, running: None, error,
        }) }
    }

    fn persist(&self, config: Config) -> Result<(), HttpError> {
        lyra_workspace::storage::write_json(&self.data.join("remote-access.json"), &config).map_err(failed)
    }

    fn identity(&self, state: &mut AccessState) -> Result<(), HttpError> {
        if state.identity.is_none() {
            let (store, host) = HostStore::open(&self.data).map_err(failed)?;
            state.identity = Some((Arc::new(store), Arc::new(host)));
        }
        Ok(())
    }

    pub(super) async fn restore(&self) {
        let desired = {
            let mut state = self.state.lock().await;
            if let Err((_, error)) = self.identity(&mut state) { state.error = Some(error); }
            state.config
        };
        if desired.enabled {
            if let Err((_, error)) = self.configure(desired).await {
                self.state.lock().await.error = Some(error.clone());
                eprintln!("Remote access unavailable; local Lyra remains active: {error}");
            }
        }
    }

    pub(super) async fn configure(&self, desired: Config) -> Result<(), HttpError> {
        if !lyra_protocol::client_pairing::allowed_endpoint(desired.endpoint.into()) {
            return Err((StatusCode::BAD_REQUEST, "Use an explicit private IPv4 or loopback address and nonzero port".into()));
        }
        let mut state = self.state.lock().await;
        if desired.enabled && state.config.endpoint == desired.endpoint
            && state.running.as_ref().is_some_and(|running| !running.task.is_finished()) {
            return Ok(());
        }
        // Persist disabled before closing or rebinding so a failed start
        // does not reopen an old listener after the next process launch.
        let disabled = Config { enabled: false, endpoint: desired.endpoint };
        let persisted = self.persist(disabled);
        if let Some(running) = state.running.take() { running.stop().await; }
        state.config = disabled;
        state.error = None;
        persisted?;
        if !desired.enabled { return Ok(()); }
        if self.local.task.borrow().closed() || self.local.other_scope_present() {
            return Err((StatusCode::CONFLICT, "Wait for the previous remote workspace to finish cleanup".into()));
        }
        self.identity(&mut state)?;
        // Validate the runtime before exposing the listener. It is resolved
        // again under the setup lock at every new remote epoch.
        {
            let _setup = self.local.device_setup.lock().await;
            let mut resolved = self.options.clone();
            prepare_runtime(&mut resolved).await.map_err(failed)?;
        }
        let listener = TcpListener::bind(desired.endpoint).await.map_err(failed)?;
        let endpoint = listener.local_addr().map_err(failed)?;
        let (store, host) = state.identity.as_ref().expect("initialized identity");
        let (store, host) = (store.clone(), host.clone());
        let (stop, stop_rx) = watch::channel(false);
        let (status, status_rx) = watch::channel(HostStatus::Listening);
        let dashboard = self.dashboard.clone();
        let data = self.data.clone();
        let local = self.local.clone();
        let options = self.options.clone();
        self.persist(desired)?;
        let network = NetworkDashboard::new(endpoint, dashboard.clone());
        let task = tokio::spawn(async move {
            let result = client_connection::run_host(listener, host.clone(), store, stop_rx, status, {
                let dashboard = dashboard.clone();
                move |link| {
                    let (options, data, local, host, dashboard) =
                        (options.clone(), data.clone(), local.clone(), host.clone(), dashboard.clone());
                    async move { serve_epoch(link, &options, &data, host, &local, &dashboard).await }
                }
            }).await;
            dashboard.clear_remote().await;
            result
        });
        state.config = desired;
        state.running = Some(Running { stop, status: status_rx, task, network });
        Ok(())
    }

    pub(super) async fn shutdown(&self) {
        let mut state = self.state.lock().await;
        if let Some(running) = state.running.take() { running.stop().await; }
    }

    pub(super) async fn status(&self) -> Value {
        let mut state = self.state.lock().await;
        if state.running.as_ref().is_some_and(|running| running.task.is_finished()) {
            if let Some(running) = state.running.take() { running.stop().await; }
            state.error = Some("Remote listener stopped; enable it again after cleanup".into());
            state.config.enabled = false;
            let _ = self.persist(state.config);
        }
        let (paired, blocked, engine_control) = state.identity.as_ref().map_or((false, false, false), |(_, host)| {
            let (paired, blocked) = host.pairing_status();
            (paired, blocked, host.engine_control_enabled())
        });
        let transport = match state.running.as_ref().map(|running| running.status.borrow().clone()) {
            Some(HostStatus::Listening) => "listening",
            Some(HostStatus::Authenticating) => "authenticating",
            Some(HostStatus::Authenticated { .. }) => "authenticated",
            _ => "stopped",
        };
        let (epoch, busy) = self.dashboard.status().await;
        json!({"endpoint": state.config.endpoint, "paired": paired, "blocked": blocked,
            "transport": transport, "engine_control": engine_control,
            "dashboard_epoch": epoch, "dashboard_scope": if epoch.is_some() { "client" } else { "local" },
            "remote_busy": busy, "enabled": state.running.is_some(), "error": state.error})
    }

    pub(super) async fn pair(&self) -> Result<Value, HttpError> {
        let state = self.state.lock().await;
        if !state.running.as_ref().is_some_and(|running| !running.task.is_finished()) {
            return Err((StatusCode::CONFLICT, "Enable remote access first".into()));
        }
        let (_, host) = state.identity.as_ref().ok_or_else(|| failed("Pairing unavailable"))?;
        let bundle = host.offer(state.config.endpoint.into()).map_err(failed)?;
        Ok(json!({"bundle": bundle, "expires_seconds": 300}))
    }

    pub(super) async fn revoke(&self) -> Result<(), HttpError> {
        let mut state = self.state.lock().await;
        self.identity(&mut state)?;
        let (store, host) = state.identity.as_ref().expect("initialized identity");
        host.revoke(|| store.clear()).map_err(failed)
    }

    pub(super) async fn engine_control(&self, enabled: bool) -> Result<(), HttpError> {
        let state = self.state.lock().await;
        let (_, host) = state.identity.as_ref().ok_or_else(|| failed("Pair a device first"))?;
        host.set_engine_control(enabled).map_err(failed)
    }

    pub(super) async fn network_status(&self) -> Value {
        let state = self.state.lock().await;
        match &state.running {
            Some(running) => running.network.status().await,
            None => json!({"available": false, "enabled": false}),
        }
    }

    pub(super) async fn network_toggle(&self, enabled: bool) -> Result<Value, HttpError> {
        let state = self.state.lock().await;
        let running = state.running.as_ref().ok_or_else(|| failed("Enable remote access first"))?;
        running.network.set_enabled(enabled).await.map_err(|(status, error)| (status, error.into()))
    }
}

async fn serve_epoch(mut link: HostLink, options: &Options, data: &Path, host: Arc<Host>, local: &Arc<App>, dashboard: &super::paired_dashboard::Dashboard) -> io::Result<()> {
    let handle = link.handle();
    let incoming = match tokio::time::timeout(Duration::from_secs(30), link.recv()).await {
        Ok(Some(incoming)) => incoming,
        _ => return Ok(()),
    };
    let (request, reply) = incoming.into_parts();
    let Request::Projects { projects: offered } = request else {
        let _ = reply.send(Outcome::Error("Send the approved project manifest before MCP".into()));
        return Ok(());
    };
    let active = offered;
    if lyra_protocol::workspace_manifest::validate(&active).is_err() {
        let _ = reply.send(Outcome::Error("Invalid client project manifest".into()));
        return Ok(());
    }
    let device = link.device_id().to_owned();
    // Device ID is derived on the host from the authenticated credential.
    // Never use a peer-supplied path or name as a catalog directory.
    if device.len() != 64 || !device.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(io::Error::other("Invalid authenticated device identity"));
    }
    let directory = data.join("paired-projects").join(&device);
    std::fs::create_dir_all(&directory)?;
    let store = projects::Store::new(directory.clone());
    let roots = match remote_workspaces::reconcile_paired(&directory, &store, &device, &active) {
        Ok(roots) => roots,
        Err(error) => {
            eprintln!("Paired project catalog unavailable: {error}");
            let _ = reply.send(Outcome::Error("Project catalog unavailable; verify client bindings locally".into()));
            return Ok(());
        }
    };
    // Do not admit a fresh remote scope while a disconnected scope still
    // has detached workers. Local work itself never prevents connection.
    if local.other_scope_present() {
        drop(reply);
        handle.close();
        return Ok(());
    }
    let setup = local.device_setup.lock().await;
    let mut resolved = options.clone();
    prepare_runtime(&mut resolved).await?;
    let compute = node::Compute {
        alias: "paired-client".into(), roots: std::sync::RwLock::new(roots),
        link: handle.clone(), slot: Mutex::default(), pi_runtime: runtime(&resolved)?,
    };
    let app = super::build_app(options, data.to_path_buf(), local.host.clone(), None,
        Some(compute), store, None, directory.join("delegation-quality.json"), &local.shared)?;
    drop(setup);
    let _shutdown = EpochShutdown(&app);
    if let Err((_, error)) = app.projects.recover_tasks() {
        return Err(io::Error::other(format!("Paired queue recovery failed: {error}")));
    }
    dashboard.install_remote(app.clone()).await?;
    let mut background = JoinSet::new();
    background.spawn(projects::queue::dispatch(app.clone()));
    background.spawn(super::discover_startup_models(app.clone(), options.model.clone()));
    let mut calls = JoinSet::new();
    // The manifest reply is the application readiness checkpoint, not merely
    // the TLS handshake. Queued work has the exact epoch's approved roots.
    if reply.send(Outcome::Ok(project_mapping(&app))).is_ok() {
        background.spawn(super::paired_metrics::publish(app.clone(), handle.clone(), host.clone(), device.clone()));
        loop {
            tokio::select! {
                biased;
                result = calls.join_next(), if !calls.is_empty() => {
                    if result.is_some_and(|result| result.is_err()) { handle.close(); break; }
                }
                incoming = link.recv() => {
                    let Some(incoming) = incoming else { break; };
                    let (request, reply) = incoming.into_parts();
                    match request {
                        Request::Mcp { message } => {
                            let app = app.clone();
                            calls.spawn(async move {
                                let result = mcp::dispatch(app, message).await.unwrap_or(Value::Null);
                                let _ = reply.send(Outcome::Ok(result));
                            });
                        }
                        Request::EngineControl { engine, action } => {
                            let app = app.clone();
                            let host = host.clone();
                            let device = device.clone();
                            let handle = handle.clone();
                            calls.spawn(async move {
                                let result = super::paired_engines::execute(app, host, device, handle, engine, action).await;
                                let _ = reply.send(result);
                            });
                        }
                        Request::Projects { projects: offered } => {
                            let active = offered;
                            let compute = app.compute.as_ref().expect("paired compute");
                            // Additions only. Revoking or changing an existing
                            // binding requires closing the epoch first.
                            let additive = compute.roots.read().expect("compute roots")
                                .values().all(|old| active.contains(old));
                            if !additive || lyra_protocol::workspace_manifest::validate(&active).is_err() {
                                let _ = reply.send(Outcome::Error("Project changes require a fresh connection".into()));
                                handle.close();
                                break;
                            }
                            let app_for_update = app.clone();
                            let directory = directory.clone();
                            let device = device.clone();
                            let updated = tokio::task::spawn_blocking(move || {
                                remote_workspaces::reconcile_paired(&directory, &app_for_update.projects, &device, &active)
                            }).await;
                            match updated {
                                Ok(Ok(roots)) => {
                                    *compute.roots.write().expect("compute roots") = roots;
                                    app.task.send_modify(Snapshot::projects_changed);
                                    if reply.send(Outcome::Ok(project_mapping(&app))).is_err() { break; }
                                }
                                _ => {
                                    let _ = reply.send(Outcome::Error("Could not reconcile project catalog".into()));
                                    handle.close();
                                    break;
                                }
                            }
                        }
                        _ => {
                            let _ = reply.send(Outcome::Error("Unsupported compute operation".into()));
                        }
                    }
                }

            }
        }
    }

    // Do not admit a replacement epoch while an earlier one can still use
    // the catalog or GPU. Close the snapshot to wake waits and cancel Pi.
    handle.close();
    app.task.send_modify(Snapshot::close);
    dashboard.remove_remote(&app).await?;
    background.abort_all();
    while background.join_next().await.is_some() {}
    while calls.join_next().await.is_some() {}
    drain(&app).await?;
    drop(_shutdown);
    drop(app);
    Ok(())
}

fn project_mapping(app: &App) -> Value {
    let compute = app.compute.as_ref().expect("paired compute");
    let roots = compute.roots.read().expect("compute roots");
    json!({"projects": roots.iter().map(|(id, root)| json!({"project_id": id, "client_id": root.id})).collect::<Vec<_>>()})
}

// Close admission even if the supervisor drops the epoch before normal
// drain completes. Provider lifetime is deliberately not tied to this guard.
struct EpochShutdown<'a>(&'a App);
impl Drop for EpochShutdown<'_> {
    fn drop(&mut self) {
        self.0.task.send_modify(Snapshot::close);
    }
}

async fn drain(app: &Arc<App>) -> io::Result<()> {
    // Existing MCP and queue handlers may spawn work that intentionally
    // outlives their request. Keep the remote scope registered until all such
    // references are gone. The outer supervisor fails closed on timeout.
    while Arc::strong_count(app) != 1 {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Ok(())
}
