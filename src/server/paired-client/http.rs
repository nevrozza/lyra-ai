//! Loopback-only UI and authenticated Streamable HTTP MCP adapter.
//! The owner UI token is separate from the MCP token, and neither is sent
//! to the compute peer.
use std::{collections::BTreeMap, path::PathBuf, sync::{Arc, Mutex}, time::Duration};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use lyra_agent::{
    client_connection::ClientStatus,
    client_link::{Handle, Outcome, Request as Rpc},
    client_pairing::Token,
    client_store::LocalMcp,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{node_access, node_approval, projects};

pub(super) struct StateData {
    pub(super) host: String,
    pub(super) ui_token: Token,
    pub(super) local_mcp: LocalMcp,
    pub(super) status: watch::Receiver<ClientStatus>,
    pub(super) ready: watch::Receiver<Option<Handle>>,
    pub(super) projects: Arc<projects::Live>,
    pub(super) synced: watch::Receiver<BTreeMap<String, u64>>,
    pub(super) paired: bool,
    pub(super) error: Mutex<Option<String>>,
}

type Shared = Arc<StateData>;
type ApiError = (StatusCode, String);

fn failed(error: impl ToString) -> ApiError { (StatusCode::BAD_REQUEST, error.to_string()) }

pub(super) fn routes(state: Shared) -> Router {
    Router::new()
        .route("/", get(|| async { Html(include_str!("index.html")) }))
        .route("/app.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], include_str!("app.js")) }))
        .route("/style.css", get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], include_str!("style.css")) }))
        .route("/local/status", get(status))
        .route("/local/token", post(token))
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

fn authorized(headers: &HeaderMap, token: &Token) -> bool {
    headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer ")).is_some_and(|value| token.matches(value))
}

async fn local_only(State(state): State<Shared>, request: Request, next: Next) -> Response {
    let host = request.headers().get(header::HOST).and_then(|value| value.to_str().ok());
    let origin = request.headers().get(header::ORIGIN);
    let expected = format!("http://{}", state.host);
    let same_origin = origin.is_some_and(|value| value.as_bytes() == expected.as_bytes());
    let path = request.uri().path();
    let is_mcp = path == "/mcp";
    let is_ui = path.starts_with("/local/");
    if host != Some(state.host.as_str()) || (origin.is_some() && !same_origin)
        || (is_ui && request.method() == axum::http::Method::POST && !same_origin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if (is_mcp && !authorized(request.headers(), state.local_mcp.token()))
        || (is_ui && !authorized(request.headers(), &state.ui_token)) {
        return (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")]).into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, header::HeaderValue::from_static("no-referrer"));
    headers.insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static(
        "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"));
    response
}

fn ready_handle(state: &StateData) -> Option<Handle> {
    state.ready.borrow().as_ref().filter(|handle| !*handle.closed().borrow()).cloned()
}

async fn status(State(state): State<Shared>) -> Result<Json<Value>, ApiError> {
    let transport = match &*state.status.borrow() {
        ClientStatus::Connecting => "connecting",
        ClientStatus::Authenticated(_) if ready_handle(&state).is_some() => "ready",
        ClientStatus::Authenticated(_) => "syncing",
        ClientStatus::Reconnecting { .. } => "reconnecting",
        ClientStatus::Stopped if !state.paired => "not_paired",
        ClientStatus::Stopped => "stopped",
    };
    let gate = node_access::status().map_err(failed)?;
    let approvals = node_approval::pending().map_err(failed)?;
    let (projects, project_approvals) = state.projects.view();
    Ok(Json(json!({
        "transport": transport,
        "endpoint": format!("http://{}/mcp", state.host),
        "access": !gate.blocked,
        "projects": projects,
        "project_approvals": project_approvals,
        "synced": if ready_handle(&state).is_some() && !gate.blocked { state.synced.borrow().clone() } else { BTreeMap::new() },
        "approvals": approvals,
        "error": *state.error.lock().expect("client error"),
    })))
}

async fn token(State(state): State<Shared>) -> Json<Value> {
    Json(json!({"token": state.local_mcp.token().expose()}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Access { enabled: bool }

async fn access(State(state): State<Shared>, Json(input): Json<Access>) -> Result<StatusCode, ApiError> {
    node_access::set_blocked(!input.enabled).map_err(failed)?;
    // A changed generation cannot reopen old sessions. Reconnect with the
    // new manifest, even when the previous connection was still syncing.
    if let Some(handle) = state.status.borrow().handle() { handle.close(); }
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
    if let Some(handle) = state.status.borrow().handle() { handle.close(); }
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

async fn mcp(State(state): State<Shared>, headers: HeaderMap, Json(message): Json<Value>) -> Response {
    if headers.get("mcp-protocol-version").is_some_and(|value| {
        !value.to_str().is_ok_and(|value| matches!(value, "2025-11-25" | "2025-06-18" | "2025-03-26"))
    }) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    // Never forward local authority operations to the compute peer.
    if message["method"] == "tools/call" && message["params"]["name"] == "register_project" {
        return register_project(&state, &message);
    }
    let Some(handle) = ready_handle(&state) else {
        return (StatusCode::SERVICE_UNAVAILABLE, "Compute PC is not ready").into_response();
    };
    // Existing await_project_tasks supports up to 3300 seconds. A timeout
    // or lost local request does not retry the remote operation.
    let message_method = message["method"].as_str().unwrap_or_default().to_owned();
    match handle.call(Rpc::Mcp { message }, Duration::from_secs(3600)).await {
        Ok(Outcome::Ok(Value::Null)) => StatusCode::ACCEPTED.into_response(),
        Ok(Outcome::Ok(mut value)) => {
            if message_method == "tools/list" {
                if let Some(tools) = value["result"]["tools"].as_array_mut() {
                    tools.push(registration_tool());
                }
            } else if message_method == "initialize" {
                if let Some(result) = value["result"].as_object_mut() {
                    let old = result.get("instructions").and_then(Value::as_str).unwrap_or_default();
                    let instructions = format!("{old}\nWorkspace client: use register_project with the exact existing local project directory. Create the directory locally with Codex first if necessary. New directories require owner approval once; call register_project again after approval to get the numeric Lyra project_id. Do not retry denied requests without permission.");
                    result.insert("instructions".into(), Value::String(instructions));
                }
            }
            Json(value).into_response()
        },
        Ok(Outcome::Error(_)) => (StatusCode::BAD_GATEWAY, "Compute request rejected").into_response(),
        Err(error) => (StatusCode::SERVICE_UNAVAILABLE, error.to_string()).into_response(),
    }
}

fn registration_tool() -> Value {
    json!({
        "name":"register_project",
        "description":"Register an existing absolute directory on this local workspace device. Create a missing directory using your own local Codex tools first. An existing approved project returns its numeric Lyra project_id when synchronized. New directories require owner confirmation in Lyra Client; do not retry denied requests.",
        "inputSchema":{"type":"object","properties":{
            "root":{"type":"string","description":"Exact absolute directory of the current Codex project"},
            "name":{"type":"string","description":"Optional display name for a new project"}
        },"required":["root"],"additionalProperties":false}
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterProject { root: PathBuf, name: Option<String> }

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
        let synced = if ready_handle(state).is_some() && !gate.blocked {
            state.synced.borrow().clone()
        } else { BTreeMap::new() };
        state.projects.request(&input.root, input.name, &synced).map_err(|error| error.to_string())
    })();
    let (text, is_error) = match result {
        Ok(value) => (value.to_string(), false),
        Err(error) => (error, true),
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":text}],"isError":is_error}})).into_response()
}
