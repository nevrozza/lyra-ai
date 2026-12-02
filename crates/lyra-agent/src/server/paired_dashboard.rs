//! Optional owner view of a connected client's catalog. The ordinary local
//! dashboard and MCP never switch their App when a client connects.
use std::{io, sync::{Arc, Weak, Mutex}};
use axum::{Json, body::{Body, to_bytes}, extract::Request,
    http::{Method, StatusCode}, response::{IntoResponse, Response}};
use serde_json::{Value, json};
use tower::ServiceExt;
use super::App;

struct View {
    app: Weak<App>,
    epoch: String,
    device: String,
}

pub(super) struct Dashboard {
    local: Arc<App>,
    active: Mutex<Option<View>>,
}

impl Dashboard {
    pub(super) fn new(local: Arc<App>) -> Self {
        Self { local, active: Mutex::new(None) }
    }

    fn remote_view(&self) -> Option<(Arc<App>, String)> {
        let active = self.active.lock().expect("client dashboard");
        let view = active.as_ref()?;
        let app = view.app.upgrade()?;
        if app.task.borrow().closed() { return None; }
        Some((app, view.epoch.clone()))
    }

    pub(super) fn install_remote(&self, app: &Arc<App>, device: &str) -> io::Result<()> {
        if app.compute.is_none() {
            return Err(io::Error::other("Client view requires a remote scope"));
        }
        let mut active = self.active.lock().expect("client dashboard");
        if active.as_ref().and_then(|view| view.app.upgrade()).is_some() {
            return Err(io::Error::other("Previous client scope has not drained"));
        }
        let epoch = lyra_protocol::client_pairing::Token::generate()?.expose();
        *active = Some(View { app: Arc::downgrade(app), epoch, device: device.to_owned() });
        Ok(())
    }

    pub(super) fn remove_remote(&self, app: &Arc<App>) {
        let mut active = self.active.lock().expect("client dashboard");
        if active.as_ref().is_some_and(|view| view.app.ptr_eq(&Arc::downgrade(app))) {
            *active = None;
        }
    }

    pub(super) fn epoch_for(&self, device: &str) -> Option<String> {
        let active = self.active.lock().expect("client dashboard");
        let view = active.as_ref()?;
        if view.device != device || view.app.upgrade()?.task.borrow().closed() { return None; }
        Some(view.epoch.clone())
    }

    /// The network viewer never exports local projects, paths or snapshots.
    pub(super) async fn network_overview(&self) -> Option<Value> {
        if self.local.task.borrow().closed() { return None; }
        let metrics = self.local.metrics.lock().await.sample().await;
        let (mut busy, mut tasks) = {
            let state = self.local.task.borrow();
            (state.busy(), state.active_delegation_count())
        };
        let names = |values: Option<&[String]>| values.map(|values| values.iter().take(128)
            .map(|name| name.chars().take(160).collect::<String>()).collect::<Vec<_>>());
        let ollama = names(metrics.installed_models());
        let strata = {
            let cache = self.local.catalog_cache.lock().await;
            names(cache.names(super::providers::Provider::RustingStrata))
        };
        let projects = self.remote_view().and_then(|(app, _)| {
            let state = app.task.borrow();
            busy |= state.busy();
            tasks += state.active_delegation_count();
            let compute = app.compute.as_ref()?;
            let roots = compute.roots.read().expect("compute roots");
            Some(roots.values().take(64).map(|root| root.name.chars().take(160).collect::<String>()).collect::<Vec<_>>())
        });
        Some(json!({
            "hardware": metrics.hardware_summary(), "busy": busy, "active_tasks": tasks,
            "ollama_models": ollama, "rustingstrata_cached_models": strata,
            "client_projects": projects
        }))
    }

