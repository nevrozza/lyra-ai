mod agents;
mod ai_settings;
mod assets;
mod benchmark_v5;
mod commands;
mod compute_inference;
mod compute_worker;
mod devices;
mod launcher_control;
mod managed_runtime;
mod pairing;
mod remote_workspaces;
mod remote_fs;
mod node_approval;
mod node_access;
mod context_policy;
mod mcp;
mod model_inspection;
mod mcp_servers;
mod models;
mod node;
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
    strata_models: rustingstrata::Models,
    ollama_service: ollama_service::Service,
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
    let mut tunnel_config = None;
    let mut saved_roots = None;
    if options.compute_saved {
        let data = std::path::absolute(crate::data_directory())?;
        let profile = devices::load_for_start(&data)?;
        if profile.auto_tunnel { tunnel_config = Some((profile.alias.clone(), profile.tunnel_alias.clone())); }
        saved_roots = Some(profile.active_roots());
        options.compute_node = Some(profile.alias);
        options.compute_root = Some(profile.root);
        options.compute_token_file = Some(devices::token_path(&data));
        options.compute_pi_runtime = Some(profile.pi_runtime);
        options.compute_pi_entry = Some(profile.pi_entry);
        options.compute_start_rustingstrata = profile.start_rustingstrata;
    }
    let native_policy = if options.native_command_sandbox {
        Some(sandbox::Policy::local(options.windows_sandbox_codex.zip(options.windows_sandbox_home))?)
    } else { None };
    std::sync::LazyLock::force(&ai_settings::AI_SETTINGS);
    if options.lan_ip.is_some_and(|ip| !ip.is_private()) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "LAN IP must be a private IPv4 address"));
    }
    let compute_requested = options.compute_node.is_some();
    let pi_runtime = match (options.compute_pi_runtime, options.compute_pi_entry) {
        (Some(root), Some(entry)) if compute_requested => Some(compute_worker::Runtime::new(root, entry)?),
        (None, None) if !compute_requested => None,
        (None, None) if options.compute_legacy_pi => {
            eprintln!("WARNING: legacy Compute-only Pi has no OS process isolation. Use only for trusted development.");
            None
        }
        _ => return Err(std::io::Error::other("Compute-only requires --compute-pi-runtime and --compute-pi-entry; --compute-legacy-pi explicitly opts out of process isolation")),
    };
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
    let data = std::path::absolute(crate::data_directory())?;
    std::fs::create_dir_all(&data)?;
    // Normal and compute servers share model state. Prevent concurrent
    // instances and accidental exposure of a second, unrestricted listener.
    let server_lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(data.join("server.lock"))?;
    server_lock.try_lock().map_err(|error| std::io::Error::other(format!("Another Lyra server is active: {error}")))?;
    let _server_lock = server_lock;
    // Persist the binding separately from normal local projects. A restart
    // without compute mode cannot run remote jobs against desktop files.
    let mut compute_lock = None;
    let (project_store, compute) = if let (Some(alias), Some(root), Some(token_file)) = (options.compute_node, options.compute_root, options.compute_token_file) {
        use std::{fs, io::{self, Write}};
        let token = fs::read_to_string(token_file)?.trim().to_owned();
        if !(32..=256).contains(&token.len()) || !token.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)) {
            return Err(io::Error::other("Compute-only requires a strong random bearer token (32-256 URL-safe ASCII characters)"));
        }
        let directory = data.join("compute-projects");
        fs::create_dir_all(&directory)?;
        let lock = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .open(directory.join("server.lock"))?;
        lock.try_lock().map_err(|error| io::Error::other(format!("Compute-only server already active: {error}")))?;
        compute_lock = Some(lock);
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
        let active = saved_roots.unwrap_or_else(|| vec![remote_workspaces::primary(root.clone())]);
        let roots = remote_workspaces::reconcile(&data.join("compute-projects"), &store, &alias, &root, &active)?;
        let compute = node::Compute { alias, roots, token, slot: Mutex::default(), pi_runtime };
        println!("Configured compute Pi isolation: {}", compute.pi_isolation());
        (store, Some(compute))
    } else {
        (projects::Store::new(data.join("projects")), None)
    };
    // Keep the OS lock alive for the entire server lifetime.
    let _compute_lock = compute_lock;
    let skills = skills::Store::new(data.join("skills"));
    let agents_file = data.join("AGENTS.md");
    agents::install_default(&agents_file)?;
    skills.install_defaults()?;
    let preferred_model = options.model;
    let app = Arc::new(App {
        origin: format!("http://{host}"),
        host,
        lan_host,
        compute,
        device_setup: Mutex::default(),
        task: watch::channel(run::Snapshot::new(preferred_model.clone())).0,
        metrics: Mutex::default(),
        catalog_cache: Mutex::new(runtime::CatalogCache::load(data.join("model-catalog.json"))),
        context_admission: Mutex::default(),
        resources: resources::Store::load(data.join("resource-settings.json"))?,
        runtime_profiles: runtime_profiles::Store::load(data.join("runtime-profiles.json"))?,
        delegation_quality: delegation_quality::Store::load(data.join("delegation-quality.json"))?,
        ram: Mutex::default(),
        startup_log: options.startup_log,
        pi_agent_dir: options.pi_agent_dir,
        strata_benchmarks: benchmark::Store::for_rustingstrata(options.benchmark_file.as_deref()),
        benchmarks: benchmark::Store::new(options.benchmark_file),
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
        strata_models: rustingstrata::Models::new(data.clone()),
        ollama_service: ollama_service::Service::new(data),
    });
    let mut managed_tunnel = match tunnel_config {
        Some((node, tunnel)) => Some(devices::start_tunnel(&node, &tunnel).await?),
        None => None,
    };
    if options.compute_start_rustingstrata {
        let store = app.clone();
        tokio::task::spawn_blocking(move || store.strata_models.start_configured())
            .await.map_err(std::io::Error::other)??;
    }
    if let Err((_, error)) = app.projects.recover_tasks() {
        eprintln!("Could not recover project tasks: {error}");
    }
    let router = assets::routes()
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
    let result = tokio::select! {
        result = axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()) => result,
        result = tokio::signal::ctrl_c() => result,
        result = devices::wait_tunnel(&mut managed_tunnel) => result,
        result = launcher_control::Supervisor::wait(supervisor.as_ref()) => result,
    };
    drop(managed_tunnel);
    cleanup.abort();
    dispatch.abort();
    model_discovery.abort();
    app.task.send_modify(run::Snapshot::close);
    app.strata_models.shutdown();
    app.ollama_service.shutdown();
    result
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
    if app.lan_host.is_some() {
        let local_peer = request.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .is_some_and(|peer| peer.0.ip().is_loopback());
        if !local_peer && (request.method() != axum::http::Method::GET
            || !matches!(request.uri().path(), "/metrics" | "/ram")) {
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
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}
