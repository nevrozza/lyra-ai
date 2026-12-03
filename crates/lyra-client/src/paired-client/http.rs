//! Loopback-only UI and authenticated Streamable HTTP MCP adapter.
//! The owner UI token is separate from the MCP token, and neither is sent
//! to the compute peer.
use std::{collections::{BTreeMap,BTreeSet}, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use lyra_protocol::{
    client_connection::ClientStatus,
    client_link::{ClientChat, Engine, EngineAction, Handle, Outcome, Request as Rpc},
    client_store::LocalMcp,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{api_catalog, connection, executor, hub, node_access, node_approval, projects, task_queue};
use lyra_protocol::owner_http;

pub(super) struct StateData {
    pub(super) owner: owner_http::Owner,
    pub(super) local_mcp: LocalMcp,
    pub(super) projects: Arc<projects::Live>,
    pub(super) control: connection::Controller,
    pub(super) additional: Vec<connection::Controller>,
    pub(super) queue: Arc<task_queue::Queue>,
    pub(super) chat_archive: Arc<super::chat_archive::Archive>,
    pub(super) api_catalog: Arc<api_catalog::Catalog>,
    pub(super) webui_session: Arc<super::webui_session::Session>,
    pub(super) pairing_lock: tokio::sync::Mutex<()>,
    // Long-running waits must leave room for task status/cancellation.
    pub(super) long_calls: Arc<tokio::sync::Semaphore>,
}

type Shared = Arc<StateData>;
type ApiError = (StatusCode, String);

fn failed(error: impl ToString) -> ApiError { (StatusCode::BAD_REQUEST, error.to_string()) }

mod react_assets {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../frontend/embedded-routes.rs"));
}

fn static_routes() -> Router<Shared> {
    react_assets::routes()
        .route("/", get(|| async { Html(react_assets::CLIENT_HTML) }))
        .route("/viewer", get(|| async { Html(react_assets::CLIENT_HTML) }))
}

pub(super) fn routes(state: Shared) -> Router {
    static_routes()
        .route("/local/status", get(status))
        .route("/local/chat", post(client_chat))
        .route("/local/project-chat",post(project_chat))
        .route("/local/chat-archive",post(chat_archive))
        .route("/local/node-duties", post(set_node_duties))
        .route("/local/worker-grant",post(set_worker_grant))
        .route("/local/project-parallel",post(set_project_parallel))
        .route("/local/client-queue/cancel",post(cancel_client_assignment))
        .route("/local/client-queue/abandon-api",post(abandon_api_assignment))
        .route("/local/api-connections",post(add_api_connection))
        .route("/local/api-connections/probe",post(probe_api_connection))
        .route("/local/api-connections/remove",post(remove_api_connection))
        .route("/local/api-chat",post(api_chat))
        .route("/local/webui-session",post(webui_session_action))
        .route("/local/webui-chat",post(webui_chat))
        .route("/local/api-project-grant",post(set_api_project_grant))
        .route("/local/viewer", get(viewer_status))
        .route("/local/viewer/{node_id}",get(node_viewer_status))
        .route("/local/token", post(token))
        .route("/local/probe", post(probe))
        .route("/local/pair", post(pair))
        .route("/local/compute-slots/{slot}", post(additional_action))
        .route("/local/forget", post(forget))
        .route("/local/endpoint", post(relocate))
        .route("/local/reconnect", post(reconnect))
        .route("/local/engine", post(engine))
        .route("/local/access", post(access))
        .route("/local/projects", post(add_project))
        .route("/local/projects/{id}/disable", post(disable_project))
        .route("/local/project-approvals/{id}", post(project_decision))
        .route("/local/approvals/{id}", post(decide))
        .route("/local/approvals/{id}/stop", post(stop))
        .route("/mcp", post(mcp))
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), local_only))
        .with_state(state)
}

async fn local_only(State(state): State<Shared>, request: Request, next: Next) -> Response {
    match state.owner.check(&request, Some(state.local_mcp.token())) {
        Ok(()) => owner_http::protect(next.run(request).await),
        Err(status) => owner_http::rejection(status),
    }
}

fn ready_handle(state: &StateData) -> Option<Handle> { state.control.ready_handle() }

fn controller(state: &StateData, slot: usize) -> Option<&connection::Controller> {
    if slot == 0 { Some(&state.control) } else { state.additional.get(slot-1) }
}

fn all_controllers(state: &StateData) -> impl Iterator<Item=&connection::Controller> {
    std::iter::once(&state.control).chain(state.additional.iter())
}

fn execution_nodes(state: &StateData) -> Value {
    let gate=node_access::status().is_ok_and(|gate|!gate.blocked);
    let mut nodes=json!([]);
    for (slot,control) in all_controllers(state).enumerate(){
        let before=nodes.as_array().map_or(0,Vec::len);
        let view=control.view.borrow().clone();
        let ready=control.ready_handle().is_some();
        let synced=control.synced.borrow().clone();
        let project_ids=synced.keys().filter(|project|view.node_id.as_deref().is_some_and(|node|state.projects.worker_allowed(project,node))).collect::<Vec<_>>();
        hub::append_additional(&mut nodes,slot,&view,ready,gate&&!project_ids.is_empty());
        if let Some(row)=nodes.as_array_mut().and_then(|rows|rows.get_mut(before)){
            row["project_ids"]=json!(project_ids);
        }
    }
    let (reservations,_)=state.queue.scheduling_snapshot();
    for row in nodes.as_array_mut().into_iter().flatten(){
        let id=row["id"].as_str().unwrap_or_default();
        let reservation=reservations.get(id).cloned().unwrap_or_else(||json!({"queued":0,"reserved":false,"assignment":null}));
        let compute=all_controllers(state).find(|c|c.view.borrow().node_id.as_deref()==Some(id))
            .and_then(|c|c.ready_handle()).and_then(|h|h.compute_status());
        let busy=compute.as_ref().and_then(|s|s["busy"].as_bool());
        row["inference_model_labels"]=compute.as_ref().and_then(|s|s.get("inference_model_labels")).cloned().unwrap_or_else(||json!({}));
        row["schedule"]=reservation;
        row["schedule"]["compute_busy"]=json!(busy);
        row["schedule"]["active_compute_tasks"]=json!(compute.as_ref().and_then(|s|s["active_tasks"].as_u64()));
        row["schedule"]["available_now"]=json!(row["execution_enabled"]==true&&row["schedule"]["reserved"]==false&&row["schedule"]["queued"]==0&&busy==Some(false)&&row["schedule"]["active_compute_tasks"]==0);
    }
    let (projects,_)=state.projects.view();
    let gate=node_access::status().is_ok_and(|gate|!gate.blocked);
    for api in state.api_catalog.view().as_array().into_iter().flatten(){
        let id=api["id"].as_str().unwrap_or_default();
        let project_ids=projects.as_array().into_iter().flatten().filter(|p|p["enabled"]==true&&p["issue"].is_null()&&
            p["api_grants"].as_array().is_some_and(|grants|grants.iter().any(|g|g==id)))
            .filter_map(|p|p["id"].as_str()).collect::<Vec<_>>();
        let ready=api["models"].as_array().is_some_and(|m|!m.is_empty());
        let busy=api["chat_active"]==true||api["assignment_active"]==true||api["probing"]==true;
        let enabled=gate&&ready&&!project_ids.is_empty();
        let mut schedule=reservations.get(id).cloned().unwrap_or_else(||json!({"queued":0,"reserved":false,"assignment":null}));
        schedule["api_busy"]=json!(busy);
        schedule["available_now"]=json!(enabled&&!busy&&schedule["reserved"]==false&&schedule["queued"]==0);
        nodes.as_array_mut().expect("node catalog").push(json!({
            "id":id,"kind":"api","name":api["name"],"protocol":api["protocol"],
            "status":if ready{"ready"}else{"unverified"},"execution_enabled":enabled,
            "inspection_available":true,"providers":[api["protocol"]],"workspace_mode":"guarded_api",
            "models":api["models"],"project_ids":project_ids,"schedule":schedule,
            "parallel":{"ollama_max_tasks":0,"ollama_max_models":0,"rustingstrata_max_tasks":0,"requires_resource_admission":false,"api_max_tasks":1},
            "native_checks":false,"follow_up_supported":false,"context_override_supported":false
        }));
    }
    nodes
}

