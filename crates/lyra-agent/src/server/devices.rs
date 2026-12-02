//! Local owner management of the protected compute runtime. No remote
//! device profiles, SSH keys, tunnels, or bearer-token service.
use std::sync::Arc;
use axum::{Json, Router, extract::State, http::StatusCode, routing::{get, post}};
use serde::Deserialize;
use serde_json::{Value, json};
use super::App;

type ApiResult<T> = Result<Json<T>, (StatusCode, String)>;
fn bad(error: impl ToString) -> (StatusCode, String) { (StatusCode::BAD_REQUEST, error.to_string()) }
fn failed(error: impl ToString) -> (StatusCode, String) { (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()) }

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/devices/runtime", get(runtime_inventory))
        .route("/devices/runtime/install", post(install_runtime))
        .route("/devices/runtime/remove", post(remove_runtime))
        .route("/devices/runtime/selection", get(runtime_selection))
}

fn local_setup(app: &App) -> Result<(), (StatusCode, String)> {
    if app.compute.is_some() {
        return Err((StatusCode::FORBIDDEN, "Runtime setup is local-owner only".into()));
    }
    Ok(())
}

async fn runtime_selection(State(app): State<Arc<App>>) -> ApiResult<Value> {
    // Read-only inventory is also available on the authenticated owner
    // dashboard. The paired MCP dispatcher does not mount these routes.
    let _guard = app.device_setup.lock().await;
    Ok(Json(json!({"supported":super::managed_runtime::supported(),
        "selected":super::managed_runtime::selected().map_err(failed)?})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallRuntime {
    version: String,
    confirmed: bool,
}

async fn install_runtime(State(app): State<Arc<App>>, Json(request): Json<InstallRuntime>) -> ApiResult<Value> {
    local_setup(&app)?;
    if !request.confirmed { return Err(bad("Explicit local installation confirmation required")); }
    // Keep ownership of the setup lock through the installation and
    // selection write, even if the owner closes the browser request.
    tokio::spawn(async move {
        let _guard = app.device_setup.try_lock().map_err(|_| (StatusCode::CONFLICT, "Device setup is busy".into()))?;
        if app.task.borrow().closed() { return Err(bad("Lyra is stopping")); }
        let installed = super::managed_runtime::install(request.version).await.map_err(bad)?;
        Ok(Json(json!({"runtime":installed})))
    }).await.map_err(failed)?
}

async fn runtime_inventory(State(app): State<Arc<App>>) -> ApiResult<super::managed_runtime::Inventory> {
    let _guard = app.device_setup.lock().await;
    tokio::task::spawn_blocking(super::managed_runtime::inventory)
        .await.map_err(failed)?.map(Json).map_err(bad)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveRuntime {
    id: String,
    confirmed: bool,
}

async fn remove_runtime(State(app): State<Arc<App>>, Json(request): Json<RemoveRuntime>) -> ApiResult<Value> {
    local_setup(&app)?;
    if !request.confirmed { return Err(bad("Explicit local removal confirmation required")); }
    // The blocking operation owns the setup lock, even if the HTTP caller
    // disconnects. Installation cannot race a detached removal.
    tokio::task::spawn_blocking(move || {
        let _guard = app.device_setup.try_lock().map_err(|_| (StatusCode::CONFLICT, "Device setup is busy".into()))?;
        if app.other_scope_present() || app.task.borrow().closed() || app.task.borrow().busy() {
            return Err(bad("Stop active work before removing a managed runtime"));
        }
        let selected = super::managed_runtime::selected().map_err(failed)?;
        super::managed_runtime::remove(&request.id, selected.as_ref().map(|p| p.root.as_path())).map_err(bad)?;
        Ok(Json(json!({"removed":true})))
    }).await.map_err(failed)?
}

