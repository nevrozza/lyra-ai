//! Optional authenticated LAN listener owned by the normal Lyra process.
//! The listener and its client epochs never own local App or engine lifetime.
use std::{collections::BTreeMap, io, net::{Ipv4Addr, SocketAddrV4}, path::{Path, PathBuf}, sync::Arc, time::Duration};
use lyra_protocol::{
    client_connection::{self, HostStatus},
    client_link::{Outcome, Request},
    client_store::HostStore,
    client_tls::{Host, HostLink},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::{Mutex, watch}, task::{JoinHandle, JoinSet}};
use crate::Options;
use super::{App, paired_dashboard::Dashboard};
use lyra_protocol::client_link::Project;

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
        let (store, host) = self.identity(state)?;
        if host.pairing_status().1 { return Err(io::Error::other("Pairing is blocked; resolve credential storage first")); }
        let disabled = Config { enabled: false, endpoint: config.endpoint };
        self.save(disabled)?;
        state.config = disabled;
        Self::stop_locked(state).await?;
        let listener = TcpListener::bind(config.endpoint).await?;
        self.save(config)?;
        state.config = config;
        let (stop, stop_rx) = watch::channel(false);
        let (status, status_rx) = watch::channel(HostStatus::Listening);
        let data = self.data.clone();
        let local = self.local.clone();
        let dashboard = self.dashboard.clone();
        let handler_host = host.clone();
        let task = tokio::spawn(client_connection::run_host(listener, host, store, stop_rx, status, move |link| {
            let (data, local, dashboard, host) = (data.clone(), local.clone(), dashboard.clone(), handler_host.clone());
            async move { serve_epoch(link, &data, host, &local, &dashboard).await }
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

    /// Old project histories remain on disk; never expose or import them
    /// into the new inference-only connection.
    pub(super) async fn client_history(&self, _request: axum::extract::Request) -> axum::response::Response {
        use axum::response::IntoResponse;
        (axum::http::StatusCode::GONE, "Project history belongs to Lyra Client").into_response()
    }
}

// The manifest is only an inference authorization, not a PC workspace
// catalog. Numeric IDs are epoch-local acknowledgements for the current
// Client sync protocol; no paths or remote tasks are created or persisted.
struct Grants {
    active: Vec<Project>,
    ids: BTreeMap<String,u64>,
}
impl Grants {
    fn new() -> Self { Self { active: Vec::new(), ids: BTreeMap::new() } }
    fn update(&mut self, offered: Vec<Project>) -> io::Result<Value> {
        lyra_protocol::workspace_manifest::validate(&offered)?;
        if offered.iter().any(|p|p.id.len()!=32||!p.id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))||p.name!=p.id||p.root!=format!("grant:{}",p.id)){
            return Err(io::Error::other("Expected opaque inference grants, not project paths"));
        }
        if !self.active.iter().all(|old|offered.contains(old)) {
            return Err(io::Error::other("Project changes require a fresh connection"));
        }
        for project in &offered {
            if !self.ids.contains_key(&project.id) {
                let next=self.ids.len() as u64+1;
                self.ids.insert(project.id.clone(),next);
            }
        }
        self.active=offered;
        Ok(json!({"device_name_supported":true,"client_pi":true,"inference_only":true,
            "projects":self.ids.iter().map(|(id,number)|json!({"project_id":number,"client_id":id})).collect::<Vec<_>>() }))
    }
    fn permits(&self, project: &str) -> bool { self.ids.contains_key(project) }
}

async fn inspect_only(app: Arc<App>, message: Value) -> Outcome {
    let Some(id)=message.get("id").filter(|id|id.is_string()||id.is_number()) else {
        return Outcome::Error("Invalid inspection request".into());
    };
    if message["jsonrpc"]!="2.0"||message["method"]!="tools/call"||message["params"]["name"]!="inspect" {
        return Outcome::Error("Compute serves inference and inspection only; use Lyra Client for project work".into());
    }
    let args=message["params"].get("arguments").cloned().unwrap_or_else(||json!({}));
    let result=match serde_json::from_value::<super::model_inspection::Inspect>(args) {
        Ok(request)=>super::model_inspection::inspect_paired(app,request).await,
        Err(_)=>Err("Invalid inspection arguments".into()),
    };
    let (text,is_error)=match result{Ok(text)=>(text,false),Err(error)=>(error,true)};
    Outcome::Ok(json!({"jsonrpc":"2.0","id":id,"result":{"isError":is_error,"content":[{"type":"text","text":text}]}}))
}