fn slot_view(slot: usize, control: &connection::Controller) -> Value {
    let view=control.view.borrow().clone();
    json!({"slot":slot,"compute_endpoint":view.endpoint,"node_id":view.node_id,
        "probed_endpoint":view.probed_endpoint,"pairing_busy":view.busy,"failed_cleanup":view.failed_cleanup,
        "credential_error":view.credential_error,"error":view.error,
        "online":control.ready_handle().is_some() && !view.busy && !view.failed_cleanup,
        "compute_status":control.ready_handle().and_then(|h|h.compute_status())})
}

// Keep probe/pair operations serialized across slots. A cancelled HTTP
// request must not release this lock while the owner actor is enrolling.
async fn submit_pairing(state: Shared, slot: usize, action: connection::Action) -> Result<(),ApiError> {
    tokio::spawn(async move {
        let _lock=state.pairing_lock.lock().await;
        let control=controller(&state,slot).ok_or_else(||failed("Unknown compute slot"))?;
        if matches!(&action,connection::Action::Pair{..})
            && all_controllers(&state).any(|c|c.view.borrow().failed_cleanup) {
            return Err(failed("A workspace supervisor failed; inspect local work and restart the client before granting access"));
        }
        if matches!(&action,connection::Action::Pair{..}) {
            let view=control.view.borrow().clone();
            let id=view.probed_node_id.as_deref().ok_or_else(||failed("Check compute address first"))?;
            if all_controllers(&state).enumerate().any(|(index,other)|index!=slot && other.view.borrow().node_id.as_deref()==Some(id)) {
                return Err(failed("This compute identity is already paired in another slot"));
            }
        }
        control.submit(action).await.map_err(failed)
    }).await.map_err(|_|failed("Pairing operation outcome unknown"))?
}

#[derive(Deserialize)]
#[serde(tag="action",rename_all="snake_case",deny_unknown_fields)]
enum SlotAction {
    Probe {endpoint:SocketAddr},
    Pair {endpoint:SocketAddr,code:String},
    Relocate {endpoint:SocketAddr},
    Reconnect,
    Forget,
}