    pub(super) async fn request(&self, mut request: Request) -> Response {
        // Keep this authenticated remote epoch alive for the complete request.
        let Some((app, epoch)) = self.remote_view() else { return StatusCode::SERVICE_UNAVAILABLE.into_response(); };
        if request.headers().get("x-lyra-dashboard-epoch").and_then(|value| value.to_str().ok()) != Some(epoch.as_str()) {
            return (StatusCode::CONFLICT, "Dashboard device changed; refresh without replaying the request").into_response();
        }
        if app.task.borrow().closed() { return StatusCode::SERVICE_UNAVAILABLE.into_response(); }
        let path = request.uri().path().to_owned();
        let get = request.method() == Method::GET;
        if !get && request.method() != Method::POST { return StatusCode::METHOD_NOT_ALLOWED.into_response(); }
        if matches!(path.as_str(), "/mcp" | "/shutdown" | "/events")
            || (!get && path.starts_with("/devices/runtime/")) {
            return StatusCode::FORBIDDEN.into_response();
        }
        if get && path == "/dashboard/snapshot" {
            let Ok(mut snapshot) = serde_json::to_value(&*app.task.borrow()) else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            snapshot["ui_revision"] = json!(super::assets::revision());
            return Json(snapshot).into_response();
        }
        // The client view is for its projects and associated session/command
        // history only. Global owner controls always use the local App.
        if !(path == "/projects" || path.starts_with("/projects/")
            || (get && (path == "/sessions" || path.starts_with("/sessions/") || path == "/commands"))) {
            return StatusCode::FORBIDDEN.into_response();
        }
        if let Some(compute) = &app.compute {
            if !get && path.starts_with("/commands") {
                return StatusCode::FORBIDDEN.into_response();
            }
            if (path == "/projects" && !get) || path == "/projects/pick-folder" {
                return (StatusCode::FORBIDDEN, "Register remote projects in Lyra Client").into_response();
            }
            if get && path.starts_with("/projects/") {
                let id = path.split('/').nth(2).and_then(|id| id.parse().ok());
                if !id.is_some_and(|id| compute.has_root(id)) { return StatusCode::FORBIDDEN.into_response(); }
            }
            if !get && path.starts_with("/projects/") && path != "/projects/run/stop" {
                let (parts, body) = request.into_parts();
                let Ok(bytes) = to_bytes(body, 2 * 1024 * 1024).await else { return StatusCode::PAYLOAD_TOO_LARGE.into_response(); };
                let Ok(payload) = serde_json::from_slice::<Value>(&bytes) else { return StatusCode::BAD_REQUEST.into_response(); };
                if !payload["project_id"].as_u64().is_some_and(|id| compute.has_root(id)) {
                    return StatusCode::FORBIDDEN.into_response();
                }
                let tool = match path.as_str() {
                    "/projects/run" => Some("run_pi"),
                    "/projects/tasks" => Some("enqueue_project_tasks"),
                    "/projects/tasks/retry" => Some("retry_project_task"),
                    "/projects/tasks/cancel" => Some("cancel_project_task"),
                    "/projects/sessions" => Some("create_project_session"),
                    "/projects/sessions/settings" => Some("set_project_session_settings"),
                    "/projects/sessions/mode" => Some("set_project_session_mode"),
                    "/projects/groups/context" => Some("set_group_context"),
                    // Owner may manage existing chats/groups, never remove
                    // or rewrite the manifest-owned project identity.
                    "/projects/archive" | "/projects/archive/delete" => {
                        if payload["project_session_id"].is_null() && payload["group_id"].is_null()
                            && !(path == "/projects/archive/delete" && payload["archived_chats_only"].as_bool() == Some(true)) {
                            return StatusCode::FORBIDDEN.into_response();
                        }
                        None
                    }
                    "/projects/archive/restore-chats" | "/projects/groups/settings" => None,
                    _ => return StatusCode::FORBIDDEN.into_response(),
                };
                if let Some(tool) = tool {
                    if let Err(error) = super::mcp::validate_compute_call(compute, tool, &payload) {
                        return (StatusCode::FORBIDDEN, error).into_response();
                    }
                }
                request = Request::from_parts(parts, Body::from(bytes));
            }
        }
        match super::dashboard_api_routes().with_state(app).oneshot(request).await {
            Ok(response) => response,
            Err(error) => match error {},
        }
    }
}
