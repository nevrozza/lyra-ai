//! Owner-only dashboard for a paired host. Exactly one App owns the
//! mutable engine and project state; an authenticated epoch replaces the
//! idle local App only after local work has stopped and references drain.
use std::{io, path::PathBuf, sync::{Arc, atomic::{AtomicBool, Ordering}}, time::Duration};

use axum::{Json, Router, body::{Body, to_bytes}, extract::Request,
    http::{Method, StatusCode}, response::{IntoResponse, Response}};
use serde_json::{Value, json};
use tokio::{sync::RwLock, task::JoinSet};
use tower::ServiceExt;
use crate::{Options, run::Snapshot};
use super::{App, EngineServices, projects};

struct View {
    app: Arc<App>,
    router: Router,
    epoch: String,
    background: JoinSet<()>,
}

impl View {
    fn new(app: Arc<App>) -> io::Result<Self> {
        let epoch = lyra_protocol::client_pairing::Token::generate()?.expose();
        let router = super::dashboard_api_routes().with_state(app.clone());
        Ok(Self { app, router, epoch, background: JoinSet::new() })
    }

    fn scope(&self) -> &'static str {
        if self.app.compute.is_some() { "client" } else { "local" }
    }
}

pub(super) struct Dashboard {
    data: PathBuf,
    host: String,
    active: RwLock<Option<View>>,
    client_enabled: AtomicBool,
}

impl Dashboard {
    pub(super) fn new(data: PathBuf, host: String) -> Self {
        Self { data, host, active: RwLock::new(None), client_enabled: AtomicBool::new(true) }
    }

    /// Actual loopback owner authority; never derived from the paired peer.
    pub(super) fn host(&self) -> &str { &self.host }

    pub(super) async fn install_local(&self, options: &Options, engines: &EngineServices) -> io::Result<()> {
        let app = super::build_app(options, self.data.clone(), self.host.clone(), None, None,
            projects::Store::new(self.data.join("projects")), None, self.data.join("delegation-quality.json"), engines)?;
        if let Err((_, error)) = app.projects.recover_tasks() {
            return Err(io::Error::other(format!("Local queue recovery failed: {error}")));
        }
        let mut view = View::new(app.clone())?;
        let mut active = self.active.write().await;
        if active.is_some() { return Err(io::Error::other("Dashboard execution scope already active")); }
        view.background.spawn(projects::queue::dispatch(app.clone()));
        view.background.spawn(super::discover_startup_models(app.clone(), options.model.clone()));
        view.background.spawn(super::models::clean_context_profiles(app.clone()));
        view.background.spawn(super::runtime_profiles::sample_active(app));
        *active = Some(view);
        Ok(())
    }

    pub(super) async fn begin_remote(&self) -> io::Result<bool> {
        // Do not wait behind a potentially long local chat request. The
        // paired client may retry a fresh authenticated connection later.
        let Ok(mut active) = self.active.try_write() else { return Ok(false); };
        let Some(view) = active.as_ref() else { return Ok(false); };
        if !self.client_enabled.load(Ordering::Acquire) || view.app.compute.is_some() { return Ok(false); }
        let Ok(admission) = view.app.context_admission.try_lock() else { return Ok(false); };
        if view.app.task.borrow().busy() || view.app.task.borrow().active_delegation_count() != 0 {
            return Ok(false);
        }
        view.app.task.send_modify(Snapshot::close);
        drop(admission);
        let View { app, router, mut background, .. } = active.take().expect("checked view");
        drop(active);
        drop(router);
        background.abort_all();
        while background.join_next().await.is_some() {}
        // No second App with independent caches may be built while any
        // detached local worker can still write the common settings.
        tokio::time::timeout(Duration::from_secs(3), async {
            while Arc::strong_count(&app) != 1 { tokio::time::sleep(Duration::from_millis(25)).await; }
        }).await.map_err(|_| io::Error::other("Local dashboard cleanup timed out; host stopped"))?;
        Ok(true)
    }

    pub(super) fn client_enabled(&self) -> bool { self.client_enabled.load(Ordering::Acquire) }

    /// The owner may pause admission without deleting credentials. No
    /// active local or client work is interrupted by changing the focus.
    pub(super) fn set_client_enabled(&self, enabled: bool) -> Result<(), (StatusCode, &'static str)> {
        let active = self.active.try_write().map_err(|_| (StatusCode::CONFLICT, "Wait for the current dashboard operation"))?;
        let view = active.as_ref().ok_or((StatusCode::CONFLICT, "Device transition in progress"))?;
        if enabled {
            self.client_enabled.store(true, Ordering::Release);
            return Ok(());
        }
        let _admission = view.app.context_admission.try_lock()
            .map_err(|_| (StatusCode::CONFLICT, "Wait for the current execution admission"))?;
        if view.app.task.borrow().busy() || view.app.task.borrow().active_delegation_count() != 0 {
            return Err((StatusCode::CONFLICT, "Finish or stop active work before pausing the client"));
        }
        self.client_enabled.store(false, Ordering::Release);
        if let Some(compute) = &view.app.compute {
            view.app.task.send_modify(Snapshot::close);
            compute.link.close();
        }
        Ok(())
    }

