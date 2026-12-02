mod agents;
mod ai_settings;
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

use std::{net::Ipv4Addr, path::PathBuf, sync::Arc};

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

struct App {
    host: String,
    lan_host: Option<String>,
    compute: Option<node::Compute>,
    device_setup: Mutex<()>,
    origin: String,
    task: watch::Sender<run::Snapshot>,
    metrics: Mutex<telemetry::Cache>,
    catalog_cache: Mutex<runtime::CatalogCache>,
    context_admission: Mutex<()>,
    resources: resources::Store,
    runtime_profiles: runtime_profiles::Store,
    delegation_quality: delegation_quality::Store,
    ram: Mutex<ram::Cache>,
    startup_log: Option<PathBuf>,
    pi_agent_dir: Option<PathBuf>,
    benchmarks: benchmark::Store,
    strata_benchmarks: benchmark::Store,
    sessions: std::sync::Mutex<sessions::History>,
    commands: std::sync::Mutex<commands::State>,
    skills: skills::Store,
    project_models: ai_settings::ProjectModelStore,
    mcp_servers: mcp_servers::Store,
    agents_file: PathBuf,
    projects: projects::Store,
    folder_picker: Mutex<()>,
    command_slot: Mutex<()>,
    strata_models: Arc<rustingstrata::Models>,
    ollama_service: Arc<ollama_service::Service>,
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
    if options.paired_listen.is_some() {
        return paired_host::serve(options, data, supervisor).await;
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
    let listener = TcpListener::bind((
        if options.lan_ip.is_some() { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST },
        port,
    )).await?;
    let lan_host = options.lan_ip.map(|ip| format!("{ip}:{}", listener.local_addr().expect("bound listener").port()));
    let host = format!("127.0.0.1:{}", listener.local_addr()?.port());
    let project_store = projects::Store::new(data.join("projects"));
    let preferred_model = options.model.clone();
    let quality_file = data.join("delegation-quality.json");
    let engines = EngineServices::new(&data);
    let app = build_app(&options, data, host, lan_host, None, project_store, native_policy, quality_file, &engines)?;
    if let Err((_, error)) = app.projects.recover_tasks() {
        eprintln!("Could not recover project tasks: {error}");
    }
    let router = assets::routes()
        .merge(dashboard_api_routes())
        .merge(mcp::routes())
        .merge(launcher_control::routes(supervisor.clone()))
    .layer(middleware::from_fn_with_state(app.clone(), local_only))
    .with_state(app.clone());

    println!("Dashboard: {}", app.origin);
    if let Some(host) = &app.lan_host {
        println!("LAN read-only telemetry (unauthenticated): http://{host}/metrics");
    }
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
    sampler.abort();
    cleanup.abort();
    dispatch.abort();
    model_discovery.abort();
    app.task.send_modify(run::Snapshot::close);
    app.strata_models.shutdown();
    app.ollama_service.shutdown();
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
        .merge(rustingstrata::routes())
        .merge(ai_settings::routes())
        .merge(mcp_servers::routes())
        .merge(sessions::routes())
        .merge(commands::routes())
        .merge(skills::routes())
        .merge(agents::routes())
        .merge(projects::routes())
}

// Only provider process ownership is shared across paired epochs. Never
// share App, its task snapshot, project catalog or workspace authority.
struct EngineServices {
    strata: Arc<rustingstrata::Models>,
    ollama: Arc<ollama_service::Service>,
}

impl EngineServices {
    fn new(data: &std::path::Path) -> Self {
        Self {
            strata: Arc::new(rustingstrata::Models::new(data.to_path_buf())),
            ollama: Arc::new(ollama_service::Service::new(data.to_path_buf())),
        }
    }

