//! Owner-local controls for the optional paired listener. Mounted only in
//! the normal loopback router, behind its real peer/Host/Origin checks.
//! Neither the authenticated TLS dispatcher nor the read-only network
//! viewer mounts these routes.
use std::sync::Arc;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{any, get, post},
};
use serde::Deserialize;
use serde_json::Value;

use super::{App, paired_host::{Access, Config}};

type Shared = Arc<Access>;
type HttpError = (StatusCode, String);

pub(super) fn routes(state: Shared) -> Router<Arc<App>> {
    Router::new()
        .route("/local/status", get(status))
        .route("/local/remote-access", post(configure))
        .route("/local/pair", post(pair))
        .route("/local/revoke", post(revoke))
        .route("/local/engine-control", post(engine_control))
        .route("/local/network-dashboard", get(network_status).post(network_toggle))
        .route("/client-dashboard", get(super::assets::client_page))
        .route("/client-api/{*path}", any(dashboard))
        .with_state(state)
}

async fn dashboard(State(state): State<Shared>, mut request: Request) -> Response {
    // A client dashboard is an explicit, separate tab. Its epoch header
    // pins requests to the matching remote catalog, never the local one.
    let Some(path) = request.uri().path_and_query().map(|value| value.as_str())
        .and_then(|path| path.strip_prefix("/client-api")) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !path.starts_with('/') || path.starts_with("//") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Ok(uri) = path.parse::<Uri>() else { return StatusCode::BAD_REQUEST.into_response(); };
    *request.uri_mut() = uri;
    state.dashboard.request(request).await
}

async fn status(State(state): State<Shared>) -> Json<Value> { Json(state.status().await) }

async fn configure(State(state): State<Shared>, Json(config): Json<Config>) -> Result<StatusCode, HttpError> {
    state.configure(config).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pair(State(state): State<Shared>) -> Result<Json<Value>, HttpError> {
    state.pair().await.map(Json)
}

async fn revoke(State(state): State<Shared>) -> Result<StatusCode, HttpError> {
    state.revoke().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enabled { enabled: bool }

async fn engine_control(State(state): State<Shared>, Json(input): Json<Enabled>) -> Result<StatusCode, HttpError> {
    state.engine_control(input.enabled).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn network_status(State(state): State<Shared>) -> Json<Value> {
    Json(state.network_status().await)
}

async fn network_toggle(State(state): State<Shared>, Json(input): Json<Enabled>) -> Result<Json<Value>, HttpError> {
    state.network_toggle(input.enabled).await.map(Json)
}
