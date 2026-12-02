//! Owner-only preference for launching engines, independent of model residency.
use std::{fs, io, path::Path, sync::Arc};
use axum::{Json, Router, extract::State, http::{HeaderMap, StatusCode, header}, routing::get};
use serde::{Deserialize, Serialize};
use super::App;

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    ollama: bool,
    rustingstrata: bool,
}

impl Settings {
    fn load(path: &Path) -> io::Result<Self> {
        match fs::File::open(path) {
            Ok(file) => serde_json::from_reader(file).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }
}

type HttpError = (StatusCode, String);
fn storage(error: impl std::fmt::Display) -> HttpError {
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}
fn owner(app: &App, headers: &HeaderMap) -> Result<(), HttpError> {
    if app.compute.is_none() && headers.get(header::HOST).is_some_and(|host| host == app.host.as_str()) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "Настройки автозапуска доступны только на локальном ПК.".into()))
    }
}

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new().route("/local/engine-startup", get(read).post(save))
}

async fn read(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Settings>, HttpError> {
    owner(&app, &headers)?;
    Settings::load(&app.engine_startup_file).map(Json).map_err(storage)
}

async fn save(State(app): State<Arc<App>>, headers: HeaderMap, Json(settings): Json<Settings>) -> Result<Json<Settings>, HttpError> {
    owner(&app, &headers)?;
    lyra_workspace::storage::write_json(&app.engine_startup_file, &settings).map_err(storage)?;
    Ok(Json(settings))
}

// Do not wait for models or health endpoints. Start independent engines once,
// before queue admission; any launch error is logged and leaves the UI usable.
pub(super) async fn launch(app: &Arc<App>) {
    let store = app.clone();
    let result = tokio::task::spawn_blocking(move || -> io::Result<()> {
        let settings = Settings::load(&store.engine_startup_file)?;
        if settings.ollama && let Err((_, error)) = store.ollama_service.launch(&store) {
            eprintln!("Ollama autostart: {error}");
        }
        if settings.rustingstrata && let Err(error) = store.strata_models.start_configured_if(|| !store.task.borrow().closed()) {
            eprintln!("RustingStrata autostart: {error}");
        }
        Ok(())
    }).await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("Engine autostart settings: {error}"),
        Err(error) => eprintln!("Engine autostart worker: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_defaults_are_opt_in_and_persist_independently() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("engine-startup.json");
        let defaults = Settings::load(&path).unwrap();
        assert!(!defaults.ollama && !defaults.rustingstrata);
        let selected = Settings { ollama: false, rustingstrata: true };
        lyra_workspace::storage::write_json(&path, &selected).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert!(!loaded.ollama && loaded.rustingstrata);
    }
}
