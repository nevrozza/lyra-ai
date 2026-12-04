//! Owner-only remote-access controls on the ordinary loopback dashboard.
//! The parent local_only middleware verifies the actual peer, Host and Origin.
//! The authenticated LAN RPC listener never mounts these routes.
use std::sync::Arc;
use axum::{Json, Router, extract::{State,Query}, http::StatusCode, routing::{get, post}};
use serde::Deserialize;
use serde_json::Value;
use super::{App, paired_host::{Access, Config}};

type Shared = Arc<Access>;
type Error = (StatusCode, String);
fn failed(error: impl ToString) -> Error { (StatusCode::CONFLICT, error.to_string()) }

pub(super) fn routes(state: Shared) -> Router<Arc<App>> {
    Router::new()
        .route("/local/status", get(status))
        .route("/local/client-view",get(client_view))
        .route("/local/remote-access", post(configure))
        .route("/local/pair", post(pair))
        .route("/local/pair/cancel", post(cancel_pairing_code))
        .route("/local/revoke", post(revoke))
        .route("/local/engine-control", post(engine_control))
        .route("/local/network-dashboard", get(network_status).post(network_toggle))
        .with_state(state)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MirrorQuery { device_id:String }
async fn client_view(State(access):State<Shared>,Query(query):Query<MirrorQuery>)->Result<Json<Value>,Error>{
    access.client_mirror(&query.device_id).await.map(Json).ok_or((StatusCode::CONFLICT,"Client mirror unavailable".into()))
}

async fn status(State(access): State<Shared>) -> Json<Value> {
    Json(access.status().await)
}

async fn configure(State(access): State<Shared>, Json(config): Json<Config>) -> Result<Json<Value>, Error> {
    // Finish closing/rebinding the listener even if the browser disconnects.
    tokio::spawn(async move {
        access.configure(config).await.map_err(failed)?;
        Ok(Json(access.status().await))
    }).await.map_err(failed)?
}

async fn pair(State(access): State<Shared>) -> Result<Json<Value>, Error> {
    access.pair().await.map(Json).map_err(failed)
}

async fn cancel_pairing_code(State(access): State<Shared>) -> StatusCode {
    access.cancel_pairing_code().await;
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revoke { device_id:Option<String> }
async fn revoke(State(access): State<Shared>,Json(input):Json<Revoke>) -> Result<StatusCode, Error> {
    access.revoke(input.device_id).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enabled { enabled: bool }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineControl { device_id:String, enabled:bool }

async fn engine_control(State(access): State<Shared>, Json(input): Json<EngineControl>) -> Result<StatusCode, Error> {
    access.engine_control(&input.device_id,input.enabled).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn network_status(State(access): State<Shared>) -> Json<Value> {
    Json(access.network_status().await)
}

async fn network_toggle(State(access): State<Shared>, Json(input): Json<Enabled>) -> Result<Json<Value>, (StatusCode, &'static str)> {
    access.network_toggle(input.enabled).await.map(Json)
}
