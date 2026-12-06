mod inference_admission;
mod comfyui_service;
mod generation_runtime;
mod paired_generation;
mod generation_workflows;
mod client_workflows;
mod executable_picker;
mod ai_settings;
mod assets;
mod benchmark_runner;
mod benchmark_v5;
mod compute_inference;
mod launcher_control;
mod paired_dashboard;
mod paired_host;
mod paired_metrics;
mod paired_text;
mod paired_engines;
mod paired_host_ui;
mod context_policy;
mod model_inspection;
mod models;
mod ollama_service;
mod engine_startup;
mod providers;
mod runtime;
mod resources;
mod runtime_profiles;
mod delegation_quality;
mod rustingstrata;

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

// One Compute App owns physical resources. Client owns all project work.
struct App {
    host: String,
    lan_host: Option<String>,
    origin: String,
    task: watch::Sender<run::Snapshot>,
    delegation_quality: delegation_quality::Store,
    startup_log: Option<PathBuf>,
    folder_picker: Mutex<()>,
    shared: Arc<Shared>,
}

struct Shared {
    engine_startup_file: PathBuf,
    metrics: Mutex<telemetry::Cache>,
    catalog_cache: Mutex<runtime::CatalogCache>,
    context_admission: Mutex<()>,
    inference_waiters: Mutex<()>,
    resources: resources::Store,
    runtime_profiles: runtime_profiles::Store,
    ram: Mutex<ram::Cache>,
    benchmarks: benchmark::Store,
    strata_benchmarks: benchmark::Store,
    project_models: ai_settings::ProjectModelStore,
    strata_models: Arc<rustingstrata::Models>,
    ollama_service: Arc<ollama_service::Service>,
    comfyui_service: comfyui_service::Service,
    generation_workflows: generation_workflows::Store,
    generation_slots: Arc<tokio::sync::Semaphore>,
}

impl std::ops::Deref for App {
    type Target = Shared;
    fn deref(&self) -> &Shared { &self.shared }
}

impl App {
    // All paired clients share one physical state, never separate project scopes.
    fn other_scope_busy(&self) -> bool { false }

    fn global_activity(&self) -> (usize, bool) {
        let state = self.task.borrow();
        (state.active_delegation_count(), state.busy())
    }

    fn any_parallel(&self) -> bool {
        self.task.borrow().active_delegation_count() > 1
    }
}