async fn serve_epoch(mut link: HostLink, data: &Path, host: Arc<Host>, local: &Arc<App>, dashboard: &super::paired_dashboard::Dashboard) -> io::Result<()> {
    let handle=link.handle();
    let incoming=match tokio::time::timeout(Duration::from_secs(30),link.recv()).await {
        Ok(Some(incoming))=>incoming,
        _=>return Ok(()),
    };
    let (request,reply)=incoming.into_parts();
    let Request::Projects{projects:offered}=request else{
        let _=reply.send(Outcome::Error("Send the approved inference manifest first".into()));
        return Ok(());
    };
    let mut grants=Grants::new();
    let mapping=match grants.update(offered){
        Ok(mapping)=>mapping,
        Err(error)=>{let _=reply.send(Outcome::Error(error.to_string()));return Ok(())}
    };
    let device=link.device_id().to_owned();
    if device.len()!=64||!device.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)){
        return Err(io::Error::other("Invalid authenticated device identity"));
    }
    if local.task.borrow().closed(){handle.close();return Ok(())}
    // No remote App, Pi runtime, project store or queue. All physical
    // resource admission uses the ordinary host's shared engine state.
    let directory=data.join("paired-projects").join(&device);
    std::fs::create_dir_all(&directory)?;
    let _epoch=dashboard.install_epoch(&device)?;
    if reply.send(Outcome::Ok(mapping)).is_err(){return Ok(())}
    let mut background=JoinSet::new();
    background.spawn(super::paired_metrics::publish(local.clone(),handle.clone(),host.clone(),device.clone()));
    let mut calls=JoinSet::new();
    let mut text_stream:Option<super::paired_text::Stream>=None;
    let mut device_name=handle.device_name();
    loop {
        tokio::select! {
            biased;
            result=calls.join_next(),if !calls.is_empty()=>{
                if result.is_some_and(|result|result.is_err()){handle.close();break}
            }
            changed=device_name.changed()=>{
                if changed.is_ok(){
                    let name=device_name.borrow_and_update().clone();
                    if let Some(name)=name{
                        if let Err(error)=lyra_workspace::storage::write_json(&directory.join("device-name.json"),&name){
                            client_connection::connection_log(&format!("host: device metadata persistence failed: {:?}",error.kind()));
                        }
                    }
                }
            }
            incoming=link.recv()=>{
                let Some(incoming)=incoming else{break};
                let (request,reply)=incoming.into_parts();
                match request {
                    Request::InferencePlan{project_id,model,work}=>{
                        if !grants.permits(&project_id)||text_stream.is_some(){
                            let _=reply.send(Outcome::Error("Project inference not granted or stream still active".into()));
                        }else{
                            let app=local.clone();let closed=handle.closed();
                            calls.spawn(async move{
                                let result=super::paired_text::plan(app,model,work,closed).await;
                                let _=reply.send(super::paired_text::response(result));
                            });
                        }
                    }
                    Request::InferenceStart{stream_id,project_id,model,context_tokens,work,body}=>{
                        let result=if !grants.permits(&project_id)||text_stream.is_some(){
                            Err("Project inference not granted or stream still active".into())
                        }else{
                            super::paired_text::Stream::start_inference(local.clone(),stream_id,project_id,model,context_tokens,work,body,&mut calls)
                                .map(|stream|{text_stream=Some(stream);json!({"started":true})})
                        };
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::TextPoll{stream_id}=>{
                        let result=text_stream.as_mut().ok_or_else(||"No active inference stream".to_owned()).and_then(|stream|stream.poll(&stream_id));
                        let result=result.map(|(value,terminal)|{if terminal{text_stream.take();}value});
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::TextStop{stream_id}=>{
                        let result=text_stream.as_ref().ok_or_else(||"No active inference stream".to_owned()).and_then(|stream|stream.stop(&stream_id)).map(|_|json!({"stopping":true}));
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::Mcp{message}=>{
                        let app=local.clone();
                        calls.spawn(async move{
                            let result=inspect_only(app,message).await;
                            let _=reply.send(result);
                        });
                    }
                    Request::EngineControl{engine,action}=>{
                        let (app,host,device,handle)=(local.clone(),host.clone(),device.clone(),handle.clone());
                        calls.spawn(async move{
                            let result=super::paired_engines::execute(app,host,device,handle,engine,action).await;
                            let _=reply.send(result);
                        });
                    }
                    Request::Projects{projects:offered}=>{
                        match grants.update(offered){
                            Ok(mapping)=>{if reply.send(Outcome::Ok(mapping)).is_err(){break}}
                            Err(error)=>{let _=reply.send(Outcome::Error(error.to_string()));handle.close();break}
                        }
                    }
                    _=>{let _=reply.send(Outcome::Error("Unsupported inference-only Compute operation".into()));}
                }
            }
        }
    }
    // Never close the local App on client disconnect. Stop the one stream
    // and drain its real engine admission before accepting another epoch.
    handle.close();
    text_stream.take();
    background.abort_all();
    while background.join_next().await.is_some(){}
    while calls.join_next().await.is_some(){}
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    fn project(id:&str)->Project{let id=id.repeat(32);Project{id:id.clone(),name:id.clone(),root:format!("grant:{id}")}}
    #[test]fn inference_manifest_is_additive_and_epoch_local(){
        let mut grants=Grants::new();
        let a=project("a");let b=project("b");
        assert!(grants.update(vec![a.clone()]).is_ok());
        assert!(grants.permits(&"a".repeat(32)));assert!(!grants.permits(&"b".repeat(32)));
        let mapping=grants.update(vec![b.clone(),a.clone()]).unwrap();
        assert_eq!(mapping["projects"][0]["project_id"],1);
        assert!(grants.update(vec![b]).is_err());assert!(grants.permits(&"a".repeat(32)));
        let mut modified=a;modified.root="/other".into();
        assert!(grants.update(vec![modified]).is_err());
    }
}