async fn additional_action(State(state): State<Shared>, Path(slot):Path<usize>, Json(input):Json<SlotAction>) -> Result<StatusCode,ApiError> {
    if controller(&state,slot).is_none() { return Err(failed("Unknown compute slot")); }
    let action=match input {
        SlotAction::Probe{endpoint}=>connection::Action::Probe(endpoint),
        SlotAction::Pair{endpoint,code}=>{
            if code.len()>16 { return Err(failed("Invalid pairing code")); }
            connection::Action::Pair{endpoint,code}
        },
        SlotAction::Relocate{endpoint}=>connection::Action::Relocate(endpoint),
        SlotAction::Reconnect=>connection::Action::Reconnect,
        SlotAction::Forget=>connection::Action::Forget,
    };
    submit_pairing(state,slot,action).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn status(State(state): State<Shared>) -> Result<Json<Value>, ApiError> {
    let view = state.control.view.borrow().clone();
    let transport = match &*state.control.status.borrow() {
        ClientStatus::Connecting => "connecting",
        ClientStatus::Authenticated(_) if ready_handle(&state).is_some() => "ready",
        ClientStatus::Authenticated(_) => "syncing",
        ClientStatus::Reconnecting { .. } => "reconnecting",
        ClientStatus::Stopped if view.credential_error => "credential_error",
        ClientStatus::Stopped if view.endpoint.is_none() => "not_paired",
        ClientStatus::Stopped => "stopped",
    };
    let gate = node_access::status();
    let access = gate.as_ref().is_ok_and(|gate| !gate.blocked);
    let access_error = gate.err().map(|_| "Cannot read workspace access state; block access explicitly to repair it.");
    let (approvals, approval_error) = match node_approval::pending() {
        Ok(approvals) => (approvals, None),
        Err(_) => (Vec::new(), Some("Cannot read command approvals; inspect local approval storage.")),
    };
    let (projects, project_approvals) = state.projects.view();
    let handle = ready_handle(&state);
    let compute_status = handle.as_ref().and_then(Handle::compute_status);
    let chat_epoch = handle.as_ref().filter(|_| access && compute_status.as_ref().is_some_and(|value| value["client_chats"] == true)).map(|handle| handle.local_epoch().to_string());
    Ok(Json(json!({
        "transport": transport,
        "compute_status": compute_status,
        "execution_nodes": execution_nodes(&state),
        "compute_slots": state.additional.iter().enumerate().map(|(index,control)|slot_view(index+1,control)).collect::<Vec<_>>(),
        "compute_nodes": all_controllers(&state).enumerate().map(|(slot,control)|slot_view(slot,control)).collect::<Vec<_>>(),
        "chat_epoch": chat_epoch,
        "endpoint": format!("http://{}/mcp", state.owner.host()),
        "compute_endpoint": view.endpoint,
        "probed_endpoint": view.probed_endpoint,
        "pairing_busy": view.busy,
        "failed_cleanup": view.failed_cleanup,
        "credential_error": view.credential_error,
        "access_error": access_error,
        "access": access && view.endpoint.is_some() && !view.credential_error && !view.failed_cleanup,
        "workspace_access":access,
        "projects": projects,
        "client_queue": state.queue.recent(),
        "api_connections": state.api_catalog.view(),
        "webui_session":state.webui_session.view(),
        "project_approvals": project_approvals,
        "synced": if ready_handle(&state).is_some() && access { state.control.synced.borrow().clone() } else { BTreeMap::new() },
        "approvals": approvals,
        "approval_error": approval_error,
        "error": view.error,
    })))
}

#[derive(Deserialize)]
#[serde(tag="action",rename_all="snake_case",deny_unknown_fields)]
enum ApiChat{
    Read{id:String},
    Start{id:String,model:String,prompt:String,request_id:String,#[serde(default)] options:super::api_stream::Options,#[serde(default)] scope:Option<super::api_workspace::Scope>},
    Stop{id:String,request_id:String},
    Clear{id:String},
}
async fn api_chat(State(state):State<Shared>,Json(input):Json<ApiChat>)->Result<Json<Value>,ApiError>{
    let catalog=&state.api_catalog;
    let value=match input{
        ApiChat::Read{id}=>catalog.chat_view(&id),
        ApiChat::Start{id,model,prompt,request_id,options,scope}=>catalog.chat_start(&id,model,prompt,request_id,options,scope,|scope|super::api_workspace::Access::acquire(&state.projects,&state.queue,&id,scope)),
        ApiChat::Stop{id,request_id}=>catalog.chat_stop(&id,&request_id).and_then(|_|catalog.chat_view(&id)),
        ApiChat::Clear{id}=>catalog.chat_clear(&id).and_then(|_|catalog.chat_view(&id)),
    }.map_err(failed)?;
    Ok(Json(value))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiProjectGrant{client_project_id:String,api_id:String,enabled:bool}
async fn set_api_project_grant(State(state):State<Shared>,Json(input):Json<ApiProjectGrant>)->Result<StatusCode,ApiError>{
    if input.enabled&&!state.api_catalog.contains(&input.api_id){return Err(failed("Unknown external API connection"))}
    state.projects.set_api_grant(Some(&input.client_project_id),&input.api_id,input.enabled).map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Deserialize)]
#[serde(tag="action",rename_all="snake_case",deny_unknown_fields)]
enum WebuiAction{Start{origin:String},Cancel,Probe,Revoke,Forget,Diagnose{model:String,mode:super::webui_session::ProbeMode},StopDiagnostic}
#[derive(Deserialize)]
#[serde(tag="action",rename_all="snake_case",deny_unknown_fields)]
enum WebuiChat{Read,Start{model:String,prompt:String,request_id:String},Stop{request_id:String},Clear}
async fn webui_chat(State(state):State<Shared>,Json(input):Json<WebuiChat>)->Result<Json<Value>,ApiError>{
    let session=&state.webui_session;
    let result=match input{
        WebuiChat::Read=>Ok(session.chat_view()),
        WebuiChat::Start{model,prompt,request_id}=>session.chat_start(model,prompt,request_id),
        WebuiChat::Stop{request_id}=>session.chat_stop(&request_id).map(|_|session.chat_view()),
        WebuiChat::Clear=>session.chat_clear().map(|_|session.chat_view()),
    };
    result.map(Json).map_err(failed)
}
async fn webui_session_action(State(state):State<Shared>,Json(input):Json<WebuiAction>)->Result<StatusCode,ApiError>{
    match input{
        WebuiAction::Start{origin}=>state.webui_session.start(&origin),
        WebuiAction::Cancel=>state.webui_session.cancel(),
        WebuiAction::Probe=>state.webui_session.clone().probe(false).await,
        WebuiAction::Revoke=>state.webui_session.clone().probe(true).await,
        WebuiAction::Forget=>state.webui_session.forget(),
        WebuiAction::Diagnose{model,mode}=>state.webui_session.diagnose(model,mode),
        WebuiAction::StopDiagnostic=>state.webui_session.stop_diagnostic(),
    }.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn add_api_connection(State(state):State<Shared>,Json(input):Json<api_catalog::Add>)->Result<StatusCode,ApiError>{
    state.api_catalog.add(input).map_err(failed)?;Ok(StatusCode::NO_CONTENT)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiConnectionId{id:String}
async fn remove_api_connection(State(state):State<Shared>,Json(input):Json<ApiConnectionId>)->Result<StatusCode,ApiError>{
    state.api_catalog.remove(&input.id).map_err(failed)?;
    state.projects.set_api_grant(None,&input.id,false).map_err(failed)?;Ok(StatusCode::NO_CONTENT)
}
async fn probe_api_connection(State(state):State<Shared>,Json(input):Json<ApiConnectionId>)->Result<StatusCode,ApiError>{
    state.api_catalog.clone().probe(input.id).await.map_err(failed)?;Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair { endpoint: SocketAddr, code: String }

async fn probe(State(state): State<Shared>, Json(input): Json<Relocate>) -> Result<StatusCode, ApiError> {
    submit_pairing(state,0,connection::Action::Probe(input.endpoint)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pair(State(state): State<Shared>, Json(input): Json<Pair>) -> Result<StatusCode, ApiError> {
    if input.code.len() > 16 { return Err(failed("Invalid pairing code")); }
    submit_pairing(state,0,connection::Action::Pair { endpoint: input.endpoint, code: input.code }).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Relocate { endpoint: SocketAddr }

async fn relocate(State(state): State<Shared>, Json(input): Json<Relocate>) -> Result<StatusCode, ApiError> {
    state.control.submit(connection::Action::Relocate(input.endpoint)).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reconnect(State(state): State<Shared>) -> Result<StatusCode, ApiError> {
    state.control.submit(connection::Action::Reconnect).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn forget(State(state): State<Shared>) -> Result<StatusCode, ApiError> {
    submit_pairing(state,0,connection::Action::Forget).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineRequest { engine: Engine, action: EngineAction, #[serde(default)] node_id:Option<String> }

async fn engine(State(state): State<Shared>, Json(input): Json<EngineRequest>) -> Result<Json<Value>, ApiError> {
    let handle = match input.node_id.as_deref(){
        Some(id)=>all_controllers(&state).find(|control|{
            let view=control.view.borrow();
            view.node_id.as_deref()==Some(id)&&!view.busy&&!view.failed_cleanup
        }).and_then(|control|control.ready_handle()),
        None=>ready_handle(&state), // old owner clients
    }.ok_or((StatusCode::SERVICE_UNAVAILABLE,"Selected Compute node is not ready".into()))?;
    // Only the owner UI can submit this request, not the MCP bearer.
    // Once submitted, a cancelled browser request must not cancel the
    // RPC waiter and thereby close the whole connection epoch.
    let result = tokio::spawn(async move {
        handle.call(Rpc::EngineControl { engine: input.engine, action: input.action }, Duration::from_secs(60)).await
    }).await.map_err(|_| (StatusCode::BAD_GATEWAY, "Engine operation outcome unknown".into()))?;
    match result {
        Ok(Outcome::Ok(value)) => Ok(Json(value)),
        Ok(Outcome::Error(message)) => Err((StatusCode::CONFLICT, message)),
        Err(error) => Err((rpc_status(&error), error.to_string())),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerGrant {client_project_id:String,node_id:String,enabled:bool}

async fn set_worker_grant(State(state):State<Shared>,Json(input):Json<WorkerGrant>)->Result<StatusCode,ApiError>{
    let _lock=state.pairing_lock.lock().await;
    if input.enabled&&!all_controllers(&state).any(|c|{let v=c.view.borrow();!v.busy&&!v.failed_cleanup&&v.node_id.as_deref()==Some(input.node_id.as_str())}){
        return Err(failed("Select a paired Compute node"))
    }
    state.projects.set_worker_grant(Some(&input.client_project_id),&input.node_id,input.enabled).map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectParallel {client_project_id:String,enabled:bool}
async fn set_project_parallel(State(state):State<Shared>,Json(input):Json<ProjectParallel>)->Result<StatusCode,ApiError>{
    if state.projects.parallel_allowed(&input.client_project_id)==input.enabled{
        state.projects.check_approved(&input.client_project_id).map_err(failed)?;
        return Ok(StatusCode::NO_CONTENT)
    }
    state.queue.change_project_policy(&input.client_project_id,||state.projects.set_parallel(&input.client_project_id,input.enabled)).map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeDutiesInput { client_project_id: String, node_id: String, duties: String }

async fn set_node_duties(State(state): State<Shared>, Json(input): Json<NodeDutiesInput>) -> Result<Json<Value>, ApiError> {
    if !all_controllers(&state).any(|control| {let view=control.view.borrow(); !view.busy && view.node_id.as_deref()==Some(input.node_id.as_str())}) {
        return Err((StatusCode::CONFLICT,"Execution node changed; refresh the client".into()));
    }
    let duties = state.projects.set_node_duties(&input.client_project_id,&input.node_id,&input.duties).map_err(failed)?;
    Ok(Json(json!({"duties":duties})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatInput { epoch: String, action: ClientChat }

#[derive(Deserialize)]
#[serde(tag="action",rename_all="snake_case",deny_unknown_fields)]
enum ProjectChatAction{
    Read{project_id:String,chat_id:Option<String>},
    Create{project_id:String,chat_id:String,name:String},
    Send{input:task_queue::ChatSend},
}
fn chat_target(state:&StateData,input:&task_queue::ChatSend)->Result<(),String>{
    if !node_access::status().is_ok_and(|gate|!gate.blocked){return Err("Project execution is paused".into())}
    state.projects.check_approved(&input.project_id).map_err(|e|e.to_string())?;
    if task_queue::api_node(&input.node_id){
        state.projects.api_access(&input.project_id,&input.node_id).map_err(|e|e.to_string())?;
        if !state.api_catalog.accepts_model(&input.node_id,&input.model){return Err("Discover the exact API model first".into())}
        return Ok(())
    }
    let control=all_controllers(state).find(|c|c.view.borrow().node_id.as_deref()==Some(input.node_id.as_str()))
        .ok_or("Unknown Compute node")?;
    let remote=control.synced.borrow().get(&input.project_id).copied().ok_or("Project is not synchronized to the selected node")?;
    let handle=queue_handle(state,&input.node_id,&input.project_id,remote).ok_or("Selected node is not ready or authorized")?;
    let status=handle.compute_status().ok_or("No fresh model catalog")?;
    let (catalog,model)=if let Some(name)=input.model.strip_prefix("rustingstrata::"){(&status["rustingstrata"]["catalog"]["names"],name)}
        else{(&status["ollama"]["catalog"]["names"],input.model.as_str())};
    if !catalog.as_array().is_some_and(|names|names.iter().any(|name|name.as_str()==Some(model)||name.as_str()==Some(input.model.as_str()))){
        return Err("Select an exact advertised model on this node".into())
    }
    Ok(())
}
async fn project_chat(State(state):State<Shared>,Json(action):Json<ProjectChatAction>)->Result<Json<Value>,ApiError>{
    // Read/create are local owner operations, independent of all node links,
    // the workspace gate and the existence of the project's current disk.
    let project=match &action{
        ProjectChatAction::Read{project_id,..}|ProjectChatAction::Create{project_id,..}=>project_id,
        ProjectChatAction::Send{input}=>&input.project_id,
    };
    let (local,_)=state.projects.view();
    if !local.as_array().into_iter().flatten().any(|p|p["id"].as_str()==Some(project.as_str())){
        return Err((StatusCode::NOT_FOUND,"Unknown local project".into()))
    }
    let result=match action{
        ProjectChatAction::Read{project_id,chat_id}=>state.queue.read_chat(&project_id,chat_id.as_deref()),
        ProjectChatAction::Create{project_id,chat_id,name}=>state.queue.create_chat(&project_id,&chat_id,&name),
        ProjectChatAction::Send{input}=>{
            // Never take a catalog/registry lock while holding the queue.
            // A queued task is reauthorized at dispatch by the same scheduler.
            let authorized=chat_target(&state,&input);
            state.queue.send_chat(input,authorized)
        }
    };
    result.map(Json).map_err(failed)
}
#[derive(Deserialize)]
#[serde(tag="action",rename_all="snake_case",deny_unknown_fields)]
enum ArchiveAction{
    List{project_id:String},
    Read{project_id:String,archive_id:String},
    Catalog{project_id:String,node_id:String},
    Import{project_id:String,node_id:String,remote_project_id:String,session_id:String},
}
async fn archive_remote(state:&StateData,project:&str,node:&str,session:Option<(u64,u64)>)->Result<(u64,Value),ApiError>{
    let control=all_controllers(state).find(|c|c.view.borrow().node_id.as_deref()==Some(node)).ok_or_else(||failed("Unknown Compute identity"))?;
    let remote=control.synced.borrow().get(project).copied().ok_or_else(||failed("Project is not synchronized to this node"))?;
    if session.is_some_and(|(p,_)|p!=remote){return Err(failed("Source project mapping changed; refresh the archive catalog"))}
    let handle=queue_handle(state,node,project,remote).ok_or_else(||failed("Source node is not ready or authorized"))?;
    let admission=node_access::Admission::capture_optional().map_err(failed)?.ok_or_else(||failed("Project execution is paused"))?;
    if !handle.compute_status().is_some_and(|s|s["client_chats"]==true){return Err(failed("Update Compute to access saved chats"))}
    let epoch=handle.local_epoch();
    let action=match session{Some((p,s))=>ClientChat::Read{project_id:Some(p),session_id:Some(s)},None=>ClientChat::Read{project_id:None,session_id:None}};
    // The old protocol already supports read-only history. No new host
    // mutation, task creation or replay is needed for importing it.
    let result=tokio::spawn(async move{handle.call(Rpc::ClientChat{action},Duration::from_secs(60)).await})
        .await.map_err(|_|failed("Source history request failed"))?.map_err(failed)?;
    admission.check().map_err(failed)?;
    if queue_handle(state,node,project,remote).is_none_or(|h|h.local_epoch()!=epoch){return Err(failed("Source connection or grant changed; refresh before importing"))}
    let Outcome::Ok(value)=result else{return Err(failed("Source history request rejected"))};
    if value["status"].as_u64()!=Some(200){return Err(failed(value["error"].as_str().unwrap_or("Source history unavailable")))}
    Ok((remote,value["data"].clone()))
}
async fn chat_archive(State(state):State<Shared>,Json(action):Json<ArchiveAction>)->Result<Json<Value>,ApiError>{
    let project=match &action{
        ArchiveAction::List{project_id}|ArchiveAction::Read{project_id,..}|ArchiveAction::Catalog{project_id,..}|ArchiveAction::Import{project_id,..}=>project_id,
    };
    let (local,_)=state.projects.view();
    if !local.as_array().into_iter().flatten().any(|p|p["id"].as_str()==Some(project.as_str())){return Err(failed("Unknown local project"))}
    let result=match action{
        ArchiveAction::List{project_id}=>state.chat_archive.list(&project_id).map_err(failed)?,
        ArchiveAction::Read{project_id,archive_id}=>state.chat_archive.read(&project_id,&archive_id).map_err(failed)?,
        ArchiveAction::Catalog{project_id,node_id}=>{
            let (remote,data)=archive_remote(&state,&project_id,&node_id,None).await?;
            let sessions=data["projects"].as_array().and_then(|rows|rows.iter().find(|p|p["id"].as_u64()==Some(remote))).and_then(|p|p["sessions"].as_array()).ok_or_else(||failed("Invalid source catalog"))?;
            let rows=sessions.iter().filter_map(|s|Some(json!({"session_id":s["id"].as_u64()?.to_string(),"name":s["name"].as_str()?,"mode":s["mode"],"archived":s["archived"]==true,"job_status":s["job"]["status"]}))).collect::<Vec<_>>();
            json!({"remote_project_id":remote.to_string(),"sessions":rows})
        }
        ArchiveAction::Import{project_id,node_id,remote_project_id,session_id}=>{
            let p=remote_project_id.parse::<u64>().ok().filter(|n|*n!=0).ok_or_else(||failed("Invalid source project ID"))?;
            let s=session_id.parse::<u64>().ok().filter(|n|*n!=0).ok_or_else(||failed("Invalid source session ID"))?;
            let (_,data)=archive_remote(&state,&project_id,&node_id,Some((p,s))).await?;
            let source=super::chat_archive::Source{project:project_id,node:node_id,remote_project:p,session:s};
            let (session,history)=super::chat_archive::extract(&source,&data).map_err(failed)?;
            let archive=state.chat_archive.clone();
            tokio::task::spawn_blocking(move||archive.import(source,session,history)).await.map_err(|_|failed("Archive persistence outcome unknown; inspect local archive"))?.map_err(failed)?
        }
    };
    Ok(Json(result))
}
async fn client_chat(State(state): State<Shared>, Json(input): Json<ChatInput>) -> Result<Json<Value>, ApiError> {
    let handle = ready_handle(&state).ok_or((StatusCode::SERVICE_UNAVAILABLE, "Compute PC is not ready".into()))?;
    if input.epoch != handle.local_epoch().to_string() {
        return Err((StatusCode::CONFLICT, "Connection changed; refresh without replaying the action".into()));
    }
    if !node_access::status().is_ok_and(|gate| !gate.blocked) {
        return Err((StatusCode::FORBIDDEN, "Workspace access disabled".into()));
    }
    if !handle.compute_status().is_some_and(|value| value["client_chats"] == true) {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "Update Lyra Compute to use client chats".into()));
    }
    if matches!(&input.action, ClientChat::SetNodeDuties { .. }) {
        return Err((StatusCode::CONFLICT, "Node duties are now owned by Lyra Client; refresh the UI".into()));
    }
    if !input.action.valid() {
        return Err((StatusCode::BAD_REQUEST, "Invalid chat action".into()));
    }
    let reading = matches!(&input.action, ClientChat::Read { .. });
    let long = matches!(&input.action, ClientChat::Send { .. });
    let permit = if long {
        Some(state.long_calls.clone().try_acquire_owned().map_err(|_| (StatusCode::TOO_MANY_REQUESTS, "Too many active tasks".into()))?)
    } else { None };
    // Never cancel an admitted link waiter when the browser changes view.
    let result = tokio::spawn(async move {
        let _permit = permit;
        handle.call(Rpc::ClientChat { action: input.action }, Duration::from_secs(if long { 3600 } else { 60 })).await
    }).await.map_err(|_| (StatusCode::BAD_GATEWAY, "Chat operation outcome unknown".into()))?;
    match result {
        Ok(Outcome::Ok(value)) => {
            if ready_handle(&state).is_none_or(|current| current.local_epoch().to_string() != input.epoch)
                || !node_access::status().is_ok_and(|gate| !gate.blocked) {
                return Err((StatusCode::CONFLICT, "Connection or workspace access changed".into()));
            }
            let status = value["status"].as_u64().and_then(|n| u16::try_from(n).ok()).and_then(|n| StatusCode::from_u16(n).ok())
                .ok_or((StatusCode::BAD_GATEWAY, "Invalid chat response".into()))?;
            if !status.is_success() {
                return Err((status, value["error"].as_str().unwrap_or("Chat request rejected").to_owned()));
            }
            let mut data = value["data"].clone();
            if reading {
                let view = state.control.view.borrow().clone();
                let synced = state.control.synced.borrow().clone();
                if view.busy { return Err((StatusCode::CONFLICT,"Connection changed".into())); }
                if let Some(node) = view.node_id.as_deref() {
                    hub::import_legacy(&state.projects,node,&synced,&data).map_err(failed)?;
                }
                let (local,_) = state.projects.view();
                let nodes = execution_nodes(&state);
                let catalog = hub::catalog(&local,&nodes,&synced,Some(&data));
                // Only synchronized rows with actual host chats enter the
                // legacy chat screen; offline projects are in the local list.
                data["projects"] = json!(catalog["projects"].as_array().into_iter().flatten().filter(|p| p["id"].is_u64()).collect::<Vec<_>>());
                data["execution_nodes"] = nodes;
            }
            Ok(Json(data))
        }
        Ok(Outcome::Error(message)) => Err((StatusCode::BAD_GATEWAY, message)),
        Err(error) => Err((rpc_status(&error), error.to_string())),
    }
}

async fn viewer_status(State(state): State<Shared>) -> Result<Json<Value>, ApiError> {
    viewer_snapshot(ready_handle(&state))
}
async fn node_viewer_status(State(state):State<Shared>,Path(node_id):Path<String>)->Result<Json<Value>,ApiError>{
    let handle=all_controllers(&state).find(|control|{
        let view=control.view.borrow();
        view.node_id.as_deref()==Some(node_id.as_str())&&!view.busy&&!view.failed_cleanup
    }).and_then(|control|control.ready_handle());
    viewer_snapshot(handle)
}
fn viewer_snapshot(handle:Option<Handle>)->Result<Json<Value>,ApiError>{
    let handle=handle.ok_or((StatusCode::SERVICE_UNAVAILABLE,"Selected Compute node is not connected".into()))?;
    let status = handle.compute_status().ok_or((StatusCode::SERVICE_UNAVAILABLE, "No fresh compute status".into()))?;
    if status["viewer_enabled"].as_bool() != Some(true) {
        return Err((StatusCode::FORBIDDEN, "Network dashboard disabled on the PC".into()));
    }
    if *handle.closed().borrow() {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "Compute PC disconnected".into()));
    }
    Ok(Json(json!({
        "hardware": status["hardware"], "busy": status["busy"], "active_tasks": status["active_tasks"],
        "inference_model_labels": status["inference_model_labels"],
        "ollama_models": status["ollama"]["catalog"]["names"],
        "rustingstrata_cached_models": status["rustingstrata"]["catalog"]["names"],
        "client_projects": status["viewer_projects"]
    })))
}

async fn token(State(state): State<Shared>) -> Json<Value> {
    Json(json!({"token": state.local_mcp.token().expose()}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Access { enabled: bool }

async fn access(State(state): State<Shared>, Json(input): Json<Access>) -> Result<StatusCode, ApiError> {
    let _lock=state.pairing_lock.lock().await;
    if input.enabled&&all_controllers(&state).any(|c|c.view.borrow().failed_cleanup){
        return Err(failed("Inspect workspace cleanup and restart Client before resuming execution"))
    }
    let result=node_access::set_blocked(!input.enabled);
    // The global gate is not owned by a Compute slot. Reconnect every link
    // to publish the correct manifest; even failed persistence is uncertain.
    for control in all_controllers(&state){
        if let Some(handle)=control.handle(){handle.close();}
    }
    result.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddProject {
    root: PathBuf,
    name: Option<String>,
    #[serde(default)]
    native_checks: bool,
}

async fn add_project(State(state): State<Shared>, Json(input): Json<AddProject>) -> Result<Json<Value>, ApiError> {
    let id = state.projects.add(&input.root, input.name, input.native_checks).map_err(failed)?;
    Ok(Json(json!({"client_id":id})))
}

async fn disable_project(State(state): State<Shared>, Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    state.projects.disable(&id).map_err(failed)?;
    if let Some(handle) = state.control.handle() { handle.close(); }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectDecision { allow: bool }

async fn project_decision(State(state): State<Shared>, Path(id): Path<String>, Json(input): Json<ProjectDecision>) -> Result<StatusCode, ApiError> {
    state.projects.decide(&id, input.allow).map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn decide(Path(id): Path<String>, Json(input): Json<node_approval::Decision>) -> Result<StatusCode, ApiError> {
    node_approval::decide(&id, input).map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn stop(Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    node_approval::stop(&id).map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

fn rpc_status(error: &std::io::Error) -> StatusCode {
    if error.kind() == std::io::ErrorKind::WouldBlock {
        StatusCode::TOO_MANY_REQUESTS
    } else { StatusCode::SERVICE_UNAVAILABLE }
}

fn rpc_failure(error: std::io::Error) -> Response {
    (rpc_status(&error), error.to_string()).into_response()
}

async fn mcp(State(state): State<Shared>, headers: HeaderMap, Json(mut message): Json<Value>) -> Response {
    if headers.get("mcp-protocol-version").is_some_and(|value| {
        !value.to_str().is_ok_and(lyra_protocol::mcp::version_supported)
    }) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    // The existing dispatcher ignores valid notifications. Handle them
    // locally rather than consuming a remote slot or failing initialization
    // solely because the computer is momentarily offline.
    if message["jsonrpc"] != "2.0" || !message["method"].is_string()
        || message.get("id").is_some_and(|id| !id.is_string() && !id.is_number()) {
        return Json(json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid request"}})).into_response();
    }
    if message.get("id").is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    // Serve the same embedded guide as resources/read even offline. The
    // guide describes the local tool schema; no remote inference needed.
    if message["method"] == "tools/call" && message["params"]["name"] == "get_orchestrator_skill" {
        return Json(lyra_protocol::mcp::guide_reply(&message)).into_response();
    }
    // Never forward local authority operations to the compute peer.
    if message["method"] == "tools/call" && message["params"]["name"] == "register_project" {
        return register_project(&state, &message);
    }
    if message["method"] == "tools/call" && message["params"]["name"] == "list_execution_nodes" {
        return tool_reply(&message["id"],Ok(json!({"execution_nodes":execution_nodes(&state)})));
    }
    if message["method"] == "tools/call" && matches!(message["params"]["name"].as_str(),Some("enqueue_client_tasks"|"get_client_tasks"|"await_client_tasks"|"cancel_client_task"|"reconcile_client_task")) {
        return client_queue_call(&state,&message).await;
    }
    if message["method"] == "tools/call" && message["params"]["name"] == "list_projects" {
        return list_client_projects(&state,&message).await;
    }
    // Codex can discover this local MCP even if the PC has not started yet.
    // The advertised compute-only schema is shared with the host; actual
    // calls still require a ready epoch and server-side authorization.
    if let Some(mut reply) = lyra_protocol::mcp::metadata(&message, true, || {
        let mut instructions = lyra_protocol::mcp::compute_instructions(
            "CLIENT_HUB: this client owns project registration, node identity and duties. list_execution_nodes and list_projects work offline. Use inspect(node_id) for each adapter's capabilities. API inspect returns its exact discovered catalog and limitations; no GPU or Auto evidence.");
        instructions= instructions.replace("external or parallel steps","external or parallel steps within a single Compute host call");
        instructions.push_str("\nThe orchestrator owns cross-node scheduling: inspect project policy, live node schedule and model evidence; explicitly assign independent branches to distinct eligible nodes and submit one Client graph with parallel:true and real after dependencies. A ready connection is not necessarily idle. Client enforces admission, FIFO and file safety; it never chooses a substitute model or node.\nPaired workflow: register_project is the current Codex project directory. Use register_project with create:true to create a missing project directory without a separate approval (existing parent required). Existing unregistered folders require owner approval. Registering a folder does not authorize any node, including the first Compute. The owner must grant each intended node explicitly. For new client graphs use the stable client_project_id and project_ids on execution_nodes. For existing task inspection, await, cancellation or retry use node_id and client_project_id together to reach the original authorized node; numeric project_id alone retains primary-PC compatibility. Do not retry denied or unavailable access without owner authorization. Read the local orchestrator guide for the exact workflow.");
        instructions
    }) {
        if message["method"] == "tools/list" {
            if let Some(tools) = reply["result"]["tools"].as_array_mut() {
                if let Some(inspect) = tools.iter_mut().find(|tool| tool["name"] == "inspect") {
                    inspect["description"] = json!("Inspect one execution node's own model catalog, Auto/routing evidence, context, benchmarks, hardware and concurrency. Select node_id from list_execution_nodes. No routing preferences are centralized or changed.");
                    inspect["inputSchema"]["properties"]["node_id"] = json!({"type":"string","description":"Exact client execution node ID. Omit only to inspect the primary Compute adapter; use explicit IDs for other PCs."});
                }
                for tool in tools.iter_mut(){hub::advertise_task_scope(tool);}
                tools.extend(queue_tools());
                tools.push(registration_tool());
                tools.push(json!({"name":"list_execution_nodes","description":"List client-owned execution nodes and their current availability, independent of any compute connection. Only ready nodes with execution_enabled:true can run work; inspection_available indicates a live inspect connection even when project access is disabled. Check project_ids for synchronized project grants and schedule for durable reservations, queued counts and last observed Compute busy state. available_now is a snapshot, not a guarantee. Ungranted PCs and external APIs are inspection-only. API targets have separate explicit project data grants, exact models and one active request; no native commands.","inputSchema":{"type":"object","properties":{},"additionalProperties":false},"annotations":{"readOnlyHint":true}}));
            }
        }
        return Json(reply).into_response();
    }
    if message["method"]=="tools/call"&&message["params"]["name"]=="inspect"{
        if let Some(node)=message["params"]["arguments"]["node_id"].as_str().filter(|id|task_queue::api_node(id)){
            let nodes=execution_nodes(&state);
            let row=nodes.as_array().into_iter().flatten().find(|row|row["id"]==node);
            return tool_reply(&message["id"],row.cloned().ok_or_else(||"Unknown API connection".into()));
        }
    }
    // Existing task recovery may address the original node explicitly.
    // New graph submissions still use the Client queue, and unscoped legacy
    // calls retain their primary-PC behavior.
    let scope=match hub::task_scope(&message){
        Ok(scope)=>scope,Err(error)=>return tool_reply(&message["id"],Err(error)),
    };
    let selected = if let Some((node,_))=&scope{
        all_controllers(&state).find(|control|control.view.borrow().node_id.as_deref()==Some(node.as_str()))
    }else if message["method"] == "tools/call" && message["params"]["name"] == "inspect" {
        if let Some(id) = message["params"]["arguments"].get("node_id") {
            all_controllers(&state).find(|control| control.view.borrow().node_id.as_deref()==id.as_str() && id.is_string())
        } else { Some(&state.control) }
    } else { Some(&state.control) };
    let Some(selected)=selected else { return tool_reply(&message["id"],Err("Unknown execution node; refresh list_execution_nodes".into())); };
    let view = selected.view.borrow().clone();
    let (handle,receipt_scope)=if let Some((node,project))=scope{
        let remote=match hub::map_task_scope(&mut message,&project,&selected.synced.borrow()){
            Ok(remote)=>remote,Err(error)=>return tool_reply(&message["id"],Err(error)),
        };
        let Some(handle)=queue_handle(&state,&node,&project,remote) else{
            return tool_reply(&message["id"],Err("Original node or project authorization unavailable; refresh execution_nodes".into()));
        };
        let epoch=handle.local_epoch();
        (handle,Some((node,project,remote,epoch)))
    }else{
        let Some(handle)=selected.ready_handle().filter(|_|!view.busy&&!view.failed_cleanup&&view.node_id.is_some()) else{
            return (StatusCode::SERVICE_UNAVAILABLE,"Compute PC is not ready").into_response();
        };
        (handle,None)
    };
    if let Err(error) = hub::route_compute(&mut message,view.node_id.as_deref()) {
        return tool_reply(&message["id"],Err(error));
    }
    let long = message["method"] == "tools/call" && match message["params"]["name"].as_str() {
        Some("run_pi" | "enqueue_and_wait" | "await_project_tasks") => true,
        Some("get_project_tasks") => message["params"]["arguments"]["wait_seconds"].as_u64().unwrap_or(0) > 0,
        _ => false,
    };
    let permit = if long {
        match state.long_calls.clone().try_acquire_owned() {
            Ok(permit) => Some(permit),
            Err(_) => return (StatusCode::TOO_MANY_REQUESTS,
                "Two long-running MCP calls already active; use status or cancel before starting another").into_response(),
        }
    } else { None };
    // An HTTP caller disappearing must not drop a submitted link waiter.
    // Keep draining its reply, with the original bounded deadline; explicit
    // task cancellation remains a separate MCP tool. Never replay a call.
    let result = tokio::spawn(async move {
        let _permit = permit;
        handle.call(Rpc::Mcp { message }, Duration::from_secs(3600)).await
    }).await;
    if let Some((node,project,remote,epoch))=receipt_scope{
        if queue_handle(&state,&node,&project,remote).is_none_or(|current|current.local_epoch()!=epoch){
            return (StatusCode::CONFLICT,"Original node connection or authorization changed; inspect the original task before any further mutation").into_response();
        }
    }
    match result {
        Err(_) => (StatusCode::BAD_GATEWAY, "Compute request outcome unknown").into_response(),
        Ok(Ok(Outcome::Ok(Value::Null))) => StatusCode::ACCEPTED.into_response(),
        Ok(Ok(Outcome::Ok(value))) => Json(value).into_response(),
        Ok(Ok(Outcome::Error(_))) => (StatusCode::BAD_GATEWAY, "Compute request rejected").into_response(),
        Ok(Err(error)) => rpc_failure(error),
    }
}

async fn abandon_api_assignment(State(state):State<Shared>,Json(input):Json<QueueTask>)->Result<StatusCode,ApiError>{
    // Snapshot outside the queue lock: catalog/chat admission can lock the
    // queue while holding its own state lock.
    let active=state.api_catalog.view().as_array().into_iter().flatten().filter(|row|row["assignment_active"]==true)
        .filter_map(|row|row["id"].as_str().map(str::to_owned)).collect::<BTreeSet<_>>();
    state.queue.abandon_api(&input.task_id,|node|!active.contains(node)).map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn cancel_client_assignment(State(state):State<Shared>,Json(input):Json<QueueTask>)->Result<StatusCode,ApiError>{
    state.queue.cancel(&input.task_id).map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

fn queue_tools()->Vec<Value>{
    let string=json!({"type":"string"});
    let scope=json!({"type":"object","properties":{"client_project_id":string,"batch_id":string},"required":["client_project_id","batch_id"],"additionalProperties":false});
    let mut wait=scope.clone();wait["properties"]["timeout_seconds"]=json!({"type":"integer","minimum":1,"maximum":3300});
    let single=json!({"type":"object","properties":{"task_id":string},"required":["task_id"],"additionalProperties":false});
    vec![
        json!({"name":"enqueue_client_tasks","description":"Persist a client-owned graph (1–16 tasks). Use stable client_project_id and batch_id. Each task requires an explicit execution-enabled node ID and model; after references earlier keys. The orchestrator chooses nodes, models, independent branches and after dependencies; the Client dispatches ready assignments and preserves their IDs. Submit independent branches together rather than awaiting each one separately. Repeating the identical graph is idempotent. Authorized Compute and API nodes can execute independently, one assignment per node. API targets require an exact discovered model ID and explicit external-data grant; no native checks, context_tokens or automatic follow_up. Express review/fix as explicit dependent assignments. Set parallel:true only when the project owner allows it (parallel_allowed in list_projects) and same-project work has disjoint intended changes and agreed interfaces. Unknown or paused work stops new assignments for the project; default false retains serial project execution. Use only a node listing this client_project_id in project_ids.","inputSchema":{"type":"object","properties":{"client_project_id":string,"batch_id":string,"parallel":{"type":"boolean","default":false,"description":"Opt in to independent same-project assignments across nodes. All overlapping graphs must opt in."},"tasks":{"type":"array","minItems":1,"maxItems":16,"items":{"type":"object","properties":{"key":string,"node_id":string,"name":string,"model":string,"prompt":string,"after":{"type":"array","items":string},"model_reason":string,"context_tokens":{"type":"integer","minimum":1},"role":{"enum":["implement","fix","review"]},"follow_up":{"type":"object"}},"required":["key","node_id","name","model","prompt"],"additionalProperties":false}}},"required":["client_project_id","batch_id","tasks"],"additionalProperties":false}}),
        json!({"name":"get_client_tasks","description":"Read client graph state and bounded remote handoffs, including offline.","inputSchema":scope,"annotations":{"readOnlyHint":true}}),
        json!({"name":"await_client_tasks","description":"Wait for client graph completion, actionable attention, or timeout. Never replays work.","inputSchema":wait,"annotations":{"readOnlyHint":true}}),
        json!({"name":"cancel_client_task","description":"Cancel an undispatched client task. For running work use the original remote task ID and inspect its outcome.","inputSchema":single}),
        json!({"name":"reconcile_client_task","description":"Read the known original Compute task outcome on the same node after interruption/attention; never resubmit. An uncertain API assignment has no remote recovery receipt: owner must inspect files and abandon it in Client.","inputSchema":single}),
    ]
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueScope {client_project_id:String,batch_id:String,timeout_seconds:Option<u64>}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueTask {task_id:String}
fn queue_done(rows:&Value)->bool{
    rows.as_array().is_none_or(|b|b.is_empty()||b.iter().any(|batch|{
        let tasks=batch["tasks"].as_array().expect("queue task list");
        tasks.iter().any(|t|matches!(t["status"].as_str(),Some("attention"|"unknown"|"failed"|"cancelled"|"blocked")))||tasks.iter().all(|t|t["status"]=="completed")
    }))
}

async fn client_queue_call(state:&Shared,message:&Value)->Response{
    let args=message["params"]["arguments"].clone();
    let result:Result<Value,String>=async{
        match message["params"]["name"].as_str().unwrap_or("") {
            "enqueue_client_tasks"=>{
                let input:task_queue::BatchInput=serde_json::from_value(args).map_err(|e|e.to_string())?;
                let (local,_)=state.projects.view();
                if !local.as_array().into_iter().flatten().any(|p|p["id"]==input.client_project_id&&p["enabled"]==true&&p["issue"].is_null()){return Err("Register and approve the local project first".into())}
                if input.tasks.iter().any(|t|if task_queue::api_node(&t.node_id){
                    state.projects.api_access(&input.client_project_id,&t.node_id).is_err()||!state.api_catalog.accepts_model(&t.node_id,&t.model)
                }else{!all_controllers(state).any(|control|{
                    let v=control.view.borrow();
                    !v.busy&&!v.failed_cleanup&&v.node_id.as_deref()==Some(t.node_id.as_str())&&
                    state.projects.worker_allowed(&input.client_project_id,&t.node_id)
                })}){
                    return Err("Each assignment must select an authorized node; API models must be exact discovered IDs".into())
                }
                state.queue.enqueue_allowed(input,|id|state.projects.parallel_allowed(id)).map_err(|e|e.to_string())
            },
            "get_client_tasks"|"await_client_tasks"=>{
                let scope:QueueScope=serde_json::from_value(args).map_err(|e|e.to_string())?;
                let seconds=scope.timeout_seconds.unwrap_or(3300);
                if !(1..=3300).contains(&seconds){return Err("Invalid wait timeout".into())}
                let mut updates=state.queue.subscribe();
                let deadline=tokio::time::Instant::now()+Duration::from_secs(seconds);
                loop{
                    let _=*updates.borrow_and_update();
                    let rows=state.queue.snapshot(Some(&scope.client_project_id),Some(&scope.batch_id),true);
                    if rows.as_array().is_none_or(Vec::is_empty){return Err("Unknown client batch".into())}
                    if message["params"]["name"]=="get_client_tasks"||queue_done(&rows)||tokio::time::Instant::now()>=deadline{return Ok(rows)}
                    if tokio::time::timeout_at(deadline,updates.changed()).await.is_err(){return Ok(state.queue.snapshot(Some(&scope.client_project_id),Some(&scope.batch_id),true))}
                }
            },
            "cancel_client_task"=>{
                let input:QueueTask=serde_json::from_value(args).map_err(|e|e.to_string())?;
                state.queue.cancel(&input.task_id).map_err(|e|e.to_string())?;Ok(json!({"status":"cancelled"}))
            },
            "reconcile_client_task"=>{
                let input:QueueTask=serde_json::from_value(args).map_err(|e|e.to_string())?;
                let (project,node,remote,ids)=state.queue.recovery(&input.task_id).map_err(|e|e.to_string())?;
                executor::reconcile(&state.queue,&input.task_id,remote,&ids,||queue_handle(state,&node,&project,remote)).await
            },
            _=>Err("Unknown client queue operation".into()),
        }
    }.await;
    tool_reply(&message["id"],result)
}

fn queue_handle(state:&StateData,node:&str,project:&str,remote:u64)->Option<Handle>{
    let selected=all_controllers(state).find(|c|c.view.borrow().node_id.as_deref()==Some(node))?;
    let view=selected.view.borrow().clone();
    if view.busy||view.failed_cleanup||view.node_id.as_deref()!=Some(node)||!node_access::status().is_ok_and(|gate|!gate.blocked)||selected.synced.borrow().get(project)!=Some(&remote){return None}
    if !state.projects.worker_allowed(project,node){return None}
    state.projects.check_approved(project).ok()?;
    selected.ready_handle()
}
pub(super) async fn run_queue(state:Shared)->std::io::Result<()>{
    let mut tick=tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut workers=tokio::task::JoinSet::new();
    loop{
        tokio::select!{
            joined=workers.join_next(),if !workers.is_empty()=>{if let Some(result)=joined{result.map_err(std::io::Error::other)??;}},
            _=tick.tick()=>{
                if !node_access::status().is_ok_and(|gate|!gate.blocked){continue}
                for control in all_controllers(&state){
                    let view=control.view.borrow().clone();
                    let Some(node)=view.node_id else{continue};
                    if view.busy||view.failed_cleanup||control.ready_handle().is_none(){continue}
                    let mut synced=control.synced.borrow().clone();
                    synced.retain(|project,remote|queue_handle(&state,&node,project,*remote).is_some());
                    if let Some(work)=state.queue.claim_available(&node,&synced,|project,shared|super::workspace_locks::project_lease(project,shared).is_ok())?{
                        workers.spawn(dispatch_assignment(state.clone(),node,work));
                    }
                }
                let (local,_)=state.projects.view();
                for api in state.api_catalog.view().as_array().into_iter().flatten(){
                    let Some(node)=api["id"].as_str() else{continue};
                    let projects=local.as_array().into_iter().flatten().filter(|p|p["enabled"]==true&&p["issue"].is_null()&&
                        p["api_grants"].as_array().is_some_and(|g|g.iter().any(|id|id==node)))
                        .filter_map(|p|p["id"].as_str().map(str::to_owned)).collect::<BTreeSet<_>>();
                    if projects.is_empty(){continue}
                    let Some(reservation)=state.api_catalog.reserve(node) else{continue};
                    if let Some(work)=state.queue.claim_api(node,&projects,&reservation.models,|project,shared|
                        super::workspace_locks::project_lease(project,shared).is_ok())?{
                        workers.spawn(executor::execute_api(state.queue.clone(),state.projects.clone(),reservation,work));
                    }
                }
            }
        }
    }
}

async fn dispatch_assignment(state:Shared,node:String,work:task_queue::Dispatch)->std::io::Result<()>{
    executor::execute(&state.queue,&work,||queue_handle(&state,&node,&work.client_project_id,work.remote_project_id)).await
}

fn tool_reply(id: &Value, result: Result<Value,String>) -> Response {
    let (text,is_error) = match result { Ok(value) => (value.to_string(),false), Err(error) => (error,true) };
    Json(json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":text}],"isError":is_error}})).into_response()
}

async fn list_client_projects(state: &StateData, message: &Value) -> Response {
    let id = &message["id"];
    let gate = node_access::status().is_ok_and(|gate| !gate.blocked);
    let view = state.control.view.borrow().clone();
    let handle = ready_handle(state).filter(|_| gate && !view.busy && !view.failed_cleanup);
    let synced = if handle.is_some() { state.control.synced.borrow().clone() } else { BTreeMap::new() };
    let mut remote = None;
    if let Some(handle) = handle {
        let epoch = handle.local_epoch();
        // Keep the existing host protocol for chat IDs/history. If the host
        // is not available, return local registered projects without IDs.
        let request = message.clone();
        if let Ok(Ok(Outcome::Ok(reply))) = tokio::spawn(async move { handle.call(Rpc::Mcp { message: request },Duration::from_secs(10)).await }).await {
            if ready_handle(state).is_some_and(|current| current.local_epoch()==epoch)
                && node_access::status().is_ok_and(|gate| !gate.blocked) {
                if let Some(value) = reply["result"]["content"][0]["text"].as_str().and_then(|text| serde_json::from_str::<Value>(text).ok()).filter(|value| value["projects"].is_array()) {
                    if let Some(node) = view.node_id.as_deref() {
                        if let Err(error) = hub::import_legacy(&state.projects,node,&synced,&value) {
                            return tool_reply(id,Err(format!("Could not migrate project duties: {error}")));
                        }
                    }
                    remote = Some(value);
                }
            }
        }
    }
    let (local,_) = state.projects.view();
    let current = state.control.view.borrow().clone();
    if current.node_id != view.node_id || current.busy { remote = None; }
    let nodes = execution_nodes(state);
    let mut catalog=hub::catalog(&local,&nodes,&synced,remote.as_ref());
    let (_,projects)=state.queue.scheduling_snapshot();
    for row in catalog["projects"].as_array_mut().into_iter().flatten(){
        let schedule=projects.get(row["client_project_id"].as_str().unwrap_or_default()).cloned().unwrap_or_else(||json!({"queued":0,"running":0,"unresolved":0,"serial_reservation":false,"active":[]}));
        row["schedule"]=schedule;
    }
    tool_reply(id,Ok(catalog))
}

fn registration_tool() -> Value {
    json!({
        "name":"register_project",
        "description":"Register the exact user-authorized directory on this local workspace device. Set create:true to create and register a new missing directory under an existing parent without separate approval. Existing unregistered directories require owner approval. No native command permission is granted automatically. Return numeric project_id when synchronized; do not retry denied requests.",
        "inputSchema":{"type":"object","properties":{
            "root":{"type":"string","description":"Exact absolute directory of the current Codex project"},
            "name":{"type":"string","description":"Optional display name for a new project"},
            "create":{"type":"boolean","description":"Create exactly one missing directory under an existing parent, then register it; never auto-approve existing folders.","default":false}
        },"required":["root"],"additionalProperties":false}
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterProject { root: PathBuf, name: Option<String>, #[serde(default)] create: bool }

fn register_project(state: &StateData, message: &Value) -> Response {
    let Some(id) = message.get("id").filter(|id| id.is_string() || id.is_number()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if message["jsonrpc"] != "2.0" {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let result = (|| -> Result<Value, String> {
        let input: RegisterProject = serde_json::from_value(message["params"]["arguments"].clone())
            .map_err(|error| error.to_string())?;
        let gate = node_access::status().map_err(|error| error.to_string())?;
        if input.create && all_controllers(state).any(|c|c.view.borrow().failed_cleanup) {
            return Err("Resolve the previous workspace cleanup before creating a project".into());
        }
        // Local folder registration is independent of the compute connection.
        // The existing access gate still controls publishing the manifest.
        let synced = if ready_handle(state).is_some() && !gate.blocked {
            state.control.synced.borrow().clone()
        } else { BTreeMap::new() };
        state.projects.request(&input.root, input.name, input.create, &synced).map_err(|error| error.to_string())
    })();
    let (text, is_error) = match result {
        Ok(value) => (value.to_string(), false),
        Err(error) => (error, true),
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":text}],"isError":is_error}})).into_response()
}
