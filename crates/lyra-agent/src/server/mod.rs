mod agents;
mod ai_settings;
#[cfg_attr(feature = "react-ui", path = "assets_react.rs")]
mod assets;
mod benchmark_runner;
mod benchmark_v5;
mod commands;
mod compute_inference;
mod compute_worker;
mod devices;
mod launcher_control;
mod managed_runtime;
mod paired_dashboard;
mod paired_host;
mod paired_metrics;
mod paired_engines;
mod paired_host_ui;
mod remote_workspaces;
mod context_policy;
mod execution;
mod mcp;
mod tool_output;
mod model_inspection;
mod mcp_servers;
mod models;
mod node;
mod ollama_service;
mod engine_startup;
mod pi;
mod projects;
mod providers;
mod runtime;
mod resources;
mod runtime_profiles;
mod delegation_quality;
mod rustingstrata;
mod sessions;
mod skills;

use std::{net::Ipv4Addr, path::PathBuf, sync::{Arc, Weak}};

use axum::{
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use tokio::{
    net::TcpListener,
    sync::{Mutex, watch},
};

use crate::{Options, benchmark, ollama, ram, run, telemetry};
use lyra_workspace::sandbox;

// The local app and an authenticated remote workspace keep independent
// project IDs, task snapshots and execution authority. Physical engines and
// their preferences belong to the process, not to a connection.
struct App {
    host: String,
    lan_host: Option<String>,
    compute: Option<node::Compute>,
    origin: String,
    task: watch::Sender<run::Snapshot>,
    delegation_quality: delegation_quality::Store,
    startup_log: Option<PathBuf>,
    pi_agent_dir: Option<PathBuf>,
    sessions: std::sync::Mutex<sessions::History>,
    commands: std::sync::Mutex<commands::State>,
    projects: projects::Store,
    folder_picker: Mutex<()>,
    command_slot: Mutex<()>,
    shared: Arc<Shared>,
    queue_ready: std::sync::atomic::AtomicBool,
}

struct Shared {
    engine_startup_file: PathBuf,
    device_setup: Mutex<()>,
    metrics: Mutex<telemetry::Cache>,
    catalog_cache: Mutex<runtime::CatalogCache>,
    context_admission: Mutex<()>,
    resources: resources::Store,
    runtime_profiles: runtime_profiles::Store,
    ram: Mutex<ram::Cache>,
    benchmarks: benchmark::Store,
    strata_benchmarks: benchmark::Store,
    skills: skills::Store,
    project_models: ai_settings::ProjectModelStore,
    mcp_servers: mcp_servers::Store,
    agents_file: PathBuf,
    strata_models: Arc<rustingstrata::Models>,
    ollama_service: Arc<ollama_service::Service>,
    scopes: std::sync::Mutex<Vec<Weak<App>>>,
    fifo: Arc<projects::queue::Order>,
}

impl std::ops::Deref for App {
    type Target = Shared;
    fn deref(&self) -> &Shared { &self.shared }
}

impl App {
    // All conflicting engine admissions hold the shared context_admission
    // mutex until they reserve their own snapshot. A disconnected scope
    // stays busy until its last detached worker has actually drained.
    fn other_scope_busy(&self) -> bool {
        self.shared.scopes.lock().expect("scope registry").iter()
            .filter_map(Weak::upgrade)
            .any(|app| !std::ptr::eq(self, app.as_ref()) && {
                let state = app.task.borrow();
                state.busy() || state.active_delegation_count() != 0
            })
    }

    fn other_scope_present(&self) -> bool {
        self.shared.scopes.lock().expect("scope registry").iter()
            .filter_map(Weak::upgrade)
            .any(|app| !std::ptr::eq(self, app.as_ref()))
    }

    // Only aggregate physical activity across authorization domains.
    // Never export another scope's task IDs, names, prompts or history.
    fn global_activity(&self) -> (usize, bool) {
        self.shared.scopes.lock().expect("scope registry").iter()
            .filter_map(Weak::upgrade)
            .fold((0usize, false), |(count, busy), app| {
                let state = app.task.borrow();
                (count.saturating_add(state.active_delegation_count()), busy || state.busy())
            })
    }

    fn any_parallel(&self) -> bool {
        self.shared.scopes.lock().expect("scope registry").iter()
            .filter_map(Weak::upgrade)
            .any(|app| app.task.borrow().active_delegation_count() > 1)
    }
}

pub(super) fn run_compute_worker(plan: &std::path::Path) -> std::io::Result<i32> {
    compute_worker::run_windows_helper(plan)
}

pub(super) async fn serve(mut options: Options) -> std::io::Result<()> {
    let supervisor = options.internal_supervisor_dir.take().map(launcher_control::Supervisor::new).transpose()?.map(Arc::new);
    let data = std::path::absolute(crate::data_directory())?;
    std::fs::create_dir_all(&data)?;
    // Normal and compute servers share model state. Prevent concurrent
    // instances and accidental exposure of a second, unrestricted listener.
    let server_lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(data.join("server.lock"))?;
    server_lock.try_lock().map_err(|error| std::io::Error::other(format!("Another Lyra server is active: {error}")))?;
    let _server_lock = server_lock;
    if options.install_pi_runtime {
        if !managed_runtime::supported() {
            return Err(std::io::Error::other("Managed Pi installation is Windows-only"));
        }
        if let Some(installed) = managed_runtime::ensure_selected(true).await? {
            println!("Using managed Pi {}", installed.version);
        }
    }
    let native_policy = if options.native_command_sandbox {
        Some(sandbox::Policy::local(options.windows_sandbox_codex.clone().zip(options.windows_sandbox_home.clone()))?)
    } else { None };
    std::sync::LazyLock::force(&ai_settings::AI_SETTINGS);
    if options.lan_ip.is_some() {
        return Err(std::io::Error::other("Legacy unauthenticated LAN telemetry is retired; use Compute device settings"));
    }
    let port = options.port.unwrap_or(8787);
    if port == 8788 {
        return Err(std::io::Error::other("Port 8788 was reserved for retired SSH compute mode; choose another port"));
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let lan_host = None;
    let host = format!("127.0.0.1:{}", listener.local_addr()?.port());
    let project_store = projects::Store::new(data.join("projects"));
    let preferred_model = options.model.clone();
    let quality_file = data.join("delegation-quality.json");
    let shared = Shared::new(&options, &data)?;
    let app = build_app(&options, data.clone(), host, lan_host, None, project_store, native_policy, quality_file, &shared)?;
    match app.projects.recover_tasks() {
        Ok(()) => app.queue_ready.store(true, std::sync::atomic::Ordering::Release),
        Err((_, error)) => eprintln!("Could not recover project tasks; local queue disabled until restart: {error}"),
    }
    // Launch configured engines before accepting paired or local work.
    engine_startup::launch(&app).await;
    let access = Arc::new(paired_host::Access::new(options.clone(), data, app.clone()));
    access.restore().await;
    let router = assets::routes()
        .merge(dashboard_api_routes())
        .merge(mcp::routes())
        .merge(paired_host_ui::routes(access.clone()))
        .merge(launcher_control::routes(supervisor.clone()))
    .layer(middleware::from_fn_with_state(app.clone(), local_only))
    .with_state(app.clone());

    println!("Dashboard: {}", app.origin);
     if let Some(supervisor) = &supervisor {
        if let Err(error) = supervisor.ready("dashboard", port, None) {
            app.strata_models.shutdown();
            app.ollama_service.shutdown();
            return Err(error);
        }
    }
    let dispatch = tokio::spawn(projects::queue::dispatch(app.clone()));
    let model_discovery = tokio::spawn(discover_startup_models(app.clone(), preferred_model));
    let cleanup = tokio::spawn(models::clean_context_profiles(app.clone()));
    let sampler = tokio::spawn(runtime_profiles::sample_active(app.clone()));
    let result = tokio::select! {
        result = axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()) => result,
        result = tokio::signal::ctrl_c() => result,
        result = launcher_control::Supervisor::wait(supervisor.as_deref()) => result,
    };
    app.task.send_modify(run::Snapshot::close);
    access.shutdown().await;
    sampler.abort();
    cleanup.abort();
    dispatch.abort();
    model_discovery.abort();
    shared.shutdown();
    result
}

// Common owner dashboard API. The paired adapter separately authenticates
// owner requests and restricts project operations to the active scope.
fn dashboard_api_routes() -> axum::Router<Arc<App>> {
    runtime::routes()
        .merge(devices::routes())
        .merge(resources::routes())
        .merge(runtime_profiles::routes())
        .merge(delegation_quality::routes())
        .merge(models::routes())
        .merge(ollama_service::routes())
        .merge(engine_startup::routes())
        .merge(rustingstrata::routes())
        .merge(ai_settings::routes())
        .merge(mcp_servers::routes())
        .merge(sessions::routes())
        .merge(commands::routes())
        .merge(skills::routes())
        .merge(agents::routes())
        .merge(projects::routes())
}

impl Shared {
    fn new(options: &Options, data: &std::path::Path) -> std::io::Result<Arc<Self>> {
        let skills = skills::Store::new(data.join("skills"));
        let agents_file = data.join("AGENTS.md");
        agents::install_default(&agents_file)?;
        skills.install_defaults()?;
        Ok(Arc::new(Self {
            engine_startup_file: data.join("engine-startup.json"),
            device_setup: Mutex::default(),
            metrics: Mutex::default(),
            catalog_cache: Mutex::new(runtime::CatalogCache::load(data.join("model-catalog.json"))),
            context_admission: Mutex::default(),
            resources: resources::Store::load(data.join("resource-settings.json"))?,
            runtime_profiles: runtime_profiles::Store::load(data.join("runtime-profiles.json"))?,
            ram: Mutex::default(),
            strata_benchmarks: benchmark::Store::for_rustingstrata(options.benchmark_file.as_deref()),
            benchmarks: benchmark::Store::new(options.benchmark_file.clone()),
            skills,
            project_models: ai_settings::ProjectModelStore::load(data.join("project-models.json"))?,
            mcp_servers: mcp_servers::Store::new(data.join("mcp-servers.json")),
            agents_file,
            strata_models: Arc::new(rustingstrata::Models::new(data.to_path_buf())),
            ollama_service: Arc::new(ollama_service::Service::new(data.to_path_buf())),
            scopes: Default::default(),
            fifo: Arc::new(projects::queue::Order::load(data.join("queue-order.json"))?),
        }))
    }

    fn shutdown(&self) {
        self.strata_models.shutdown();
        self.ollama_service.shutdown();
    }
}

fn build_app(
    options: &Options,
    data: PathBuf,
    host: String,
    lan_host: Option<String>,
    compute: Option<node::Compute>,
    project_store: projects::Store,
    native_policy: Option<sandbox::Policy>,
    quality_file: PathBuf,
    shared: &Arc<Shared>,
) -> std::io::Result<Arc<App>> {
    let app = Arc::new(App {
        origin: format!("http://{host}"),
        host,
        lan_host,
        compute,
        task: watch::channel(run::Snapshot::new(options.model.clone())).0,
        // Project/session IDs are only unique within their own catalog.
        delegation_quality: delegation_quality::Store::load(quality_file)?,
        startup_log: options.startup_log.clone(),
        pi_agent_dir: options.pi_agent_dir.clone(),
        sessions: std::sync::Mutex::default(),
        commands: std::sync::Mutex::new(commands::State::new(
            data.join("command-mode.json"),
        ).with_native_sandbox(native_policy)),
        projects: project_store.with_fifo(shared.fifo.clone()),
        folder_picker: Mutex::default(),
        command_slot: Mutex::default(),
        shared: shared.clone(),
        queue_ready: Default::default(),
    });
    let mut scopes = shared.scopes.lock().expect("scope registry");
    scopes.retain(|scope| scope.strong_count() != 0);
    scopes.push(Arc::downgrade(&app));
    Ok(app)
}

async fn discover_startup_models(app: Arc<App>, preferred: Option<String>) {
    // A managed Ollama may still be opening its API after autostart.
    for _ in 0..55 {
        if app.task.borrow().closed() { return; }
        let store = app.clone();
        let Ok((names, managed)) = tokio::task::spawn_blocking(move || {
            (ollama::installed_models(), store.ollama_service.managed_running().unwrap_or(false))
        }).await else { return; };
        if let Some(names) = names {
            apply_ollama_catalog(app, preferred, names).await;
            return;
        }
        if !managed { return; }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

async fn apply_ollama_catalog(app: Arc<App>, preferred: Option<String>, names: Vec<String>) {
    let preferred_tag = preferred.as_ref().map(|name| format!("{name}:latest"));
    let model = names.iter().find(|name| {
        preferred.iter().chain(&preferred_tag).any(|candidate| name.eq_ignore_ascii_case(candidate))
    }).or_else(|| names.first());
    if let Some(model) = model {
        app.task.send_if_modified(|snapshot| {
            snapshot.model() == preferred.as_deref()
                && snapshot.model() != Some(model.as_str())
                && snapshot.select_model(model.clone())
        });
    }
    runtime::register_benchmarks(app, names).await;
}

async fn local_only(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    // Never use Host/Origin as proof of the caller's location. The
    // ordinary dashboard is loopback-only; network viewing has its own router.
    let peer = request.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|peer| peer.0.ip());
    if !peer.is_some_and(|ip| ip.is_loopback()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    // Only the ordinary local App may mount this router. Remote RPC has
    // its own authenticated dispatcher and never reaches owner HTTP.
    if app.compute.is_some() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let host = request.headers().get(header::HOST).and_then(|value| value.to_str().ok());
    let valid_host = host == Some(app.host.as_str());
    let expected_origin = host.map(|host| format!("http://{host}"));
    let origin = request.headers().get(header::ORIGIN);
    let valid_origin = if request.uri().path() == "/mcp" {
        origin.is_none() || origin.is_some_and(|value| expected_origin.as_deref().is_some_and(|expected| value == expected))
    } else {
        request.method() != axum::http::Method::POST
            || origin.is_some_and(|value| expected_origin.as_deref().is_some_and(|expected| value == expected))
    };
    if !valid_host || !valid_origin || (request.uri().path().starts_with("/local/launcher")
        && (host != Some(app.host.as_str()) || origin.is_some_and(|value| expected_origin.as_deref().is_none_or(|expected| value != expected)))) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request.method() == axum::http::Method::POST
        && request.uri().path() != "/shutdown"
        && app.task.borrow().closed()
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(header::X_FRAME_OPTIONS, header::HeaderValue::from_static("DENY"));
    response.headers_mut().insert(header::X_CONTENT_TYPE_OPTIONS, header::HeaderValue::from_static("nosniff"));
    response
}
