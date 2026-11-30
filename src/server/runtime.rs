use std::{collections::BTreeMap, convert::Infallible, fs, io::{self, SeekFrom}, path::PathBuf, sync::Arc, time::Duration};
use serde::{Deserialize, Serialize};

use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::{get, post},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::{ram, run, telemetry};

use super::{App, assets, providers};

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/events", get(events))
        .route("/startup-log/text", get(startup_log))
        .route("/metrics", get(metrics))
        .route("/ram", get(ram_usage))
        .route("/shutdown", post(notify_shutdown))
}

async fn notify_shutdown(State(app): State<Arc<App>>) -> StatusCode {
    app.task.send_modify(run::Snapshot::close);
    app.strata_models.shutdown();
    app.ollama_service.shutdown();
    StatusCode::NO_CONTENT
}

async fn events(State(app): State<Arc<App>>) -> impl IntoResponse {
    #[derive(serde::Serialize)]
    struct Update<'a> {
        #[serde(flatten)]
        snapshot: &'a run::Snapshot,
        ui_revision: &'a str,
    }
    // Each connection receives the latest snapshot, including after a reconnect.
    let snapshots = futures_util::stream::unfold(
        (app.task.subscribe(), true),
        |(mut rx, initial)| async move {
            if !initial {
                rx.changed().await.ok()?;
                if !rx.borrow().closed() {
                    tokio::time::sleep(Duration::from_millis(180)).await;
                }
            }
            let data = serde_json::to_string(&Update {
                snapshot: &rx.borrow_and_update(),
                ui_revision: assets::revision(),
            })
            .ok()?;
            Some((
                Ok::<_, Infallible>(Event::default().data(data)),
                (rx, false),
            ))
        },
    );
    Sse::new(snapshots).keep_alive(KeepAlive::default())
}

// Display-only cache. Never used for inference admission or model execution.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
struct CatalogData {
    ollama: Option<Vec<String>>,
    rustingstrata: Option<Vec<String>>,
    labels: BTreeMap<String, String>,
}

pub(super) struct CatalogCache {
    path: PathBuf,
    data: CatalogData,
    dirty: bool,
}

impl CatalogCache {
    pub(super) fn load(path: PathBuf) -> Self {
        let data = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(data) => data,
                Err(error) => { eprintln!("Invalid model catalog cache: {error}"); CatalogData::default() }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => CatalogData::default(),
            Err(error) => { eprintln!("Cannot read model catalog cache: {error}"); CatalogData::default() }
        };
        Self { path, data, dirty: false }
    }

    pub(super) fn names(&self, provider: providers::Provider) -> Option<&[String]> {
        match provider {
            providers::Provider::Ollama => self.data.ollama.as_deref(),
            providers::Provider::RustingStrata => self.data.rustingstrata.as_deref(),
        }
    }

    fn refresh(&mut self, ollama: Option<&[String]>, strata: Option<&[String]>, labels: Option<BTreeMap<String, String>>) {
        let mut next = self.data.clone();
        if let Some(names) = ollama { next.ollama = Some(names.to_vec()); }
        if let Some(names) = strata { next.rustingstrata = Some(names.to_vec()); }
        // Retain friendly names for historical measurements.
        if let Some(labels) = labels { next.labels.extend(labels); }
        if next != self.data {
            self.data = next;
            self.dirty = true;
        }
        if self.dirty {
            match self.persist() {
                Ok(()) => self.dirty = false,
                Err(error) => eprintln!("Cannot save model catalog cache: {error}"),
            }
        }
    }

    // A successful explicit import/removal supplies fresh information about those
    // files even while the engine is stopped. Preserve unrelated engine entries.
    pub(super) fn apply_strata_file_change(&mut self, before: &[String], after: &[String], labels: BTreeMap<String, String>) {
        let mut names = self.data.rustingstrata.clone().unwrap_or_else(|| before.to_vec());
        names.retain(|name| !before.contains(name) || after.contains(name));
        for name in after.iter().filter(|name| !before.contains(name)) {
            if !names.contains(name) { names.push(name.clone()); }
        }
        names.sort();
        names.dedup();
        self.refresh(None, Some(&names), Some(labels));
    }

    fn persist(&self) -> io::Result<()> {
        let dir = self.path.parent().ok_or_else(|| io::Error::other("Missing catalog cache directory"))?;
        fs::create_dir_all(dir)?;
        let file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(file.as_file(), &self.data).map_err(io::Error::other)?;
        file.as_file().sync_all()?;
        file.persist(&self.path)?;
        Ok(())
    }
}

#[derive(serde::Serialize)]
struct DashboardMetrics {
    #[serde(flatten)]
    telemetry: telemetry::Metrics,
    inference_models: Vec<String>,
    inference_model_labels: BTreeMap<String, String>,
    cached_ollama_models: Option<Vec<String>>,
    cached_rustingstrata_models: Option<Vec<String>>,
    rustingstrata_catalog_online: bool,
    rustingstrata_residency: Option<super::rustingstrata::Residency>,
}

