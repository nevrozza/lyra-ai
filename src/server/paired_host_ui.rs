//! Local pairing dashboard for the protected compute host. Never mounted
//! on the TLS listener or the ordinary dashboard.
use std::{net::SocketAddr, sync::Arc};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use crate::{client_connection::HostStatus, client_store::HostStore, client_tls::Host};
use super::owner_http::{self, Owner};

pub(super) struct Setup {
    pub(super) owner: Owner,
    pub(super) endpoint: SocketAddr,
    pub(super) host: Arc<Host>,
    pub(super) store: Arc<HostStore>,
    pub(super) status: watch::Receiver<HostStatus>,
}

type Shared = Arc<Setup>;

pub(super) fn routes(state: Shared) -> Router {
    Router::new()
        .route("/", get(|| async { Html(include_str!("paired-host/index.html")) }))
        .route("/app.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], include_str!("paired-host/app.js")) }))
        .route("/style.css", get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], include_str!("paired-client/style.css")) }))
        .route("/local/status", get(status))
        .route("/local/pair", post(pair))
        .route("/local/revoke", post(revoke))
        .route("/local/engine-control", post(engine_control))
        .layer(DefaultBodyLimit::max(8192))
        .layer(middleware::from_fn_with_state(state.clone(), local_only))
        .with_state(state)
}

async fn local_only(State(state): State<Shared>, request: Request, next: Next) -> Response {
    match state.owner.check(&request, None) {
        Ok(()) => owner_http::protect(next.run(request).await),
        Err(status) => owner_http::rejection(status),
    }
}

async fn status(State(state): State<Shared>) -> Json<Value> {
    let (paired, blocked) = state.host.pairing_status();
    let transport = match &*state.status.borrow() {
        HostStatus::Listening => "listening",
        HostStatus::Authenticating => "authenticating",
        HostStatus::Authenticated { .. } => "authenticated",
        HostStatus::Stopped => "stopped",
    };
    Json(json!({"endpoint": state.endpoint, "paired": paired, "blocked": blocked, "transport": transport, "engine_control": state.host.engine_control_enabled()}))
}

async fn pair(State(state): State<Shared>) -> Result<Json<Value>, (StatusCode, &'static str)> {
    let bundle = state.host.offer(state.endpoint).map_err(|_| (
        StatusCode::CONFLICT, "Revoke the existing pairing or resolve credential storage first"
    ))?;
    Ok(Json(json!({"bundle": bundle, "expires_seconds": 300})))
}

async fn revoke(State(state): State<Shared>) -> Result<StatusCode, (StatusCode, &'static str)> {
    state.host.revoke(|| state.store.clear()).map_err(|_| (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Access blocked in memory; credential revocation could not be saved. Repair storage before restarting."
    ))?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnginePermission { enabled: bool }

async fn engine_control(State(state): State<Shared>, Json(input): Json<EnginePermission>) -> Result<StatusCode, (StatusCode, &'static str)> {
    state.host.set_engine_control(input.enabled).map_err(|_| (
        StatusCode::CONFLICT, "Pair a device before granting engine control"
    ))?;
    Ok(StatusCode::NO_CONTENT)
}
