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
mod pairing;
mod paired_host;
mod paired_metrics;
mod paired_engines;
mod paired_host_ui;
mod owner_http;
mod paired_client;
mod remote_workspaces;
mod remote_fs;
mod node_approval;
mod node_access;
mod context_policy;
mod execution;
mod mcp;
mod tool_output;
mod model_inspection;
mod mcp_servers;
mod models;
mod node;
mod workspace_policy;
mod sandbox;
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

pub(super) fn standalone_client_main() -> std::io::Result<()> {
    paired_client::main()
}

pub(super) fn serve_node(root: &std::path::Path, native_checks: bool, output_dirs: Vec<PathBuf>) -> std::io::Result<()> {
    node::serve(root, native_checks, output_dirs)
}

pub(super) fn serve_saved_node() -> std::io::Result<()> {
    let admission = node_access::Admission::capture()?;
    let profile = devices::load_node_for_start(&crate::data_directory())?;
    node::serve_roots(profile.workspaces(), true, admission)
}

pub(super) fn run_compute_worker(plan: &std::path::Path) -> std::io::Result<i32> {
    compute_worker::run_windows_helper(plan)
}

pub(super) async fn probe_node(alias: &str) -> std::io::Result<()> {
    node::probe(alias).await
}

pub(super) async fn check_compute_profile() -> std::io::Result<()> {
    devices::check_compute_profile().await
}

