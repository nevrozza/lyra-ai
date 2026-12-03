//! Optional authenticated LAN listener owned by the normal Lyra process.
//! The listener and its client epochs never own local App or engine lifetime.
use std::{io, net::{Ipv4Addr, SocketAddrV4}, path::{Path, PathBuf}, sync::Arc, time::Duration};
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
use super::{App, compute_worker, mcp, node, projects, remote_workspaces,
    paired_dashboard::Dashboard};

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
impl Default for Config {
    fn default() -> Self {
        Self { enabled: false, endpoint: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8789) }
    }
}
impl Config {
    fn validate(self) -> io::Result<Self> {
        if !lyra_protocol::client_pairing::allowed_endpoint(self.endpoint.into()) {
            return Err(io::Error::other("Use an explicit private IPv4 or loopback address and nonzero port"));
        }
        Ok(self)
    }
}

struct Listening {
    endpoint: SocketAddrV4,
    stop: watch::Sender<bool>,
    status: watch::Receiver<HostStatus>,
    task: JoinHandle<io::Result<()>>,
}
impl Listening {
    async fn stop(self) -> io::Result<()> {
        self.stop.send_replace(true);
        self.task.await.map_err(io::Error::other)?
    }
}

#[derive(Default)]
struct State {
    config: Config,
    identity: Option<(Arc<HostStore>, Arc<Host>)>,
    running: Option<Listening>,
    error: Option<String>,
}

pub(super) struct Access {
    options: Options,
    data: PathBuf,
    local: Arc<App>,
    dashboard: Arc<Dashboard>,
    state: Mutex<State>,
}
impl Access {
    pub(super) fn new(options: Options, data: PathBuf, local: Arc<App>) -> Self {
        client_connection::init_connection_log(&data);
        Self { options, data, dashboard: Arc::new(Dashboard::new()), local, state: Mutex::default() }
    }

    fn path(&self) -> PathBuf { self.data.join("remote-access.json") }
    fn save(&self, config: Config) -> io::Result<()> {
        lyra_workspace::storage::write_json(&self.path(), &config)
    }
    fn identity(&self, state: &mut State) -> io::Result<(Arc<HostStore>, Arc<Host>)> {
        if let Some(identity) = &state.identity { return Ok(identity.clone()); }
        let (store, host) = HostStore::open(&self.data)?;
        let identity = (Arc::new(store), Arc::new(host));
        state.identity = Some(identity.clone());
        Ok(identity)
    }

    pub(super) async fn restore(&self) {
        let config = match std::fs::read(self.path()) {
            Ok(bytes) => serde_json::from_slice::<Config>(&bytes).map_err(io::Error::other)
                .and_then(Config::validate),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
            Err(error) => Err(error),
        };
        let config = match config {
            Ok(config) => config,
            Err(error) => {
                self.state.lock().await.error = Some(format!("Remote settings unavailable: {error}"));
                return;
            }
        };
        let config = if !self.path().exists() { self.options.paired_listen.map_or(config, |endpoint| Config { enabled: true, endpoint }) } else { config };
        {
            let mut state = self.state.lock().await;
            state.config = config;
            // Keep the existing identity (and a failed revocation's blocked
            // state) for the entire process, even while the port is closed.
            if self.data.join("client-host").exists() {
                if let Err(error) = self.identity(&mut state) { state.error = Some(error.to_string()); }
            }
        }
        if config.enabled {
            if let Err(error) = self.configure(config).await {
                eprintln!("Remote listener not started (local Lyra remains available): {error}");
            }
        }
    }

    async fn stop_locked(state: &mut State) -> io::Result<()> {
        if let Some((_, host)) = &state.identity {
            host.cancel_offer();
            host.set_viewer_enabled(false);
        }
        if let Some(running) = state.running.take() { running.stop().await?; }
        Ok(())
    }

    pub(super) async fn configure(&self, config: Config) -> io::Result<()> {
        let config = config.validate()?;
        let mut state = self.state.lock().await;
        let result = self.configure_locked(&mut state, config).await;
        state.error = result.as_ref().err().map(ToString::to_string);
        result
    }

