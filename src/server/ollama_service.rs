use std::{
    fs,
    net::{Ipv4Addr, TcpListener},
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

use super::{App, commands::process_tree::ManagedChild};
use crate::ollama;

const PORT: u16 = 11434;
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

    fn launch(&self, app: &App) -> Result<Option<Vec<String>>, HttpError> {
        let mut child = self.child.lock().map_err(internal)?;
        if app.task.borrow().closed() {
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
    Router::new().route("/model/ollama/start", post(start))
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
    app.metrics.lock().await.invalidate();
    super::apply_ollama_catalog(app, preferred, models).await;
    Ok(StatusCode::NO_CONTENT)
}
