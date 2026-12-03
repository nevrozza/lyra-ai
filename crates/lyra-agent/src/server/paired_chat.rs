//! Narrow chat operations for the authenticated paired client epoch.
use std::sync::Arc;
use axum::{body::{Body, to_bytes}, http::{Request, StatusCode}, response::Response};
use lyra_protocol::client_link::{ClientChat, Outcome};
use serde_json::{Value,json};
use tower::ServiceExt;
use super::App;

const MAX_REPLY: usize = 12 * 1024 * 1024;

fn response(status: StatusCode, data: Value, error: &str) -> Outcome {
    Outcome::Ok(json!({"status":status.as_u16(),"data":data,"error":error}))
}
async fn route(app: Arc<App>, path: &str, body: Option<Value>) -> Result<Value, (StatusCode,String)> {
    let mut builder = Request::builder().uri(path);
    let payload = if let Some(value) = body {
        builder = builder.method("POST").header("content-type","application/json");
        Body::from(value.to_string())
    } else { Body::empty() };
    let request = builder.body(payload).map_err(|_| (StatusCode::BAD_REQUEST,"Invalid chat request".into()))?;
    let result: Response = super::projects::routes().with_state(app).oneshot(request).await.unwrap_or_else(|error| match error {});
    let status = result.status();
    let bytes = to_bytes(result.into_body(),MAX_REPLY).await.map_err(|_| (StatusCode::PAYLOAD_TOO_LARGE,"Chat response exceeds size limit".into()))?;
    if !status.is_success() {
        return Err((status,String::from_utf8_lossy(&bytes).into_owned()));
    }
    if bytes.is_empty() { return Ok(Value::Null); }
    serde_json::from_slice(&bytes).map_err(|_| (StatusCode::BAD_GATEWAY,"Invalid chat response".into()))
}

async fn dispatch(app: Arc<App>, action: ClientChat) -> Result<Value,(StatusCode,String)> {
    let compute = app.compute.as_ref().ok_or((StatusCode::FORBIDDEN,"Paired scope required".into()))?;
    if app.task.borrow().closed() || *compute.link.closed().borrow() {
        return Err((StatusCode::SERVICE_UNAVAILABLE,"Paired scope disconnected".into()));
    }
    if !action.valid() { return Err((StatusCode::BAD_REQUEST,"Invalid chat operation".into())); }
    let project_id = match &action {
        ClientChat::Read { project_id,.. } => *project_id,
        ClientChat::Create { project_id,.. } | ClientChat::SetNodeDuties { project_id,.. } | ClientChat::Send { project_id,.. } | ClientChat::Stop { project_id,.. } => Some(*project_id),
    };
    if project_id.is_some_and(|id| !compute.has_root(id)) {
        return Err((StatusCode::FORBIDDEN,"Project is not authorized".into()));
    }
    // Existing catalog handler filters manifest roots. Never read the local App.
    let catalog = route(app.clone(),"/projects",None).await?;
    let projects = catalog["projects"].as_array().ok_or((StatusCode::BAD_GATEWAY,"Invalid project catalog".into()))?;
    let session_id = match &action {
        ClientChat::Read { session_id,.. } => *session_id,
        ClientChat::Send { session_id,.. } | ClientChat::Stop { session_id,.. } => Some(*session_id),
        _ => None,
    };
    if let Some(project_id) = project_id {
        let project = projects.iter().find(|p| p["id"].as_u64()==Some(project_id)).ok_or((StatusCode::NOT_FOUND,"Project unavailable".into()))?;
        if session_id.is_some_and(|id| !project["sessions"].as_array().is_some_and(|sessions| sessions.iter().any(|s| s["id"].as_u64()==Some(id)))) {
            return Err((StatusCode::NOT_FOUND,"Chat unavailable".into()));
        }
    }
    match action {
        ClientChat::Read { project_id,session_id } => {
            // Snapshot before history read: a later revision will be observed on the next poll.
            let snapshot = serde_json::to_value(&*app.task.borrow()).map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR,"Chat status unavailable".into()))?;
            let allowed = projects.iter().filter_map(|p| p["sessions"].as_array()).flatten().filter_map(|s| s["id"].as_u64()).collect::<std::collections::HashSet<_>>();
            let delegations = snapshot["delegations"].as_object().into_iter().flatten().filter(|(_,task)| task["project_session_id"].as_u64().is_some_and(|id| allowed.contains(&id))).map(|(id,task)|(id.clone(),task.clone())).collect::<serde_json::Map<String,Value>>();
            let history = if let (Some(p),Some(s)) = (project_id,session_id) {
                route(app.clone(),&format!("/projects/{p}/sessions/{s}"),None).await?
            } else { Value::Null };
            Ok(json!({"projects":projects,"execution_nodes":catalog["execution_nodes"],"delegations":delegations,"history":history,"project_id":project_id,"session_id":session_id}))
        }
        ClientChat::SetNodeDuties { project_id,node_id,duties } => route(app.clone(),"/projects/node-duties",Some(json!({"project_id":project_id,"node_id":node_id,"duties":duties}))).await,
        ClientChat::Create { project_id,name,mode } => {
            let payload = json!({"project_id":project_id,"name":name,"mode":mode});
            super::mcp::validate_compute_call(compute,"create_project_session",&payload).map_err(|e|(StatusCode::FORBIDDEN,e))?;
            route(app.clone(),"/projects/sessions",Some(payload)).await
        }
        ClientChat::Send { project_id,session_id,model,mode,prompt,request_id } => {
            let payload = json!({"project_id":project_id,"project_session_id":session_id,"model":model,"mode":mode,"prompt":prompt,"request_id":request_id});
            super::mcp::validate_compute_call(compute,"run_pi",&payload).map_err(|e|(StatusCode::FORBIDDEN,e))?;
            route(app.clone(),"/projects/run",Some(payload)).await
        }
        ClientChat::Stop { session_id,delegation_id,.. } =>
            route(app.clone(),"/projects/run/stop",Some(json!({"project_session_id":session_id,"delegation_id":delegation_id}))).await,
    }
}

pub(super) async fn execute(app: Arc<App>, action: ClientChat) -> Outcome {
    match dispatch(app,action).await {
        Ok(data) => {
            // Stay below the link frame bound even after combining history and live state.
            let result = response(StatusCode::OK,data,"");
            if serde_json::to_vec(&result).is_ok_and(|bytes| bytes.len() <= MAX_REPLY) { result }
            else { response(StatusCode::PAYLOAD_TOO_LARGE,Value::Null,"Chat response exceeds size limit") }
        }
        Err((status,error)) => response(status,Value::Null,&error.chars().take(4000).collect::<String>()),
    }
}
