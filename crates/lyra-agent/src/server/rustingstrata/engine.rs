use std::{
    fs, io,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::State as ExtractState,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use super::{App, HttpError, local_dashboard, storage_error};
use lyra_workspace::process_tree::ManagedChild;

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Settings {
    executable: Option<PathBuf>,
    directory: Option<PathBuf>,
    #[serde(default)]
    context_tokens: Option<u32>,
    #[serde(default)]
    backend: Option<String>,
    #[serde(default)]
    threads: Option<u32>,
    #[serde(default)]
    extra_args: String,
    #[serde(default)]
    performance_recovery: Option<bool>,
}

impl Settings {
    pub(super) fn load(data: &Path) -> io::Result<Self> {
        match fs::File::open(data.join("settings/rustingstrata.json")) {
            Ok(file) => Ok(serde_json::from_reader(file)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub(super) fn performance_recovery(&self) -> bool { self.performance_recovery.unwrap_or(true) }

    pub(super) fn context_tokens(&self) -> u32 {
        self.context_tokens.unwrap_or(super::CONTEXT_TOKENS)
    }

    // Only tuning flags are editable. Lyra owns the endpoint, catalog, process
    // and authentication; arguments are passed directly, never through a shell.
    fn tuning_args(&self) -> Result<Vec<String>, HttpError> {
        let invalid = |message: &str| (StatusCode::BAD_REQUEST, message.to_owned());
        let mut args = Vec::new();
        if let Some(backend) = &self.backend {
            if !matches!(backend.as_str(), "cuda" | "vulkan" | "hip") {
                return Err(invalid("Неизвестный GPU-бэкенд."));
            }
            args.extend(["--backend".into(), backend.clone()]);
        }
        if let Some(threads) = self.threads {
            if !(1..=1024).contains(&threads) { return Err(invalid("Укажи от 1 до 1024 потоков CPU.")); }
            args.extend(["--threads".into(), threads.to_string()]);
        }
        if self.extra_args.len() > 4096 { return Err(invalid("Слишком длинная строка аргументов.")); }
        let mut words = self.extra_args.split_whitespace();
        let mut seen = std::collections::BTreeSet::new();
        while let Some(flag) = words.next() {
            if !seen.insert(flag) { return Err(invalid("Не дублируй аргументы запуска.")); }
            match flag {
                "--think" => {
                    let value = words.next().filter(|v| matches!(*v, "true" | "false"))
                        .ok_or_else(|| invalid("Для --think укажи true или false."))?;
                    args.extend([flag.to_owned(), value.to_owned()]);
                }
                "--kv" | "--k" | "--v" | "--cache-ram" | "--vram-margin" |
                "--ram-margin" | "--max-ram" | "--mtp" | "--chunk" | "--short" |
                "--device" | "--tail-skip" | "--status-interval" => {
                    let value = words.next().filter(|v| !v.starts_with('-') && !v.contains(['"', '\'', '\0']))
                        .ok_or_else(|| invalid("У аргумента отсутствует значение."))?;
                    args.extend([flag.to_owned(), value.to_owned()]);
                }
                "--arena" | "--pin" | "--fixed-experts" | "--prefill-cpu" | "--pretty" | "--graph" => {
                    args.push(flag.to_owned());
                }
                _ => return Err(invalid(&format!("Аргумент {flag} не поддерживается или управляется Lyra."))),
            }
        }
        Ok(args)
    }

    pub(super) fn check_calibration_args(&self) -> Result<(), String> {
        let args = self.tuning_args().map_err(|(_, error)| error)?;
        if args.iter().any(|arg| matches!(arg.as_str(), "--mtp" | "--chunk" | "--short")) {
            return Err("Remove --mtp, --chunk and --short from the server launch arguments before calibration.".into());
        }
        Ok(())
    }

    pub(super) fn tuning_identity(&self) -> serde_json::Value {
        serde_json::json!([self.backend, self.threads, self.extra_args.split_whitespace().collect::<Vec<_>>()])
    }

    fn save(&self, data: &Path) -> Result<(), HttpError> {
        self.tuning_args()?;
        if !crate::context::PRESETS.contains(&self.context_tokens()) {
            return Err((StatusCode::BAD_REQUEST, "Выбери поддерживаемый размер контекста.".into()));
        }
        if let Some(path) = &self.executable {
            check_executable(path)?;
        }
        if let Some(path) = &self.directory
            && (!path.is_absolute() || !path.is_dir())
        {
            return Err((
                StatusCode::BAD_REQUEST,
                "Укажи абсолютный путь к существующей папке моделей.".into(),
            ));
        }
        lyra_workspace::storage::write_json(&data.join("settings/rustingstrata.json"), self).map_err(storage_error)
    }

    pub(super) fn executable_path(&self) -> Option<PathBuf> {
        self.executable.clone().or_else(detect_executable)
    }
    pub(super) fn models_directory(&self) -> PathBuf {
        self.directory.clone().unwrap_or_else(|| {
            std::env::var_os("XDG_DATA_HOME")
                .or_else(|| std::env::var_os("LOCALAPPDATA"))
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    std::env::home_dir()
                        .unwrap_or_else(std::env::temp_dir)
                        .join(".local/share")
                })
                .join("rusting_strata/models")
        })
    }
}

// These options belong to Lyra's model preferences but are not accepted
// by RustingStrata's /api/load. Apply them only to the managed child.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ModelProcessOptions {
    kv_host: Option<String>,
    draft_model: Option<PathBuf>,
}

pub(super) fn api_load_options(options: &std::collections::BTreeMap<String, serde_json::Value>) -> std::collections::BTreeMap<String, serde_json::Value> {
    options.iter().filter(|(key, _)| !matches!(key.as_str(), "kv_host" | "draft_model"))
        .map(|(key, value)| (key.clone(), value.clone())).collect()
}

impl ModelProcessOptions {
    fn from_options(options: &std::collections::BTreeMap<String, serde_json::Value>) -> Result<Self, String> {
        let kv_host = options.get("kv_host").map(|value| {
            let mode = value.as_str().ok_or("KV host must be a string")?;
            if !matches!(mode, "off" | "all") && mode.parse::<u32>().is_err() {
                return Err("KV host must be off, all or a block index");
            }
            Ok(mode.to_owned())
        }).transpose()?;
        let draft_model = options.get("draft_model").map(|value| {
            let path = PathBuf::from(value.as_str().ok_or("Draft model must be a local path")?);
            if !path.is_absolute() || !(path.is_file() || path.is_dir()) {
                return Err("Draft model must be an existing absolute file or directory path");
            }
            Ok(path)
        }).transpose()?;
        Ok(Self { kv_host, draft_model })
    }

    fn apply(&self, command: &mut Command) {
        match self.kv_host.as_deref() {
            Some("off") => { command.env_remove("STRATA_KV_HOST"); }
            Some(mode) => { command.env("STRATA_KV_HOST", mode); }
            None => {}
        }
        if let Some(path) = &self.draft_model {
            command.arg("--draft-model").arg(path);
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    running: Option<Running>,
    error: Option<String>,
    pub(super) pinned: Option<(String, u32)>,
}

struct Running {
    child: ManagedChild,
    address: SocketAddr,
    started: Instant,
    ready: bool,
    baseline_options: Option<serde_json::Value>,
    applied_options: std::collections::BTreeMap<String, serde_json::Value>,
    process_options: ModelProcessOptions,
    // Failed warm-up is not an inference-ready runner, even if RS reports
    // residency. Keep the error for this managed process until a fresh load.
    warmup_failure: Option<(String, u32, String)>,
}

impl State {
    pub(super) fn note_warmup_result(&mut self, model: &str, tokens: u32,
        reused: bool, failure: Option<String>) -> Option<String> {
        let run = self.running.as_mut()?;
        if let Some(error) = failure {
            run.warmup_failure = Some((model.to_owned(), tokens, error.clone()));
            return Some(error);
        }
        if !reused {
            run.warmup_failure = None;
            return None;
        }
        run.warmup_failure.as_ref()
            .filter(|(name, context, _)| name == model && *context == tokens)
            .map(|(_, _, error)| error.clone())
    }

    pub(super) fn confirmed_stopped(&mut self) -> Result<bool, String> {
        self.update().map_err(|error| error.to_string())?;
        Ok(self.running.is_none())
    }

    pub(super) fn endpoint(&mut self) -> Option<String> {
        self.update().ok()?;
        self.running
            .as_ref()
            .filter(|run| run.ready)
            .map(|run| format!("http://{}", run.address))
    }

    fn update(&mut self) -> io::Result<()> {
        let Some(running) = &mut self.running else {
            return Ok(());
        };
        if let Some(exit) = running.child.try_wait()? {
            self.running = None;
            self.pinned = None;
            self.error = Some(format!("RustingStrata завершилась ({exit})."));
        } else if !running.ready {
            running.ready =
                TcpStream::connect_timeout(&running.address, Duration::from_millis(120)).is_ok();
            if !running.ready && running.started.elapsed() >= Duration::from_secs(30) {
                self.stop();
                self.error = Some("RustingStrata не открыла порт за 30 секунд.".into());
            }
        }
        Ok(())
    }

    pub(super) fn start(&mut self, settings: &Settings, data: &Path) -> Result<(), HttpError> {
        self.start_on(settings, data, None, ModelProcessOptions::default())
    }

    fn start_on(&mut self, settings: &Settings, data: &Path, address: Option<SocketAddr>, process_options: ModelProcessOptions) -> Result<(), HttpError> {
        if self.running.is_some() {
            return Ok(());
        }
        if !crate::context::PRESETS.contains(&settings.context_tokens()) {
            return Err((StatusCode::BAD_REQUEST, "Некорректный размер контекста RustingStrata.".into()));
        }
        let executable = settings
            .executable
            .clone()
            .or_else(detect_executable)
            .ok_or_else(|| {
                (
                    StatusCode::BAD_REQUEST,
                    "Укажи путь к rustingstrata.exe в настройках.".into(),
                )
            })?;
        check_executable(&executable)?;
        let directory = settings.models_directory();
        fs::create_dir_all(&directory).map_err(storage_error)?;
        fs::create_dir_all(data.join("logs")).map_err(storage_error)?;
        let log = fs::File::create(data.join("logs/rustingstrata.log")).map_err(storage_error)?;
        let stderr = log.try_clone().map_err(storage_error)?;
        let socket = TcpListener::bind(address.unwrap_or_else(|| SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))).map_err(storage_error)?;
        let address = socket.local_addr().map_err(storage_error)?;
        let mut command = Command::new(executable);
        command
            .args([
                "serve",
                "--gpu",
                "--ctx",
                &settings.context_tokens().to_string(),
                "--addr",
                &address.to_string(),
                "--models-dir",
            ])
            .arg(directory)
            .args(settings.tuning_args()?)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(stderr));
        process_options.apply(&mut command);
        drop(socket);
        let child = ManagedChild::spawn(&mut command).map_err(|error| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Не удалось запустить RustingStrata. {error}"),
            )
        })?;
        self.running = Some(Running {
            child,
            address,
            started: Instant::now(),
            ready: false,
            baseline_options: None,
            applied_options: Default::default(),
            process_options,
            warmup_failure: None,
        });
        self.error = None;
        Ok(())
    }

    // A missing load option means "keep the server's current value" in RS
    // 1.5.2+, not "reset". Restart only when a previous override must be
    // discarded or a process-level option changes. Keep the reserved endpoint.
    pub(super) fn configure_load_options(
        &mut self, settings: &Settings, data: &Path, provider: &super::PiProvider,
        options: &std::collections::BTreeMap<String, serde_json::Value>,
        closed: impl Fn() -> bool,
    ) -> Result<(), String> {
        let endpoint = self.endpoint().ok_or("RustingStrata is not running")?;
        if provider.base_url != format!("{endpoint}/v1") {
            return Err("RustingStrata endpoint changed before load".into());
        }
        let run = self.running.as_ref().ok_or("RustingStrata is not running")?;
        let process_options = ModelProcessOptions::from_options(options)?;
        if settings.backend.as_deref() == Some("vulkan") && process_options.kv_host.as_deref().is_some_and(|mode| mode != "off") {
            return Err("RustingStrata host KV cache is not supported on Vulkan".into());
        }
        let reset = run.process_options != process_options || run.applied_options.keys().any(|key| !options.contains_key(key));
        if reset {
            if self.pinned.is_some() { return Err("Unpin the model before changing load options".into()); }
            let address = run.address;
            let stats = provider.strata_stats()?;
            provider.ensure_strata_idle(&stats)?;
            self.restart_empty_on(settings, data, Some(address), process_options, &closed)?;
        }
        if closed() { return Err("Lyra is shutting down".into()); }
        let run = self.running.as_mut().ok_or("RustingStrata is not running")?;
        if run.baseline_options.is_none() {
            run.baseline_options = Some(provider.strata_inventory()?["options"].clone());
        }
        // Mark before sending the load request: even an unsuccessful response
        // may leave server-side options changed.
        run.applied_options = options.clone();
        Ok(())
    }

    pub(super) fn mark_calibration_options(&mut self) {
        if let Some(run) = &mut self.running {
            // A subsequent model load must not inherit the calibrated runner's
            // implicit options. The native cache remains on disk across restart.
            run.applied_options.insert("chunk".into(), serde_json::Value::Null);
            run.applied_options.insert("mtp".into(), serde_json::Value::Null);
        }
    }

    pub(super) fn baseline_options(&self) -> Option<serde_json::Value> {
        self.running.as_ref()?.baseline_options.clone()
    }

    pub(super) fn stop(&mut self) {
        self.running = None;
        self.error = None;
        self.pinned = None;
    }

    pub(super) fn stop_managed(&mut self) -> io::Result<()> {
        if let Some(run) = self.running.as_mut() {
            run.child.terminate_and_wait()?;
        }
        self.stop();
        Ok(())
    }

    // Invoked only by an explicitly reserved dashboard unload action.
    pub(super) fn restart_empty(&mut self, settings: &Settings, data: &Path, closed: impl Fn() -> bool) -> Result<(), String> {
        self.restart_empty_on(settings, data, None, ModelProcessOptions::default(), closed)
    }

    fn restart_empty_on(&mut self, settings: &Settings, data: &Path, address: Option<SocketAddr>, process_options: ModelProcessOptions, closed: impl Fn() -> bool) -> Result<(), String> {
        let run = self.running.as_mut().ok_or("RustingStrata is not running")?;
        run.child.terminate_and_wait().map_err(|error| error.to_string())?;
        self.stop();
        if closed() { return Err("Lyra is shutting down".into()); }
        if let Err((_, error)) = self.start_on(settings, data, address, process_options) {
            self.error = Some(error.clone());
            return Err(error);
        }
        while self.running.is_some() {
            if closed() {
                self.stop();
                return Err("Lyra is shutting down".into());
            }
            self.update().map_err(|error| error.to_string())?;
            if self.endpoint().is_some() { return Ok(()); }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(self.error.clone().unwrap_or_else(|| "RustingStrata failed to restart".into()))
    }
}