async fn metrics(State(app): State<Arc<App>>) -> Json<DashboardMetrics> {
    // Serialize refreshes so a late older poll cannot replace a newer catalog.
    let mut cache = app.catalog_cache.lock().await;
    let metrics = {
        let mut cache=app.metrics.lock().await;
        let metrics=cache.sample().await;
        if let Some((at,sample))=cache.peek() {
            app.runtime_profiles.observe(at,sample,app.task.borrow().active_delegation_count()>1);
        }
        metrics
    };
    let mut inference_models = metrics.installed_models().unwrap_or_default().to_vec();
    if !inference_models.is_empty() {
        register_benchmarks(app.clone(), inference_models.clone()).await;
    }
    let store = app.clone();
    let (additional, labels, residency) = tokio::task::spawn_blocking(move || {
        let provider = providers::Provider::RustingStrata;
        (provider.catalog(&store).ok(), store.strata_models.imported_model_labels().ok(),
            provider.pi(Some(&store)).ok().and_then(|worker| store.strata_models.residency(&worker).ok()))
    }).await.unwrap_or_default();
    cache.refresh(metrics.installed_models(), additional.as_deref(), labels);
    inference_models.extend(additional.iter().flatten().cloned());
    Json(DashboardMetrics {
        telemetry: metrics,
        inference_models,
        inference_model_labels: cache.data.labels.clone(),
        cached_ollama_models: cache.data.ollama.clone(),
        cached_rustingstrata_models: cache.data.rustingstrata.clone(),
        rustingstrata_catalog_online: additional.is_some(),
        rustingstrata_residency: residency,
    })
}

pub(super) async fn register_benchmarks(app: Arc<App>, names: Vec<String>) {
    if let Ok(Err(error)) =
        tokio::task::spawn_blocking(move || app.benchmarks.register(&names)).await
    {
        eprintln!("Could not register model benchmarks: {error}");
    }
}

async fn ram_usage(State(app): State<Arc<App>>) -> Json<ram::Usage> {
    Json(app.ram.lock().await.sample().await)
}

async fn startup_log(State(app): State<Arc<App>>) -> Response {
    let Some(path) = &app.startup_log else {
        return "Журнал доступен при запуске через лаунчер Windows.".into_response();
    };
    match read_startup_log(path).await {
        Ok(log) => ([(header::X_CONTENT_TYPE_OPTIONS, "nosniff")], log).into_response(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            (StatusCode::NOT_FOUND, "Журнал запуска ещё недоступен.").into_response()
        }
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Не удалось прочитать журнал запуска.",
        )
            .into_response(),
    }
}

async fn read_startup_log(path: &std::path::Path) -> std::io::Result<String> {
    const MAX_BYTES: u64 = 256 * 1024;
    let mut file = tokio::fs::File::open(path).await?;
    let start = file.metadata().await?.len().saturating_sub(MAX_BYTES);
    file.seek(SeekFrom::Start(start)).await?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES).read_to_end(&mut bytes).await?;
    if start == 0 {
        return Ok(String::from_utf8_lossy(&bytes)
            .trim_start_matches('\u{feff}')
            .to_owned());
    }
    let offset = bytes
        .iter()
        .position(|&byte| byte == b'\n')
        .map_or(0, |index| index + 1);
    Ok(format!(
        "Показаны последние 256 КБ журнала.\n\n{}",
        String::from_utf8_lossy(&bytes[offset..])
    ))
}

#[cfg(test)]
mod catalog_tests {
    use super::*;
    #[test]
    fn cache_survives_offline_restart_and_replaces_successful_empty_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model-catalog.json");
        let ollama = vec!["qwen:latest".to_string()];
        let strata = vec!["rustingstrata::qwen".to_string()];
        let mut cache = CatalogCache::load(path.clone());
        cache.refresh(Some(&ollama), Some(&strata), Some(BTreeMap::from([(strata[0].clone(), "qwen:latest".into())])));
        let mut cache = CatalogCache::load(path.clone());
        cache.refresh(None, None, None);
        assert_eq!(cache.names(providers::Provider::Ollama), Some(ollama.as_slice()));
        assert_eq!(cache.names(providers::Provider::RustingStrata), Some(strata.as_slice()));
        assert_eq!(cache.data.labels.get(&strata[0]).map(String::as_str), Some("qwen:latest"));
        cache.refresh(Some(&[]), None, None);
        let cache = CatalogCache::load(path);
        assert_eq!(cache.names(providers::Provider::Ollama).unwrap().len(), 0);
        assert_eq!(cache.names(providers::Provider::RustingStrata), Some(strata.as_slice()));
    }

    #[test]
    fn explicit_file_changes_preserve_unrelated_engine_models() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model-catalog.json");
        let mut cache = CatalogCache::load(path.clone());
        let old = vec!["rustingstrata::local".to_string()];
        let new = vec!["rustingstrata::imported".to_string()];
        let engine = vec![old[0].clone(), "rustingstrata::external".into()];
        cache.refresh(None, Some(&engine), None);
        cache.apply_strata_file_change(&old, &new, BTreeMap::new());
        let cache = CatalogCache::load(path);
        assert_eq!(cache.names(providers::Provider::RustingStrata).unwrap(),
            ["rustingstrata::external".to_string(), new[0].clone()].as_slice());
    }
}