    async fn configure_locked(&self, state: &mut State, config: Config) -> io::Result<()> {
        if !config.enabled {
            // Close admission even if persistence fails. Report that error
            // explicitly so the owner can repair settings before restarting.
            let saved = self.save(config);
            state.config = config;
            let stopped = Self::stop_locked(state).await;
            return stopped.and(saved);
        }
        if self.local.task.borrow().closed() { return Err(io::Error::other("Lyra is stopping")); }
        if state.running.as_ref().is_some_and(|run| run.endpoint == config.endpoint && !run.task.is_finished()) {
            return Ok(());
        }
        // Validate the runtime before changing an existing listener; never
        // install packages or start/stop an engine as part of this toggle.
        {
            let _guard = self.local.device_setup.lock().await;
            let mut options = self.options.clone();
            options.install_pi_runtime = false;
            prepare_runtime(&mut options).await?;
        }
        let (store, host) = self.identity(state)?;
        if host.pairing_status().1 { return Err(io::Error::other("Pairing is blocked; resolve credential storage first")); }
        let disabled = Config { enabled: false, endpoint: config.endpoint };
        self.save(disabled)?;
        state.config = disabled;
        Self::stop_locked(state).await?;
        if self.local.other_scope_present() {
            return Err(io::Error::other("Previous client execution has not drained"));
        }
        let listener = TcpListener::bind(config.endpoint).await?;
        self.save(config)?;
        state.config = config;
        let (stop, stop_rx) = watch::channel(false);
        let (status, status_rx) = watch::channel(HostStatus::Listening);
        let options = self.options.clone();
        let data = self.data.clone();
        let local = self.local.clone();
        let dashboard = self.dashboard.clone();
        let handler_host = host.clone();
        let task = tokio::spawn(client_connection::run_host(listener, host, store, stop_rx, status, move |link| {
            let (options, data, local, dashboard, host) = (options.clone(), data.clone(), local.clone(), dashboard.clone(), handler_host.clone());
            async move { serve_epoch(link, &options, &data, host, &local, &dashboard).await }
        }));
        state.running = Some(Listening { endpoint: config.endpoint, stop, status: status_rx, task });
        Ok(())
    }

    pub(super) async fn shutdown(&self) {
        let mut state = self.state.lock().await;
        if let Err(error) = Self::stop_locked(&mut state).await { eprintln!("Remote listener cleanup: {error}"); }
    }

    pub(super) async fn status(&self) -> Value {
        let mut state = self.state.lock().await;
        if state.running.as_ref().is_some_and(|run| run.task.is_finished()) {
            if let Err(error) = Self::stop_locked(&mut state).await { state.error = Some(error.to_string()); }
        }
        let (paired, blocked, engine_control) = state.identity.as_ref().map_or((false, false, false), |(_, host)| {
            let (paired, blocked) = host.pairing_status();
            (paired, blocked, host.engine_control_enabled())
        });
        let transport = state.running.as_ref().map_or("stopped", |run| match &*run.status.borrow() {
            HostStatus::Listening => "listening",
            HostStatus::Authenticating => "authenticating",
            HostStatus::Authenticated { .. } => "authenticated",
            HostStatus::Stopped => "stopped",
        });
        let device = state.identity.as_ref().and_then(|(_, host)| host.paired_device_id());
        let device_name = device.as_deref().and_then(|id| {
            let path = self.data.join("paired-projects").join(id).join("device-name.json");
            let name: String = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
            lyra_protocol::client_link::valid_device_name(&name).then_some(name)
        });
        let epoch = device.as_deref().and_then(|id| self.dashboard.epoch_for(id));
        let code = state.identity.as_ref().and_then(|(_, host)| host.code_status())
            .map(|(code, expires_seconds, attempts)| json!({"code": code, "expires_seconds": expires_seconds, "attempts": attempts}));
        json!({"enabled": state.running.is_some(), "endpoint": state.config.endpoint,
            "paired": paired, "blocked": blocked, "engine_control": engine_control,
            "transport": transport, "dashboard_epoch": epoch, "device_id": device, "device_name": device_name, "client_ready": epoch.is_some(), "pairing_code": code,
            "error": state.error})
    }

    pub(super) async fn pair(&self) -> io::Result<Value> {
        let mut state = self.state.lock().await;
        state.running.as_ref().filter(|run| !run.task.is_finished())
            .ok_or_else(|| io::Error::other("Enable remote access first"))?;
        let (_, host) = self.identity(&mut state)?;
        let (code, expires_seconds, attempts) = host.offer_code()?;
        Ok(json!({"code": code, "expires_seconds": expires_seconds, "attempts": attempts}))
    }

    pub(super) async fn cancel_pairing_code(&self) {
        let state = self.state.lock().await;
        if let Some((_, host)) = &state.identity { host.cancel_offer(); }
    }

    pub(super) async fn revoke(&self) -> io::Result<()> {
        let mut state = self.state.lock().await;
        let (store, host) = self.identity(&mut state)?;
        host.revoke(|| store.clear())
    }

    pub(super) async fn engine_control(&self, enabled: bool) -> io::Result<()> {
        let mut state = self.state.lock().await;
        let (_, host) = self.identity(&mut state)?;
        host.set_engine_control(enabled)
    }

