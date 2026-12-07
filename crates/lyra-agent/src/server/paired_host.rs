//! Optional authenticated LAN listener owned by the normal Lyra process.
//! The listener and its client epochs never own local App or engine lifetime.
use std::{collections::BTreeSet, io, net::{Ipv4Addr, SocketAddrV4}, path::{Path, PathBuf}, sync::Arc, time::Duration};
use lyra_protocol::{
    client_connection::{self, HostStatus},
    client_link::{Outcome, Reply, Request},
    client_store::HostStore,
    client_tls::{Host, HostLink},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::{Mutex, watch}, task::{JoinHandle, JoinSet}};
use crate::Options;
use super::{App, paired_dashboard::Dashboard};
use lyra_protocol::client_link::valid_inference_grants;
const TEXT_POLL_WAIT_MS:u64=250;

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
        client_connection::init_connection_log(&data.join("logs"));
        Self { options, data, dashboard: Arc::new(Dashboard::new()), local, state: Mutex::default() }
    }

    fn path(&self) -> PathBuf { self.data.join("connections/remote-access.json") }
    fn save(&self, config: Config) -> io::Result<()> {
        lyra_workspace::storage::write_json(&self.path(), &config)
    }
    fn identity(&self, state: &mut State) -> io::Result<(Arc<HostStore>, Arc<Host>)> {
        if let Some(identity) = &state.identity { return Ok(identity.clone()); }
        let (store, host) = HostStore::open(&self.data.join("connections"))?;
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
            if self.data.join("connections/client-host").exists() {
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

    pub(super) async fn client_mirror(&self,device:&str)->Option<Value>{
        let state=self.state.lock().await;
        let (_,host)=state.identity.as_ref()?;
        if host.pairing_status().1 || !host.paired_devices().iter().any(|id|id==device){return None}
        self.dashboard.mirror(device)
    }

    pub(super) async fn status(&self) -> Value {
        let mut state = self.state.lock().await;
        if state.running.as_ref().is_some_and(|run| run.task.is_finished()) {
            if let Err(error) = Self::stop_locked(&mut state).await { state.error = Some(error.to_string()); }
        }
        let (paired, blocked) = state.identity.as_ref().map_or((false,false), |(_,host)|host.pairing_status());
        let transport = state.running.as_ref().map_or("stopped", |run| match &*run.status.borrow() {
            HostStatus::Listening => "listening",
            HostStatus::Authenticating => "authenticating",
            HostStatus::Authenticated => "authenticated",
            HostStatus::Stopped => "stopped",
        });
        let devices=state.identity.as_ref().map_or_else(Vec::new,|(_,host)|host.paired_devices().into_iter().map(|id|{
            let path=self.data.join("connections/paired-projects").join(&id).join("device-name.json");
            let name=std::fs::read(path).ok().and_then(|bytes|serde_json::from_slice::<String>(&bytes).ok())
                .filter(|name|lyra_protocol::client_link::valid_device_name(name));
            let epoch=if blocked{None}else{self.dashboard.epoch_for(&id)};
            json!({"device_id":id,"device_name":name,"dashboard_epoch":epoch,"client_ready":epoch.is_some(),
                "engine_control":host.engine_control_for(&id)})
        }).collect::<Vec<_>>());
        let ready=devices.iter().any(|d|d["client_ready"]==true);
        let capacity=lyra_protocol::client_tls::MAX_PAIRED_CLIENTS;
        let code = state.identity.as_ref().and_then(|(_, host)| host.code_status())
            .map(|(code, expires_seconds, attempts)| json!({"code": code, "expires_seconds": expires_seconds, "attempts": attempts}));
        json!({"enabled": state.running.is_some(), "endpoint": state.config.endpoint,
            "paired": paired, "blocked": blocked, "devices": devices, "capacity":capacity,
            "transport": transport, "client_ready": ready, "pairing_code": code,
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

    pub(super) async fn revoke(&self, device:Option<String>) -> io::Result<()> {
        let mut state = self.state.lock().await;
        let (store, host) = self.identity(&mut state)?;
        match device { Some(id)=>host.revoke_device(&id,||store.clear_device(&id)), None=>host.revoke_all(||store.clear()) }
    }

    pub(super) async fn engine_control(&self, device:&str, enabled: bool) -> io::Result<()> {
        let mut state = self.state.lock().await;
        let (_, host) = self.identity(&mut state)?;
        host.set_engine_control(device,enabled)
    }

    pub(super) async fn network_status(&self) -> Value {
        let state = self.state.lock().await;
        let available = state.running.as_ref().is_some_and(|run| !run.task.is_finished());
        let enabled = available && state.identity.as_ref().is_some_and(|(_, host)| host.viewer_enabled());
        let connected = state.identity.as_ref().is_some_and(|(_,host)|host.paired_devices().iter().any(|device|self.dashboard.epoch_for(device).is_some()));
        json!({"available": available, "enabled": enabled, "connected": connected})
    }

    pub(super) async fn network_toggle(&self, enabled: bool) -> Result<Value, (axum::http::StatusCode, &'static str)> {
        let state = self.state.lock().await;
        if !state.running.as_ref().is_some_and(|run| !run.task.is_finished()) {
            return Err((axum::http::StatusCode::CONFLICT, "Enable remote access first"));
        }
        let (_, host) = state.identity.as_ref().ok_or((axum::http::StatusCode::CONFLICT, "No host identity"))?;
        host.set_viewer_enabled(enabled);
        let connected = host.paired_devices().iter().any(|device|self.dashboard.epoch_for(device).is_some());
        Ok(json!({"available": true, "enabled": host.viewer_enabled(), "connected": connected}))
    }


}

// An epoch has only a set of approved inference identities. Removing a
// grant requires closing the connection, draining all physical inference.
struct Grants{active:BTreeSet<String>}
impl Grants{
    fn new()->Self{Self{active:BTreeSet::new()}}
    fn update(&mut self,offered:Vec<String>)->io::Result<Value>{
        if !valid_inference_grants(&offered){return Err(io::Error::other("Invalid inference grants"))}
        let next=offered.into_iter().collect::<BTreeSet<_>>();
        if !self.active.is_subset(&next){return Err(io::Error::other("Grant removal requires a fresh connection"))}
        self.active=next;
        Ok(json!({"device_name_supported":true,"client_pi":true,"inference_only":true,"generation_inspection":true,"generation_jobs":true,"project_ids":self.active}))
    }
    fn permits(&self,project:&str)->bool{self.active.contains(project)}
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
    let Request::InferenceGrants{project_ids:offered}=request else{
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
    let directory=data.join("connections/paired-projects").join(&device);
    std::fs::create_dir_all(&directory)?;
    let _epoch=dashboard.install_epoch(&device)?;
    dashboard.attach(&device,handle.clone());
    if reply.send(Outcome::Ok(mapping)).is_err(){return Ok(())}
    let mut background=JoinSet::new();
    background.spawn(super::paired_metrics::publish(local.clone(),handle.clone(),host.clone(),device.clone()));
    let mut calls=JoinSet::new();
    let mut text_stream:Option<super::paired_text::Stream>=None;
    let mut generation=super::paired_generation::Jobs::default();
    let mut upload_tick=tokio::time::interval(Duration::from_secs(5));
    upload_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Keep at most one waiting poll per connection epoch. A short deadline
    // bounds cancellation latency for existing clients which poll synchronously.
    let mut pending_poll:Option<(Reply,tokio::time::Instant)>=None;
    let mut device_name=handle.device_name();
    loop {
        tokio::select! {
            biased;
            result=calls.join_next(),if !calls.is_empty()=>{
                if result.is_some_and(|result|result.is_err()){handle.close();break}
            }
            _=upload_tick.tick()=>{generation.expire_upload();}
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
            result=async{
                let deadline=pending_poll.as_ref().expect("pending text poll").1;
                text_stream.as_mut().expect("active text stream").poll_until(deadline).await
            },if pending_poll.is_some()=>{
                let (value,terminal)=result;
                let (reply,_)=pending_poll.take().expect("pending text poll");
                if terminal{text_stream.take();}
                if reply.send(Outcome::Ok(value)).is_err(){break}
            }
            incoming=link.recv()=>{
                let Some(incoming)=incoming else{break};
                let (request,reply)=incoming.into_parts();
                match request {
                    Request::GenerationCapabilities{project_id}=>{
                        if !grants.permits(&project_id){
                            let _=reply.send(Outcome::Error("Project inference not granted".into()));
                        }else{
                            let app=local.clone();
                            calls.spawn(async move{
                                let discovery=super::generation_runtime::ensure_inventory(app.clone()).await;
                                let result=tokio::task::spawn_blocking(move||{
                                    let mut value=app.generation_workflows.capabilities(app.comfyui_service.reference_upload_capability()?)?;
                                    value["execution_enabled"]=json!(app.comfyui_service.paired_generation_enabled()?);
                                    value["output_limits"]=app.comfyui_service.output_capability()?;
                                    if app.comfyui_service.autonomous_enabled()?{
                                        value["client_graph_policy"]=json!(lyra_protocol::client_link::INSTALLED_GRAPH_POLICY);
                                        value["installed_nodes"]=app.generation_workflows.installed_capabilities()?;
                                        value["client_graph_references"]=json!(true);
                                        value["project_file_references"]=json!(true);
                                    }
                                    if let Err(error)=discovery{value["inventory_error"]=json!(error);}
                                    Ok::<_,String>(value)
                                })
                                    .await.map_err(|e|e.to_string()).and_then(|v|v);
                                let _=reply.send(super::paired_text::response(result));
                            });
                        }
                    }
                    Request::GenerationValidate{project_id,graph}=>{
                        if !grants.permits(&project_id){
                            let _=reply.send(Outcome::Error("Project inference not granted".into()));
                        }else{
                            let app=local.clone();
                            calls.spawn(async move{
                                let result=async{
                                    super::generation_runtime::ensure_inventory(app.clone()).await?;
                                    tokio::task::spawn_blocking(move||{
                                        if lyra_protocol::client_link::installed_graph(&graph){
                                            if !app.comfyui_service.autonomous_enabled()?{return Err("Enable autonomous installed-node generation on Compute".into())}
                                            let checked=app.generation_workflows.validate_installed(&graph)?;
                                            return Ok(json!({"revision":checked.revision,"policy":lyra_protocol::client_link::INSTALLED_GRAPH_POLICY,"graph":checked.graph,"inventory_status":"last_observed"}))
                                        }
                                        let checked=app.generation_workflows.validate_client(&graph)?;
                                        Ok(json!({"revision":checked.revision()?,"policy":"checkpoint_png_v1","graph":checked.graph(),"inventory_status":"last_observed"}))
                                    }).await.map_err(|e|e.to_string())?
                                }.await;
                                let _=reply.send(super::paired_text::response(result));
                            });
                        }
                    }
                    Request::GenerationStart{project_id,chat_id,job_id,submission}=>{
                        let result=if !grants.permits(&project_id)||text_stream.is_some(){
                            Err("Project inference not granted or text stream still active".into())
                        }else{
                            generation.start(local.clone(),super::paired_generation::Identity{project:project_id,chat:chat_id,job:job_id},submission,&mut calls)
                        };
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::GenerationStartWithReferences{project_id,chat_id,job_id,submission,references}=>{
                        let result=if !grants.permits(&project_id)||text_stream.is_some(){
                            Err("Project inference not granted or text stream still active".into())
                        }else{
                            generation.start_references(local.clone(),super::paired_generation::Identity{project:project_id,chat:chat_id,job:job_id},submission,references,&mut calls)
                        };
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::GenerationUploadBegin{project_id,chat_id,job_id,submission,references}=>{
                        let result=if !grants.permits(&project_id)||text_stream.is_some(){
                            Err("Project inference not granted or text stream still active".into())
                        }else{generation.upload_begin(local,super::paired_generation::Identity{project:project_id,chat:chat_id,job:job_id},submission,references)};
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::GenerationUploadChunk{project_id,chat_id,job_id,index,offset,data}=>{
                        let result=if !grants.permits(&project_id)||!local.comfyui_service.paired_generation_enabled().unwrap_or(false){
                            Err("Reference upload permission revoked".into())
                        }else{generation.upload_chunk(&super::paired_generation::Identity{project:project_id,chat:chat_id,job:job_id},index,offset,&data)};
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::GenerationUploadCommit{project_id,chat_id,job_id}=>{
                        let identity=super::paired_generation::Identity{project:project_id,chat:chat_id,job:job_id};
                        let result=if !grants.permits(&identity.project)||text_stream.is_some(){
                            let _=generation.upload_abort(&identity);
                            Err("Project inference not granted or text stream still active".into())
                        }else{generation.upload_commit(local.clone(),identity,&mut calls)};
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::GenerationUploadAbort{project_id,chat_id,job_id}=>{
                        let result=generation.upload_abort(&super::paired_generation::Identity{project:project_id,chat:chat_id,job:job_id});
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::GenerationStatus{project_id,chat_id,job_id}=>{
                        let result=generation.status(&super::paired_generation::Identity{project:project_id,chat:chat_id,job:job_id});
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::GenerationCancel{project_id,chat_id,job_id}=>{
                        let result=generation.cancel(&super::paired_generation::Identity{project:project_id,chat:chat_id,job:job_id});
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::GenerationRead{project_id,chat_id,job_id,artifact,offset}=>{
                        let result=generation.read(&super::paired_generation::Identity{project:project_id,chat:chat_id,job:job_id},artifact,offset);
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::GenerationRelease{project_id,chat_id,job_id}=>{
                        let result=generation.release(&super::paired_generation::Identity{project:project_id,chat:chat_id,job:job_id});
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::ThinkingOptions{project_id,model}=>{
                        if !grants.permits(&project_id){
                            let _=reply.send(Outcome::Error("Project inference not granted".into()));
                        }else{
                            let app=local.clone();
                            calls.spawn(async move{
                                let result=tokio::task::spawn_blocking(move||super::providers::thinking_options(&app,&model))
                                    .await.map_err(|e|e.to_string()).and_then(|v|v);
                                let _=reply.send(super::paired_text::response(result));
                            });
                        }
                    }
                    Request::InferencePlan{project_id,model,work,thinking}=>{
                        if !grants.permits(&project_id)||text_stream.is_some(){
                            let _=reply.send(Outcome::Error("Project inference not granted or stream still active".into()));
                        }else{
                            let app=local.clone();let closed=handle.closed();
                            calls.spawn(async move{
                                let result=super::paired_text::plan(app,model,work,thinking,closed).await;
                                let _=reply.send(super::paired_text::response(result));
                            });
                        }
                    }
                    Request::InferenceStart{stream_id,project_id,model,context_tokens,work,body,thinking}=>{
                        let result=if !grants.permits(&project_id)||text_stream.is_some(){
                            Err("Project inference not granted or stream still active".into())
                        }else{
                            super::paired_text::Stream::start_inference(local.clone(),stream_id,project_id,model,context_tokens,work,thinking,body,&mut calls)
                                .map(|stream|{text_stream=Some(stream);json!({"started":true,"poll_wait_ms":TEXT_POLL_WAIT_MS})})
                        };
                        let _=reply.send(super::paired_text::response(result));
                    }
                    Request::TextPoll{stream_id}=>{
                        let result=text_stream.as_ref().ok_or_else(||"No active inference stream".to_owned()).and_then(|stream|stream.validate_id(&stream_id));
                        if let Err(error)=result{
                            let _=reply.send(Outcome::Error(error));
                        }else if pending_poll.is_some(){
                            let _=reply.send(Outcome::Error("Text poll already outstanding".into()));
                        }else{
                            pending_poll=Some((reply,tokio::time::Instant::now()+Duration::from_millis(TEXT_POLL_WAIT_MS)));
                        }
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
                    Request::InferenceGrants{project_ids:offered}=>{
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
    // and drain its real engine admission before accepting another epoch for this device.
    handle.close();
    pending_poll.take();
    text_stream.take();
    drop(generation);
    background.abort_all();
    while background.join_next().await.is_some(){}
    while calls.join_next().await.is_some(){}
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn inference_manifest_is_additive_and_epoch_local(){
        let mut grants=Grants::new();
        let a="a".repeat(32);let b="b".repeat(32);
        assert!(grants.update(vec![a.clone()]).is_ok());
        assert!(grants.permits(&"a".repeat(32)));assert!(!grants.permits(&"b".repeat(32)));
        let mapping=grants.update(vec![b.clone(),a.clone()]).unwrap();
        assert_eq!(mapping["project_ids"],json!([a.clone(),b.clone()]));
        assert!(grants.update(vec![b]).is_err());assert!(grants.permits(&"a".repeat(32)));
        assert!(grants.update(vec!["/other".into()]).is_err());
        assert!(grants.update(vec![a.clone(),a]).is_err());
    }
}