pub(super) async fn serve(mut options: Options) -> std::io::Result<()> {
    let supervisor = options.internal_supervisor_dir.take().map(launcher_control::Supervisor::new).transpose()?;
    let data = std::path::absolute(crate::data_directory())?;
    std::fs::create_dir_all(&data)?;
    // Normal and compute servers share model state. Prevent concurrent
    // instances and accidental exposure of a second, unrestricted listener.
    let server_lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(data.join("server.lock"))?;
    server_lock.try_lock().map_err(|error| std::io::Error::other(format!("Another Lyra server is active: {error}")))?;
    let _server_lock = server_lock;
    if options.paired_listen.is_some() {
        return paired_host::serve(options, data).await;
    }
    let launch = devices::ComputeLaunch::from_options(&options, &data)?;
    let compute_requested = launch.is_some();
    // Defense in depth: never bind the protected service to a LAN address
    // even if future callers bypass CLI argument conflicts.
    if compute_requested && options.lan_ip.is_some() {
        return Err(std::io::Error::other("Compute-only cannot enable LAN telemetry"));
    }
    let tunnel_config = launch.as_ref().and_then(|launch| launch.tunnel.as_ref()
        .map(|tunnel| (launch.alias.clone(), tunnel.clone())));
    let start_rustingstrata = launch.as_ref().is_some_and(|launch| launch.start_rustingstrata);
    let native_policy = if options.native_command_sandbox {
        Some(sandbox::Policy::local(options.windows_sandbox_codex.clone().zip(options.windows_sandbox_home.clone()))?)
    } else { None };
    std::sync::LazyLock::force(&ai_settings::AI_SETTINGS);
    if options.lan_ip.is_some_and(|ip| !ip.is_private()) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "LAN IP must be a private IPv4 address"));
    }
    let port = options.port.unwrap_or(if compute_requested { 8788 } else { 8787 });
    if (compute_requested && port != 8788) || (!compute_requested && port == 8788) {
        return Err(std::io::Error::other("Port 8788 is reserved for compute-only mode"));
    }
    let listener = TcpListener::bind((
        if options.lan_ip.is_some() { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST },
        port,
    )).await?;
    let lan_host = options.lan_ip.map(|ip| format!("{ip}:{}", listener.local_addr().expect("bound listener").port()));
    let host = format!("127.0.0.1:{}", listener.local_addr()?.port());
    // Persist the binding separately from normal local projects. A restart
    // without compute mode cannot run remote jobs against desktop files.
    let (project_store, compute, _compute_lock) = if let Some(launch) = launch {
        use std::{fs, io::{self, Write}};
        let devices::ComputeLaunch { alias, root, roots: active, runtime: pi_runtime, token, .. } = launch;
        let directory = data.join("compute-projects");
        fs::create_dir_all(&directory)?;
        let lock = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .open(directory.join("server.lock"))?;
        lock.try_lock().map_err(|error| io::Error::other(format!("Compute-only server already active: {error}")))?;
        let binding = serde_json::json!({"alias": alias, "root": root});
        let path = directory.join("binding.json");
        match fs::read(&path) {
            Ok(bytes) => {
                let saved: serde_json::Value = serde_json::from_slice(&bytes)?;
                if saved != binding {
                    return Err(io::Error::other("Compute workspace binding changed; refusing to reuse saved tasks"));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if directory.join("projects.json").exists() {
                    return Err(io::Error::other("Compute catalog exists without its binding"));
                }
                let mut file = tempfile::NamedTempFile::new_in(&directory)?;
                file.write_all(&serde_json::to_vec(&binding)?)?;
                file.persist_noclobber(&path).map_err(|error| error.error)?;
            }
            Err(error) => return Err(error),
        }
        let store = projects::Store::new(directory);
        let roots = remote_workspaces::reconcile(&data.join("compute-projects"), &store, &alias, &root, &active)?;
        let compute = node::Compute { alias, roots: std::sync::RwLock::new(roots), token, paired: None, slot: Mutex::default(), pi_runtime };
        println!("Configured compute Pi isolation: {}", compute.pi_isolation());
        (store, Some(compute), Some(lock))
    } else {
        (projects::Store::new(data.join("projects")), None, None)
    };
    let preferred_model = options.model.clone();
    let quality_file = if compute_requested { data.join("compute-projects/delegation-quality.json") }
        else { data.join("delegation-quality.json") };
    let engines = EngineServices::new(&data);
    let app = build_app(&options, data, host, lan_host, compute, project_store, native_policy, quality_file, &engines)?;
    let managed_tunnel = match tunnel_config {
        Some((node, tunnel)) => Some(devices::ManagedTunnel::start(node, tunnel).await?),
        None => None,
    };
    if start_rustingstrata {
        let store = app.clone();
        tokio::task::spawn_blocking(move || store.strata_models.start_configured())
            .await.map_err(std::io::Error::other)??;
    }
    if let Err((_, error)) = app.projects.recover_tasks() {
        eprintln!("Could not recover project tasks: {error}");
    }
    // Build the protected surface from MCP alone, rather than registering
    // all administrative endpoints and depending solely on middleware.
    let router = if compute_requested {
        mcp::routes()
    } else {
        assets::routes()
            .merge(runtime::routes())
            .merge(devices::routes())
            .merge(resources::routes())
            .merge(runtime_profiles::routes())
            .merge(delegation_quality::routes())
            .merge(models::routes())
            .merge(ollama_service::routes())
            .merge(rustingstrata::routes())
            .merge(ai_settings::routes())
            .merge(mcp::routes())
            .merge(mcp_servers::routes())
            .merge(sessions::routes())
            .merge(commands::routes())
            .merge(skills::routes())
            .merge(agents::routes())
            .merge(projects::routes())
    }
    .layer(middleware::from_fn_with_state(app.clone(), local_only))
    .with_state(app.clone());

    if app.compute.is_some() {
        println!("Compute-only MCP: {}/mcp (loopback only; dashboard disabled)", app.origin);
    } else {
        println!("Dashboard: {}", app.origin);
    }
    if let Some(host) = &app.lan_host {
        println!("LAN read-only telemetry (unauthenticated): http://{host}/metrics");
    }
    if let Some(supervisor) = &supervisor {
        if let Err(error) = supervisor.ready(app.compute.is_some(), port, managed_tunnel.is_some()) {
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
        result = devices::ManagedTunnel::supervise(managed_tunnel, supervisor.as_ref()) => result,
        result = launcher_control::Supervisor::wait(supervisor.as_ref()) => result,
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
    let remote_lan = app.lan_host.is_some() && !peer.is_some_and(|ip| ip.is_loopback());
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
    // This is a separate capability surface even for loopback callers:
    // an SSH tunnel must never expose desktop admin or command routes.
    if let Some(compute) = &app.compute {
        if request.uri().path() != "/mcp" {
            return StatusCode::FORBIDDEN.into_response();
        }
        let authorization = request.headers().get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
        if !compute.authorized(authorization) {
            return (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")]).into_response();
        }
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
    if !valid_host || !valid_origin {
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