    pub(super) async fn network_status(&self) -> Value {
        let state = self.state.lock().await;
        let available = state.running.as_ref().is_some_and(|run| !run.task.is_finished());
        let enabled = available && state.identity.as_ref().is_some_and(|(_, host)| host.viewer_enabled());
        let connected = state.identity.as_ref().and_then(|(_, host)| host.paired_device_id())
            .is_some_and(|device| self.dashboard.epoch_for(&device).is_some());
        json!({"available": available, "enabled": enabled, "connected": connected})
    }

    pub(super) async fn network_toggle(&self, enabled: bool) -> Result<Value, (axum::http::StatusCode, &'static str)> {
        let state = self.state.lock().await;
        if !state.running.as_ref().is_some_and(|run| !run.task.is_finished()) {
            return Err((axum::http::StatusCode::CONFLICT, "Enable remote access first"));
        }
        let (_, host) = state.identity.as_ref().ok_or((axum::http::StatusCode::CONFLICT, "No host identity"))?;
        host.set_viewer_enabled(enabled);
        let connected = host.paired_device_id().is_some_and(|device| self.dashboard.epoch_for(&device).is_some());
        Ok(json!({"available": true, "enabled": host.viewer_enabled(), "connected": connected}))
    }

    pub(super) async fn client_dashboard(&self, request: axum::extract::Request) -> axum::response::Response {
        self.dashboard.request(request).await
    }

    /// Local owner can inspect the currently enrolled device's saved catalog
    /// without constructing a compute App, recovering jobs or opening a link.
    pub(super) async fn client_history(&self, request: axum::extract::Request) -> axum::response::Response {
        use axum::{http::{Method, StatusCode}, response::IntoResponse};
        if request.method() != Method::GET { return StatusCode::METHOD_NOT_ALLOWED.into_response(); }
        let Some(requested) = request.headers().get("x-lyra-dashboard-device").and_then(|value| value.to_str().ok()) else {
            return StatusCode::FORBIDDEN.into_response();
        };
        let device = {
            let state = self.state.lock().await;
            state.identity.as_ref().and_then(|(_, host)| host.paired_device_id())
        };
        let Some(device) = device.filter(|device| device == requested) else {
            return (StatusCode::FORBIDDEN, "Client enrollment changed").into_response();
        };
        let path = request.uri().path().to_owned();
        let data = self.data.clone();
        let local = self.local.clone();
        let result = tokio::task::spawn_blocking(move || {
            use axum::{Json, response::IntoResponse};
            let directory = data.join("paired-projects").join(&device);
            let store = projects::Store::new(directory.clone());
            let catalog = match remote_workspaces::saved_catalog(&directory, &store, &device) {
                Ok(catalog) => catalog,
                Err(error) => {
                    eprintln!("Saved client history unavailable: {error}");
                    return (StatusCode::SERVICE_UNAVAILABLE, "Saved client history unavailable").into_response();
                }
            };
            if path == "/local/client-history/projects" { return Json(catalog).into_response(); }
            let parts: Vec<_> = path.split('/').collect();
            // The sole history route accepts only exact numeric project/chat IDs.
            if let ["", "local", "client-history", "projects", project, "sessions", chat] = parts.as_slice() {
                if let (Ok(project_id), Ok(project_session_id)) = (project.parse::<u64>(), chat.parse::<u64>()) {
                    if catalog.projects.iter().any(|p| p.id == project_id && p.sessions.iter().any(|s| s.id == project_session_id)) {
                        return match store.history(projects::SessionKey { project_id, project_session_id }, &local.benchmarks, true) {
                            Ok(messages) => Json(messages).into_response(),
                            Err(error) => error.into_response(),
                        };
                    }
                    return StatusCode::NOT_FOUND.into_response();
                }
            }
            StatusCode::FORBIDDEN.into_response()
        }).await;
        // A revocation/re-enrollment during the disk read must not publish
        // a response to an old tab under the new enrollment.
        let current = {
            let state = self.state.lock().await;
            state.identity.as_ref().and_then(|(_, host)| host.paired_device_id())
        };
        if current.as_deref() != Some(requested) {
            return (StatusCode::FORBIDDEN, "Client enrollment changed").into_response();
        }
        result.unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    }
}

