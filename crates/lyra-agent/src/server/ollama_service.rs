use std::{
    fs,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    routing::post,
};
use tokio::process::Command;

use super::App;
use lyra_workspace::process_tree::ManagedChild;
use crate::ollama;

const PORT: u16 = 11434;
// A short HTTP telemetry deadline is not a definitive TCP probe. Windows
// loopback refusal can arrive later than the fast telemetry timeout.
const ADMISSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
type HttpError = (StatusCode, String);

pub(super) struct Service {
    child: Mutex<Option<ManagedChild>>,
    log: PathBuf,
}

impl Service {
    pub(super) fn new(data: PathBuf) -> Self {
        Self {
            child: Mutex::default(),
            log: data.join("logs/ollama.log"),
        }
    }

    pub(super) fn shutdown(&self) {
        if let Ok(mut child) = self.child.lock() {
            *child = None;
        }
    }

    /// Only a process owned by this Service may be stopped. Never kill by
    /// executable name, PID from the peer, or a port occupied by external Ollama.
    pub(super) fn managed_running(&self) -> Result<bool, String> {
        let mut child = self.child.lock().map_err(|error| error.to_string())?;
        match child.as_mut() {
            Some(process) => Ok(process.try_wait().map_err(|error| error.to_string())?.is_none()),
            None => Ok(false),
        }
    }

    pub(super) fn stop_managed(&self) -> Result<(), String> {
        let mut child = self.child.lock().map_err(|error| error.to_string())?;
        let process = child.as_mut().ok_or("Ollama is not managed by this Lyra instance")?;
        process.terminate_and_wait().map_err(|error| error.to_string())?;
        *child = None;
        Ok(())
    }

    // An unavailable HTTP API is not evidence that the runner is empty.
    // Only a refused connection and no live Lyra-managed process establish
    // that the configured local endpoint is stopped. Other failures remain
    // errors, including a starting process or a listening but unhealthy API.
    pub(super) fn benchmark_runners(&self) -> Result<Vec<ollama::Model>, String> {
        let mut child = self.child.lock().map_err(|error| error.to_string())?;
        let first_error=match ollama::running_models_checked(Duration::from_millis(800)){
            Ok(models)=>return Ok(models),
            Err(error)=>error,
        };
        let (managed_running,connection)=Self::endpoint_probe(&mut child,ADMISSION_PROBE_TIMEOUT)?;
        if endpoint_stopped(managed_running,connection.as_ref().err().map(|e|e.kind())){
            return Ok(Vec::new());
        }
        // A live but slow/starting endpoint is not an empty runner. Retry
        // the HTTP API with an admission deadline, not a telemetry deadline.
        match ollama::running_models_checked(ADMISSION_PROBE_TIMEOUT){
            Ok(models)=>Ok(models),
            Err(error)=>{
                let (managed_running,connection)=Self::endpoint_probe(&mut child,ADMISSION_PROBE_TIMEOUT)?;
                if endpoint_stopped(managed_running,connection.as_ref().err().map(|e|e.kind())){
                    return Ok(Vec::new());
                }
                let socket=match connection{
                    Ok(())=>"listening".to_owned(),
                    Err(e)=>format!("{:?} (OS error {:?})",e.kind(),e.raw_os_error()),
                };
                Err(format!("Cannot verify Ollama runner state: managed={managed_running}, loopback={socket}; first probe: {first_error}; retry: {error}"))
            }
        }
    }

    pub(super) fn confirmed_stopped(&self) -> Result<bool, String> {
        let mut child = self.child.lock().map_err(|error| error.to_string())?;
        Self::endpoint_is_stopped(&mut child)
    }

    fn endpoint_is_stopped(child: &mut Option<ManagedChild>) -> Result<bool, String> {
        let (managed_running,connection)=Self::endpoint_probe(child,Duration::from_millis(800))?;
        Ok(endpoint_stopped(managed_running, connection.err().map(|error| error.kind())))
    }