pub(super) async fn serve(mut options: Options) -> std::io::Result<()> {
    let supervisor = options.internal_supervisor_dir.take().map(launcher_control::Supervisor::new).transpose()?.map(Arc::new);
    let data = std::path::absolute(crate::data_directory())?;
    std::fs::create_dir_all(&data)?;
    let canonical_data = data.canonicalize()?;
    for name in ["settings", "models", "benchmarks", "connections", "logs", "startup"] {
        let path = data.join(name);
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&path) {
            Ok(()) => {},
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {},
            Err(error) => return Err(error),
        }
        let meta = std::fs::symlink_metadata(&path)?;
        if !meta.is_dir() || meta.file_type().is_symlink()
            || path.canonicalize()?.parent() != Some(canonical_data.as_path()) {
            return Err(std::io::Error::other("Unsafe Compute data subdirectory"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0
                || (name == "connections" && meta.mode() & 0o077 != 0) {
                return Err(std::io::Error::other("Unsafe Compute data subdirectory permissions"));
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(std::io::Error::other("Compute data subdirectory is a reparse point"));
            }
        }
    }
    // A single Compute process owns the physical engine state.
    let server_lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(data.join("startup/server.lock"))?;
    server_lock.try_lock().map_err(|error| std::io::Error::other(format!("Another Lyra server is active: {error}")))?;
    let _server_lock = server_lock;
    if options.lan_ip.is_some() {
        return Err(std::io::Error::other("Legacy unauthenticated LAN telemetry is retired; use Compute device settings"));
    }
    let port = options.port.unwrap_or(8786);
    if port == 8788 {
        return Err(std::io::Error::other("Port 8788 was reserved for retired SSH compute mode; choose another port"));
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let lan_host = None;
    let host = format!("127.0.0.1:{}", listener.local_addr()?.port());
    let preferred_model = options.model.clone();
    let quality_file = data.join("benchmarks/delegation-quality.json");
    let shared = Shared::new(&options, &data)?;
    let app = build_app(&options, host, lan_host, quality_file, &shared)?;
    // Launch configured engines before accepting paired inference.
    engine_startup::launch(&app).await;
    let access = Arc::new(paired_host::Access::new(options.clone(), data, app.clone()));
    access.restore().await;
    let router = assets::routes()
        .merge(dashboard_api_routes())
        .merge(paired_host_ui::routes(access.clone()))
        .merge(launcher_control::routes(supervisor.clone()))
    .layer(middleware::from_fn_with_state(app.clone(), local_only))
    .with_state(app.clone());

    println!("Dashboard: {}", app.origin);
     if let Some(supervisor) = &supervisor {
        if let Err(error) = supervisor.ready("dashboard", port, None) {
            app.strata_models.shutdown();
            app.ollama_service.shutdown();
            app.comfyui_service.shutdown();
            return Err(error);
        }
    }
    let model_discovery = tokio::spawn(discover_startup_models(app.clone(), preferred_model));
    let cleanup = tokio::spawn(models::clean_context_profiles(app.clone()));
    let warmup = tokio::spawn(models::warm_primary_on_start(app.clone()));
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
    warmup.abort();
    model_discovery.abort();
    shared.shutdown();
    result
}

// Compute owner dashboard exposes engine control and physical telemetry only.
// Client owns project and agent APIs; the mirror is mounted separately.
fn dashboard_api_routes() -> axum::Router<Arc<App>> {
    runtime::routes()
        .merge(resources::routes())
        .merge(runtime_profiles::routes())
        .merge(delegation_quality::routes())
        .merge(models::routes())
        .merge(ollama_service::routes())
        .merge(comfyui_service::routes())
        .merge(generation_workflows::routes())
        .merge(engine_startup::routes())
        .merge(rustingstrata::routes())
        .merge(ai_settings::routes())
}

impl Shared {
    fn new(options: &Options, data: &std::path::Path) -> std::io::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            engine_startup_file: data.join("settings/engine-startup.json"),
            metrics: Mutex::default(),
            catalog_cache: Mutex::new(runtime::CatalogCache::load(data.join("models/model-catalog.json"))),
            context_admission: Mutex::default(),
            inference_waiters: Mutex::default(),
            resources: resources::Store::load(data.join("settings/resource-settings.json"))?,
            runtime_profiles: runtime_profiles::Store::load(data.join("models/runtime-profiles.json"))?,
            ram: Mutex::default(),
            strata_benchmarks: benchmark::Store::for_rustingstrata(options.benchmark_file.as_deref()),
            benchmarks: benchmark::Store::new(options.benchmark_file.clone()),
            project_models: ai_settings::ProjectModelStore::load(data.join("models/project-models.json"))?,
            strata_models: Arc::new(rustingstrata::Models::new(data.to_path_buf())),
            ollama_service: Arc::new(ollama_service::Service::new(data.to_path_buf())),
            comfyui_service: comfyui_service::Service::new(data),
            generation_workflows: generation_workflows::Store::new(data.join("settings/generation-workflows.json")),
            generation_slots: Arc::new(tokio::sync::Semaphore::new(2)),
        }))
    }

    fn shutdown(&self) {
        self.strata_models.shutdown();
        self.ollama_service.shutdown();
        self.comfyui_service.shutdown();
    }
}

fn build_app(
    options: &Options,
    host: String,
    lan_host: Option<String>,
    quality_file: PathBuf,
    shared: &Arc<Shared>,
) -> std::io::Result<Arc<App>> {
    let app = Arc::new(App {
        origin: format!("http://{host}"),
        host,
        lan_host,
        task: watch::channel(run::Snapshot::new(options.model.clone())).0,
        // Project/session IDs are only unique within their own catalog.
        delegation_quality: delegation_quality::Store::load(quality_file)?,
        startup_log: options.startup_log.clone(),
        folder_picker: Mutex::default(),
        shared: shared.clone(),
    });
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
    let host = request.headers().get(header::HOST).and_then(|value| value.to_str().ok());
    let valid_host = host == Some(app.host.as_str());
    let expected_origin = host.map(|host| format!("http://{host}"));
    let origin = request.headers().get(header::ORIGIN);
    let valid_origin = request.method() != axum::http::Method::POST
        || origin.is_some_and(|value| expected_origin.as_deref().is_some_and(|expected| value == expected));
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