    pub(super) async fn install_remote(&self, app: Arc<App>) -> io::Result<()> {
        let view = View::new(app)?;
        let mut active = self.active.write().await;
        if active.is_some() { return Err(io::Error::other("Dashboard execution scope already active")); }
        *active = Some(view);
        Ok(())
    }

    pub(super) async fn remove_remote(&self, app: &Arc<App>) -> io::Result<()> {
        let mut active = self.active.write().await;
        if !active.as_ref().is_some_and(|view| Arc::ptr_eq(&view.app, app)) {
            return Err(io::Error::other("Dashboard execution scope changed unexpectedly"));
        }
        // Drop router-owned App references before the existing epoch drain.
        *active = None;
        Ok(())
    }

    pub(super) async fn status(&self) -> (Option<String>, Option<&'static str>) {
        let active = self.active.read().await;
        active.as_ref().map_or((None, None), |view| (Some(view.epoch.clone()), Some(view.scope())))
    }

    /// Deliberately small network view; no App snapshot, local projects,
    /// chat history, paths, command log, owner settings or mutable routes.
    pub(super) async fn network_overview(&self) -> Option<Value> {
        let active = self.active.read().await;
        let view = active.as_ref()?;
        if view.app.task.borrow().closed() { return None; }
        let metrics = view.app.metrics.lock().await.sample().await;
        let (busy, tasks) = {
            let state = view.app.task.borrow();
            (state.busy(), state.active_delegation_count())
        };
        let names = |values: Option<&[String]>| values.map(|values| values.iter().take(128)
            .map(|name| name.chars().take(160).collect::<String>()).collect::<Vec<_>>());
        let ollama = names(metrics.installed_models());
        let strata = {
            let cache = view.app.catalog_cache.lock().await;
            names(cache.names(super::providers::Provider::RustingStrata))
        };
        let projects = view.app.compute.as_ref().map(|compute| {
            let roots = compute.roots.read().expect("compute roots");
            roots.values().take(64).map(|root| root.name.chars().take(160).collect::<String>()).collect::<Vec<_>>()
        });
        Some(json!({
            "hardware": metrics.hardware_summary(), "busy": busy, "active_tasks": tasks,
            "ollama_models": ollama, "rustingstrata_cached_models": strata,
            "client_projects": projects
        }))
    }

    pub(super) async fn request(&self, mut request: Request) -> Response {
        // Hold the view for the full request, so a local scope cannot be
        // retired while a handler is still admitting a mutation.
        let active = self.active.read().await;
        let Some(view) = active.as_ref() else { return StatusCode::SERVICE_UNAVAILABLE.into_response(); };
        if request.headers().get("x-lyra-dashboard-epoch").and_then(|value| value.to_str().ok()) != Some(view.epoch.as_str()) {
            return (StatusCode::CONFLICT, "Dashboard device changed; refresh without replaying the request").into_response();
        }
        if view.app.task.borrow().closed() { return StatusCode::SERVICE_UNAVAILABLE.into_response(); }
        let path = request.uri().path().to_owned();
        let get = request.method() == Method::GET;
        if !get && request.method() != Method::POST { return StatusCode::METHOD_NOT_ALLOWED.into_response(); }
        if matches!(path.as_str(), "/mcp" | "/shutdown" | "/events")
            || (!get && path.starts_with("/devices/runtime/")) {
            return StatusCode::FORBIDDEN.into_response();
        }
        if get && path == "/dashboard/snapshot" {
            let Ok(mut snapshot) = serde_json::to_value(&*view.app.task.borrow()) else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            snapshot["ui_revision"] = json!(super::assets::revision());
            return Json(snapshot).into_response();
        }
        if get && path == "/dashboard/local-projects" && view.app.compute.is_some() {
            let directory = self.data.join("projects");
            return match tokio::task::spawn_blocking(move || projects::Store::new(directory).catalog_summary()).await {
                Ok(Ok(catalog)) => Json(catalog).into_response(),
                Ok(Err(error)) => error.into_response(),
                Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
        }
        if let Some(compute) = &view.app.compute {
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
        match view.router.clone().oneshot(request).await {
            Ok(response) => response,
            Err(error) => match error {},
        }
    }
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        if let Some(view) = self.active.get_mut().as_ref() {
            view.app.task.send_modify(Snapshot::close);
        }
    }
}
