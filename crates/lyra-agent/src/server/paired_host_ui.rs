//! Local pairing dashboard for the protected compute host. Never mounted
//! on the TLS listener or the ordinary dashboard.
use std::{net::SocketAddr, sync::Arc};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use lyra_protocol::{client_connection::HostStatus, client_store::HostStore, client_tls::Host};
use lyra_protocol::owner_http::{self, Owner};

pub(super) struct Setup {
    pub(super) owner: Owner,
    pub(super) endpoint: SocketAddr,
    pub(super) host: Arc<Host>,
    pub(super) store: Arc<HostStore>,
    pub(super) status: watch::Receiver<HostStatus>,
    pub(super) dashboard: Arc<super::paired_dashboard::Dashboard>,
    pub(super) supervisor: Option<Arc<super::launcher_control::Supervisor>>,
    pub(super) network: super::network_dashboard::NetworkDashboard,
}

type Shared = Arc<Setup>;

pub(super) fn routes(state: Shared) -> Router {
    super::assets::shared_routes::<Shared>(true)
        .merge(super::launcher_control::routes(state.supervisor.clone()))
        .route("/local/status", get(status))
        .route("/local/pair", post(pair))
        .route("/local/revoke", post(revoke))
        .route("/local/engine-control", post(engine_control))
        .route("/local/client-enabled", post(client_enabled))
        .route("/local/network-dashboard", get(network_status).post(network_toggle))
        .fallback(dashboard)
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), local_only))
        .with_state(state)
}

async fn local_only(State(state): State<Shared>, request: Request, next: Next) -> Response {
    if !request.extensions().get::<axum::extract::ConnectInfo<SocketAddr>>()
        .is_some_and(|peer| peer.0.ip().is_loopback()) {
        return owner_http::rejection(StatusCode::FORBIDDEN);
    }
    match state.owner.check(&request, None) {
        Ok(()) => {
            let mut response = owner_http::protect(next.run(request).await);
            // Shared dashboard uses SVG/data images, manifest and browser
            // layout styles; scripts and network requests stay same-origin.
            response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static(
                "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; manifest-src 'self'; worker-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"));
            response
        }
        Err(status) => owner_http::rejection(status),
    }
}

async fn dashboard(State(state): State<Shared>, request: Request) -> Response {
    if request.uri().path().starts_with("/local/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Err(status) = state.owner.check_dashboard(&request) {
        return owner_http::rejection(status);
    }
    state.dashboard.request(request).await
}

async fn status(State(state): State<Shared>) -> Json<Value> {
    let (paired, blocked) = state.host.pairing_status();
    let transport = match &*state.status.borrow() {
        HostStatus::Listening => "listening",
        HostStatus::Authenticating => "authenticating",
        HostStatus::Authenticated { .. } => "authenticated",
        HostStatus::Stopped => "stopped",
    };
    let (epoch, scope) = state.dashboard.status().await;
    Json(json!({"endpoint": state.endpoint, "paired": paired, "blocked": blocked, "transport": transport,
        "engine_control": state.host.engine_control_enabled(), "dashboard_epoch": epoch, "dashboard_scope": scope,
        "client_enabled": state.dashboard.client_enabled()}))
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientEnabled { enabled: bool }

async fn client_enabled(State(state): State<Shared>, Json(input): Json<ClientEnabled>) -> Result<StatusCode, (StatusCode, &'static str)> {
    state.dashboard.set_client_enabled(input.enabled)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn network_status(State(state): State<Shared>) -> Json<Value> {
    Json(state.network.status().await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NetworkToggle { enabled: bool }

async fn network_toggle(State(state): State<Shared>, Json(input): Json<NetworkToggle>) -> Result<Json<Value>, (StatusCode, &'static str)> {
    state.network.set_enabled(input.enabled).await.map(Json)
}