    fn shutdown(&self) {
        self.strata.shutdown();
        self.ollama.shutdown();
    }
}

// The ordinary and paired compute hosts share the same execution engine,
// models, settings and protected Pi admission. Only catalog and transport differ.
fn build_app(
    options: &Options,
    data: PathBuf,
    host: String,
    lan_host: Option<String>,
    compute: Option<node::Compute>,
    project_store: projects::Store,
    native_policy: Option<sandbox::Policy>,
    quality_file: PathBuf,
    engines: &EngineServices,
) -> std::io::Result<Arc<App>> {
    let skills = skills::Store::new(data.join("skills"));
    let agents_file = data.join("AGENTS.md");
    agents::install_default(&agents_file)?;
    skills.install_defaults()?;
    Ok(Arc::new(App {
        origin: format!("http://{host}"),
        host,
        lan_host,
        compute,
        device_setup: Mutex::default(),
        task: watch::channel(run::Snapshot::new(options.model.clone())).0,
        metrics: Mutex::default(),
        catalog_cache: Mutex::new(runtime::CatalogCache::load(data.join("model-catalog.json"))),
        context_admission: Mutex::default(),
        resources: resources::Store::load(data.join("resource-settings.json"))?,
        runtime_profiles: runtime_profiles::Store::load(data.join("runtime-profiles.json"))?,
        // Project/session IDs are only unique within their own catalog.
        // Mixing local and remote observations permits cross-catalog feedback.
        delegation_quality: delegation_quality::Store::load(
            quality_file
        )?,
        ram: Mutex::default(),
        startup_log: options.startup_log.clone(),
        pi_agent_dir: options.pi_agent_dir.clone(),
        strata_benchmarks: benchmark::Store::for_rustingstrata(options.benchmark_file.as_deref()),
        benchmarks: benchmark::Store::new(options.benchmark_file.clone()),
        sessions: std::sync::Mutex::default(),
        commands: std::sync::Mutex::new(commands::State::new(
            crate::data_directory().join("command-mode.json"),
        ).with_native_sandbox(native_policy)),
        skills,
        project_models: ai_settings::ProjectModelStore::load(data.join("project-models.json"))?,
        mcp_servers: mcp_servers::Store::new(data.join("mcp-servers.json")),
        agents_file,
        projects: project_store,
        folder_picker: Mutex::default(),
        command_slot: Mutex::default(),
        strata_models: engines.strata.clone(),
        ollama_service: engines.ollama.clone(),
    }))
}

async fn discover_startup_models(app: Arc<App>, preferred: Option<String>) {
    let Ok(Some(names)) = tokio::task::spawn_blocking(ollama::installed_models).await else {
        return;
    };
    apply_ollama_catalog(app, preferred, names).await;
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
    // Never use Host/Origin as proof of the caller's location. Legacy LAN
    // access is telemetry-only; no remote mutations, project data, or MCP.
    let peer = request.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|peer| peer.0.ip());
    if !peer.is_some_and(|ip| ip.is_loopback()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let remote_lan = false;
    if remote_lan {
        // The listener binds all IPv4 interfaces in LAN mode. Do not treat
        // public/VPN-routed Internet peers as LAN clients just because Host
        // matches. Missing peer information is denied as well.
        let private_peer = matches!(peer, Some(std::net::IpAddr::V4(ip)) if ip.is_private());
        if !private_peer || request.method() != axum::http::Method::GET
            || !matches!(request.uri().path(), "/metrics" | "/ram") {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    // The paired host does not mount this router. Fail closed if that
    // invariant is accidentally violated by future callers.
    if app.compute.is_some() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let host = request.headers().get(header::HOST).and_then(|value| value.to_str().ok());
    let valid_host = host.is_some_and(|host| host == app.host || app.lan_host.as_deref() == Some(host));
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
    // LAN never enters the dashboard telemetry handlers, which also
    // refresh model catalogs and return private application details.
    let mut response = if remote_lan {
        runtime::lan_telemetry(&app, request.uri().path()).await
    } else {
        next.run(request).await
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}