async fn serve_epoch(mut link: HostLink, options: &Options, data: &Path, host: Arc<Host>, local: &Arc<App>, dashboard: &super::paired_dashboard::Dashboard) -> io::Result<()> {
    let handle = link.handle();
    let incoming = match tokio::time::timeout(Duration::from_secs(30), link.recv()).await {
        Ok(Some(incoming)) => incoming,
        _ => {
            client_connection::connection_log("host: initial project manifest missing or timed out");
            return Ok(());
        }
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
    // Do not admit a fresh remote scope while a disconnected scope still
    // has detached workers. Local work itself never prevents connection.
    if local.other_scope_present() || local.task.borrow().closed() {
        drop(reply);
        handle.close();
        return Ok(());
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
    let setup = local.device_setup.lock().await;
    let mut resolved = options.clone();
    resolved.install_pi_runtime = false;
    let prepared = match prepare_runtime(&mut resolved).await {
        Ok(()) => runtime(&resolved),
        Err(error) => Err(error),
    };
    let pi_runtime = match prepared {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Protected Pi runtime unavailable: {error}");
            let _ = reply.send(Outcome::Error("Protected Pi runtime unavailable; check the PC settings".into()));
            return Ok(());
        }
    };
    if local.task.borrow().closed() {
        handle.close();
        return Ok(());
    }
    let compute = node::Compute {
        alias: "paired-client".into(), roots: std::sync::RwLock::new(roots),
        link: handle.clone(), slot: Mutex::default(), pi_runtime,
    };
    let app = super::build_app(options, data.to_path_buf(), local.host.clone(), None,
        Some(compute), store, None, directory.join("delegation-quality.json"), &local.shared)?;
    drop(setup);
    let _shutdown = EpochShutdown(&app);
    if let Err((_, error)) = app.projects.recover_tasks() {
        return Err(io::Error::other(format!("Paired queue recovery failed: {error}")));
    }
    dashboard.install_remote(&app, &device)?;
    client_connection::connection_log("host: project manifest synchronized");
    let mut background = JoinSet::new();
    background.spawn(super::discover_startup_models(app.clone(), options.model.clone()));
    let mut calls = JoinSet::new();
    let mut text_stream:Option<super::paired_text::Stream>=None;
    let mut device_name = handle.device_name();
    // The manifest reply is the application readiness checkpoint, not merely
    // the TLS handshake. Queued work has the exact epoch's approved roots.
    if reply.send(Outcome::Ok(project_mapping(&app))).is_ok() {
        app.queue_ready.store(true, std::sync::atomic::Ordering::Release);
        app.fifo.wake();
        background.spawn(super::paired_metrics::publish(app.clone(), handle.clone(), host.clone(), device.clone()));
        loop {
            tokio::select! {
                biased;
                result = calls.join_next(), if !calls.is_empty() => {
                    if result.is_some_and(|result| result.is_err()) { handle.close(); break; }
                }
                changed = device_name.changed() => {
                    if changed.is_ok() {
                        let name = device_name.borrow_and_update().clone();
                        if let Some(name) = name {
                            if let Err(error) = lyra_workspace::storage::write_json(&directory.join("device-name.json"), &name) {
                                client_connection::connection_log(&format!("host: device metadata persistence failed: {:?}", error.kind()));
                            }
                        }
                    }
                }
                incoming = link.recv() => {
                    let Some(incoming) = incoming else { break; };
                    let (request, reply) = incoming.into_parts();
                    match request {
                        Request::TextStart{stream_id,project_id,model,messages}=>{
                            let result=if text_stream.is_some(){Err("Finish the current text stream first".into())}
                            else{super::paired_text::Stream::start(app.clone(),stream_id,project_id,model,messages,&mut calls).map(|stream|{text_stream=Some(stream);json!({"started":true})})};
                            let _=reply.send(super::paired_text::response(result));
                        }
                        Request::InferencePlan{project_id,model,work}=>{
                            if text_stream.is_some(){
                                let _=reply.send(Outcome::Error("Finish the current inference stream first".into()));
                            }else{
                                let app=app.clone();
                                calls.spawn(async move{
                                    let result=super::paired_text::plan(app,project_id,model,work).await;
                                    let _=reply.send(super::paired_text::response(result));
                                });
                            }
                        }
                        Request::InferenceStart{stream_id,project_id,model,context_tokens,work,body}=>{
                            let result=if text_stream.is_some(){Err("Finish the current inference stream first".into())}
                            else{super::paired_text::Stream::start_inference(app.clone(),stream_id,project_id,model,context_tokens,work,body,&mut calls).map(|stream|{text_stream=Some(stream);json!({"started":true})})};
                            let _=reply.send(super::paired_text::response(result));
                        }
                        Request::TextPoll{stream_id}=>{
                            let result=text_stream.as_mut().ok_or_else(||"No active text stream".to_owned()).and_then(|stream|stream.poll(&stream_id));
                            let result=result.map(|(value,terminal)|{if terminal{text_stream.take();}value});
                            let _=reply.send(super::paired_text::response(result));
                        }
                        Request::TextStop{stream_id}=>{
                            let result=text_stream.as_ref().ok_or_else(||"No active text stream".to_owned()).and_then(|stream|stream.stop(&stream_id)).map(|_|json!({"stopping":true}));
                            let _=reply.send(super::paired_text::response(result));
                        }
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
    app.fifo.wake();
    dashboard.remove_remote(&app);
    text_stream.take();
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
    json!({"device_name_supported": true, "projects": roots.iter().map(|(id, root)| json!({"project_id": id, "client_id": root.id})).collect::<Vec<_>>()})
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
