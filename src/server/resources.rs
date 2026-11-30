//! Shared memory policy. Settings are persisted atomically and changed only
//! while admission is idle so a running request is never reconfigured.
use std::{fs, io, path::PathBuf, sync::{Arc, Mutex}};
use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use crate::context::ResourceLimits;
use super::App;

pub(super) struct Store {
    path: PathBuf,
    limits: Mutex<ResourceLimits>,
}

impl Store {
    pub(super) fn load(path: PathBuf) -> io::Result<Self> {
        let limits = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<ResourceLimits>(&bytes).map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => ResourceLimits::default(),
            Err(error) => return Err(error),
        };
        if !limits.valid() { return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid resource limits")); }
        Ok(Self {path, limits:Mutex::new(limits)})
    }

    pub(super) fn limits(&self) -> ResourceLimits {
        *self.limits.lock().unwrap_or_else(|poisoned|poisoned.into_inner())
    }

    fn set(&self, limits: ResourceLimits) -> io::Result<()> {
        if !limits.valid() { return Err(io::Error::new(io::ErrorKind::InvalidInput,"Resource percentages must be between 10 and 100")); }
        let mut current = self.limits.lock().map_err(|error|io::Error::other(error.to_string()))?;
        let directory = self.path.parent().ok_or_else(||io::Error::other("Missing settings parent"))?;
        fs::create_dir_all(directory)?;
        let file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(file.as_file(), &limits).map_err(io::Error::other)?;
        file.as_file().sync_all()?;
        file.persist(&self.path).map_err(io::Error::other)?;
        *current=limits;
        Ok(())
    }
}

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new().route("/model/resources", get(settings).post(save))
}

async fn settings(State(app):State<Arc<App>>) -> Json<ResourceLimits> { Json(app.resources.limits()) }

async fn save(State(app):State<Arc<App>>, Json(limits):Json<ResourceLimits>) -> Result<Json<ResourceLimits>,(StatusCode,String)> {
    if !limits.valid() {return Err((StatusCode::BAD_REQUEST,"Resource percentages must be between 10 and 100".into()));}
    let _admission=app.context_admission.lock().await;
    if app.task.borrow().busy() {return Err((StatusCode::CONFLICT,"Wait for active work before changing memory limits".into()));}
    app.resources.set(limits).map_err(|error|(StatusCode::INTERNAL_SERVER_ERROR,error.to_string()))?;
    app.task.send_modify(crate::run::Snapshot::model_record_changed);
    Ok(Json(limits))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limits_persist_and_invalid_updates_do_not_replace_settings() {
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("resources.json");
        let store=Store::load(path.clone()).unwrap();
        let limits=ResourceLimits { vram_percent:80, ram_percent:60, ..Default::default() };
        store.set(limits).unwrap();
        assert!(store.set(ResourceLimits {ram_percent:0,..limits}).is_err());
        assert_eq!(Store::load(path).unwrap().limits(),limits);
    }
}