fn check_executable(path: &Path) -> Result<(), HttpError> {
    let valid_extension = !cfg!(windows)
        || path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    if valid_extension && path.is_absolute() && path.is_file() {
        return Ok(());
    }
    Err((
        StatusCode::BAD_REQUEST,
        "Укажи абсолютный путь к исполняемому файлу RustingStrata.".into(),
    ))
}

fn detect_executable() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["rustingstrata.exe", "rustingstrata-windows-x86_64.exe"]
    } else {
        &["rustingstrata", "rustingstrata-linux-x86_64"]
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let downloads = std::env::home_dir().map(|home| home.join("Downloads"));
    std::env::split_paths(&path)
        .chain(downloads)
        .filter(|directory| directory.is_absolute())
        .flat_map(|directory| names.iter().map(move |name| directory.join(name)))
        .find(|candidate| candidate.is_file())
}

#[derive(Serialize)]
struct View {
    settings: Settings,
    detected_executable: Option<PathBuf>,
    directory: PathBuf,
    status: &'static str,
    url: Option<String>,
    error: Option<String>,
    log: PathBuf,
}

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/model/rustingstrata/engine", get(status))
        .route(
            "/model/rustingstrata/pick-executable",
            post(pick_executable),
        )
        .route("/model/rustingstrata/settings", post(save))
        .route("/model/rustingstrata/start", post(start))
        .route("/model/rustingstrata/stop", post(stop))
}