    fn endpoint_probe(child:&mut Option<ManagedChild>,timeout:Duration)->Result<(bool,std::io::Result<()>),String>{
        let managed_running = match child.as_mut() {
            Some(process) => process.try_wait().map_err(|error| error.to_string())?.is_none(),
            None => false,
        };
        let connection = TcpStream::connect_timeout(
            &SocketAddr::from((Ipv4Addr::LOCALHOST, PORT)), timeout,
        ).map(drop);
        Ok((managed_running,connection))
    }

    pub(super) fn require_benchmark_empty(&self) -> Result<(), String> {
        if self.benchmark_runners()?.is_empty() { Ok(()) }
        else { Err("Unload Ollama runners before RustingStrata profiling".into()) }
    }

    pub(super) fn launch(&self, app: &App) -> Result<Option<Vec<String>>, HttpError> {
        self.launch_if(app, || true)
    }

    /// The caller's authorization can change while waiting for the
    /// provider lock or probing its local API. Recheck before spawning.
    pub(super) fn launch_if(&self, app: &App, allowed: impl Fn() -> bool) -> Result<Option<Vec<String>>, HttpError> {
        let mut child = self.child.lock().map_err(internal)?;
        let authorized = || !app.task.borrow().closed() && allowed();
        if !authorized() {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Lyra завершает работу.".into(),
            ));
        }
        if let Some(models) = ollama::installed_models() {
            return Ok(Some(models));
        }
        if let Some(process) = child.as_mut()
            && process.try_wait().map_err(internal)?.is_none()
        {
            return Ok(None);
        }
        *child = None;
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, PORT)).map_err(|error| {
            (
                StatusCode::CONFLICT,
                format!("Порт {PORT} недоступен, Ollama не отвечает. {error}"),
            )
        })?;
        let executable = executable().ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                "Lyra не нашла Ollama. Установи её или добавь в PATH.".into(),
            )
        })?;
        fs::create_dir_all(self.log.parent().expect("log directory")).map_err(internal)?;
        let stdout = fs::File::create(&self.log).map_err(internal)?;
        let stderr = stdout.try_clone().map_err(internal)?;
        let mut command = Command::new(executable);
        command
            .arg("serve")
            .env("OLLAMA_HOST", format!("127.0.0.1:{PORT}"))
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        if !authorized() {
            return Err((StatusCode::SERVICE_UNAVAILABLE, "Engine start no longer authorized".into()));
        }
        drop(socket);
        *child = Some(ManagedChild::spawn(&mut command).map_err(internal)?);
        Ok(None)
    }

    fn ready(&self) -> Result<Option<Vec<String>>, HttpError> {
        if let Some(models) = ollama::installed_models() {
            return Ok(Some(models));
        }
        let mut child = self.child.lock().map_err(internal)?;
        if let Some(process) = child.as_mut()
            && process.try_wait().map_err(internal)?.is_none()
        {
            return Ok(None);
        }
        *child = None;
        Err((
            StatusCode::SERVICE_UNAVAILABLE,
            format!(
                "Ollama завершилась до запуска. Журнал: {}",
                self.log.display()
            ),
        ))
    }
}

fn endpoint_stopped(managed_running: bool, error: Option<std::io::ErrorKind>) -> bool {
    !managed_running && error == Some(std::io::ErrorKind::ConnectionRefused)
}

fn executable() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "ollama.exe"
    } else {
        "ollama"
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let from_path = std::env::split_paths(&path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file());
    from_path.or_else(|| {
        cfg!(windows)
            .then(|| {
                std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .map(|local| local.join("Programs/Ollama/ollama.exe"))
                    .filter(|candidate| candidate.is_absolute() && candidate.is_file())
            })
            .flatten()
    })
}

fn internal(error: impl std::fmt::Display) -> HttpError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Не удалось запустить Ollama. {error}"),
    )
}

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/model/ollama/start", post(start))
        .route("/model/ollama/stop", post(stop))
}

