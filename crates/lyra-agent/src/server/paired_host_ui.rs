//! Owner-only remote-access controls on the ordinary loopback dashboard.
//! The parent local_only middleware verifies the actual peer, Host and Origin.
//! The authenticated LAN RPC listener never mounts these routes.
use std::sync::Arc;
use axum::{Json, Router, extract::{Request, State}, http::StatusCode,
    response::{IntoResponse, Response}, routing::{any, get, post}};
use serde::Deserialize;
use serde_json::Value;
use super::{App, paired_host::{Access, Config}};

type Shared = Arc<Access>;
type Error = (StatusCode, String);
fn failed(error: impl ToString) -> Error { (StatusCode::CONFLICT, error.to_string()) }

pub(super) fn routes(state: Shared) -> Router<Arc<App>> {
    Router::new()
        .route("/local/status", get(status))
        .route("/local/remote-access", post(configure))
        .route("/local/pair", post(pair))
        .route("/local/pair/cancel", post(cancel_pairing_code))
        .route("/local/revoke", post(revoke))
        .route("/local/engine-control", post(engine_control))
        .route("/local/network-dashboard", get(network_status).post(network_toggle))
        .route("/client-api/{*path}", any(client_dashboard))
        .route("/local/client-history/{*path}", get(client_history))
        .with_state(state)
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

async fn revoke(State(access): State<Shared>) -> Result<StatusCode, Error> {
    access.revoke().await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enabled { enabled: bool }

async fn engine_control(State(access): State<Shared>, Json(input): Json<Enabled>) -> Result<StatusCode, Error> {
    access.engine_control(input.enabled).await.map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn network_status(State(access): State<Shared>) -> Json<Value> {
    Json(access.network_status().await)
}

async fn network_toggle(State(access): State<Shared>, Json(input): Json<Enabled>) -> Result<Json<Value>, (StatusCode, &'static str)> {
    access.network_toggle(input.enabled).await.map(Json)
}

async fn client_dashboard(State(access): State<Shared>, mut request: Request) -> Response {
    let path = request.uri().path_and_query().map(|value| value.as_str()).unwrap_or_default();
    let Some(uri) = path.strip_prefix("/client-api").and_then(|path| path.parse::<axum::http::Uri>().ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    *request.uri_mut() = uri;
    access.client_dashboard(request).await
}

async fn client_history(State(access): State<Shared>, request: Request) -> Response {
    access.client_history(request).await
}