async fn pick_executable(
    ExtractState(app): ExtractState<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<Option<PathBuf>>, HttpError> {
    local_dashboard(&app, &headers)?;
    let path = crate::server::executable_picker::pick_executable(&app).await?;
    if let Some(path) = &path {
        check_executable(path)?;
    }
    Ok(Json(path))
}

async fn status(
    ExtractState(app): ExtractState<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<View>, HttpError> {
    request(app, headers, |_, _, _| Ok(())).await
}

async fn save(
    ExtractState(app): ExtractState<Arc<App>>,
    headers: HeaderMap,
    Json(next): Json<Settings>,
) -> Result<Json<View>, HttpError> {
    request(app, headers, move |state, settings, data| {
        if state.running.is_some() {
            return Err((
                StatusCode::CONFLICT,
                "Останови RustingStrata, чтобы изменить настройки.".into(),
            ));
        }
        next.save(data)?;
        *settings = next;
        state.error = None;
        Ok(())
    })
    .await
}

async fn start(
    ExtractState(app): ExtractState<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<View>, HttpError> {
    let _admission = app.context_admission.lock().await;
    if app.other_scope_busy() { return Err((StatusCode::CONFLICT, "The other Lyra workspace is busy".into())); }
    let task = app.task.clone();
    request(app.clone(), headers, move |state, settings, data| {
        if task.borrow().closed() {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Lyra завершает работу.".into(),
            ));
        }
        state.start(settings, data)
    })
    .await
}

async fn stop(
    ExtractState(app): ExtractState<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<View>, HttpError> {
    local_dashboard(&app, &headers)?;
    let admission = app.context_admission.lock().await;
    let using_engine = {
        let other_busy = app.other_scope_busy();
        let state = app.task.borrow();
        if other_busy || state.busy() { return Err((StatusCode::CONFLICT, "Сначала дождись активной операции Lyra.".into())); }
        let active = state.active_context_profiles();
        active
            .iter()
            .map(|(name, _)| name.as_str())
            .chain(state.benchmark_model())
            .any(|name| {
                crate::server::providers::ModelRef::parse(name).is_ok_and(|model| {
                    model.provider == crate::server::providers::Provider::RustingStrata
                })
            })
    };
    if using_engine {
        return Err((
            StatusCode::CONFLICT,
            "Сначала останови или дождись активной задачи RustingStrata.".into(),
        ));
    }
    let result = request(app.clone(), headers, |state, _, _| {
        state.stop();
        Ok(())
    })
    .await;
    drop(admission);
    result
}

async fn request(
    app: Arc<App>,
    headers: HeaderMap,
    action: impl FnOnce(&mut State, &mut Settings, &Path) -> Result<(), HttpError> + Send + 'static,
) -> Result<Json<View>, HttpError> {
    local_dashboard(&app, &headers)?;
    tokio::task::spawn_blocking(move || {
        let models = &app.strata_models;
        let mut state = models.state.lock().map_err(storage_error)?;
        let mut settings = Settings::load(&models.data).map_err(storage_error)?;
        state.update().map_err(storage_error)?;
        action(&mut state, &mut settings, &models.data)?;
        let (status, url) = match &state.running {
            Some(running) if running.ready => {
                ("running", Some(format!("http://{}/", running.address)))
            }
            Some(_) => ("starting", None),
            None => ("stopped", None),
        };
        Ok(Json(View {
            directory: settings.models_directory(),
            detected_executable: settings
                .executable
                .is_none()
                .then(detect_executable)
                .flatten(),
            settings,
            status,
            url,
            error: state.error.clone(),
            log: models.data.join("logs/rustingstrata.log"),
        }))
    })
    .await
    .map_err(storage_error)?
}

#[cfg(test)]
mod configuration_tests {
    use super::*;
    #[test]
    fn thinking_launch_argument_accepts_explicit_booleans() {
        for value in ["true", "false"] {
            let settings = Settings { extra_args: format!("--kv q8 --think {value} --arena"), ..Settings::default() };
            assert_eq!(settings.tuning_args().unwrap(), ["--kv", "q8", "--think", value, "--arena"]);
        }
        for value in ["--think", "--think maybe", "--think 0", "--think --arena", "--think false --think true", "--think false --addr 0.0.0.0:8080"] {
            let settings = Settings { extra_args: value.into(), ..Settings::default() };
            assert!(settings.tuning_args().is_err(), "{value}");
        }
    }

    #[test]
    fn tuning_arguments_preserve_managed_flags() {
        let settings = Settings { backend: Some("cuda".into()), threads: Some(6),
            extra_args: "--kv q8 --arena --vram-margin 512".into(), ..Settings::default() };
        assert_eq!(settings.tuning_args().unwrap(), ["--backend","cuda","--threads","6","--kv","q8","--arena","--vram-margin","512"]);
        for value in ["--addr 0.0.0.0:8080", "--ctx 4096", "--preset file.toml", "--kv", "--kv q4 --kv q8", "--model x"] {
            let settings = Settings { extra_args: value.into(), ..Settings::default() };
            assert!(settings.tuning_args().is_err(), "{value}");
        }
    }
}

#[cfg(test)]
mod model_process_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn process_options_are_not_sent_to_load_api() {
        let options = std::collections::BTreeMap::from([
            ("kv_host".into(), json!("all")),
            ("draft_model".into(), json!("draft.gguf")),
            ("threads".into(), json!(8)),
            ("kv".into(), json!("q4")),
        ]);
        let api = api_load_options(&options);
        assert_eq!(api.len(), 2);
        assert_eq!(api["threads"], 8);
        assert_eq!(api["kv"], "q4");
        assert!(ModelProcessOptions::from_options(&options).is_err());
    }

    #[test]
    fn host_cache_is_child_scoped_and_resettable() {
        let options = std::collections::BTreeMap::from([("kv_host".into(), json!("all"))]);
        let active = ModelProcessOptions::from_options(&options).unwrap();
        assert_ne!(active, ModelProcessOptions::default());
        let mut command = Command::new("rustingstrata");
        active.apply(&mut command);
        assert!(command.as_std().get_envs().any(|(key, value)|
            key == "STRATA_KV_HOST" && value == Some(std::ffi::OsStr::new("all"))));
        let off = ModelProcessOptions::from_options(&std::collections::BTreeMap::from([("kv_host".into(), json!("off"))])).unwrap();
        off.apply(&mut command);
        assert!(command.as_std().get_envs().any(|(key, value)| key == "STRATA_KV_HOST" && value.is_none()));
    }
}