async fn stop(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<StatusCode, HttpError> {
    if !headers.get(header::HOST).is_some_and(|host| host == app.host.as_str()) {
        return Err((StatusCode::FORBIDDEN, "Остановка Ollama доступна только в локальной панели.".into()));
    }
    let _admission = app.context_admission.try_lock()
        .map_err(|_| (StatusCode::CONFLICT, "Дождись завершения текущей операции Lyra.".into()))?;
    let (active, busy) = app.global_activity();
    if active != 0 || busy || app.task.borrow().benchmark_model().is_some() {
        return Err((StatusCode::CONFLICT, "Дождись завершения активных задач и бенчмарков.".into()));
    }
    let store = app.clone();
    tokio::task::spawn_blocking(move || store.ollama_service.stop_managed())
        .await.map_err(internal)?
        .map_err(|error| (StatusCode::CONFLICT, error))?;
    app.metrics.lock().await.invalidate();
    Ok(StatusCode::NO_CONTENT)
}

async fn start(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<StatusCode, HttpError> {
    if !headers
        .get(header::HOST)
        .is_some_and(|host| host == app.host.as_str())
    {
        return Err((
            StatusCode::FORBIDDEN,
            "Запуск Ollama доступен в локальной панели Lyra.".into(),
        ));
    }
    // Serialize starting a managed provider with benchmark admission.
    let admission = app.context_admission.lock().await;
    if app.other_scope_busy() || app.task.borrow().benchmark_model().is_some() {
        return Err((StatusCode::CONFLICT, "Cannot start Ollama during a benchmark".into()));
    }
    let preferred = app.task.borrow().model().map(str::to_owned);
    let models = tokio::time::timeout(Duration::from_secs(55), async {
        let store = app.clone();
        let mut models = tokio::task::spawn_blocking(move || store.ollama_service.launch(&store))
            .await
            .map_err(internal)??;
        loop {
            if let Some(models) = models {
                return Ok::<_, HttpError>(models);
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
            let store = app.clone();
            models = tokio::task::spawn_blocking(move || store.ollama_service.ready())
                .await
                .map_err(internal)??;
        }
    })
    .await
    .map_err(|_| {
        (
            StatusCode::GATEWAY_TIMEOUT,
            format!(
                "Ollama не ответила за 55 секунд. Журнал: {}",
                app.ollama_service.log.display()
            ),
        )
    })??;
    drop(admission);
    app.metrics.lock().await.invalidate();
    super::apply_ollama_catalog(app, preferred, models).await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    #[test]
    fn only_a_refused_endpoint_without_a_live_child_is_stopped() {
        assert!(endpoint_stopped(false, Some(ErrorKind::ConnectionRefused)));
        assert!(!endpoint_stopped(true, Some(ErrorKind::ConnectionRefused)));
        assert!(!endpoint_stopped(false, Some(ErrorKind::TimedOut)));
        assert!(!endpoint_stopped(false, Some(ErrorKind::PermissionDenied)));
        assert!(!endpoint_stopped(false, None));
    }

    #[test]
    fn stopped_loopback_listener_is_distinct_from_a_live_endpoint(){
        let listener=TcpListener::bind((Ipv4Addr::LOCALHOST,0)).unwrap();
        let address=listener.local_addr().unwrap();
        let connected=TcpStream::connect_timeout(&address,ADMISSION_PROBE_TIMEOUT);
        assert!(connected.is_ok());
        assert!(!endpoint_stopped(false,connected.err().map(|e|e.kind())));
        drop(listener);
        let refused=TcpStream::connect_timeout(&address,ADMISSION_PROBE_TIMEOUT);
        assert_eq!(refused.err().map(|e|e.kind()),Some(ErrorKind::ConnectionRefused));
        assert!(endpoint_stopped(false,Some(ErrorKind::ConnectionRefused)));
    }
}
