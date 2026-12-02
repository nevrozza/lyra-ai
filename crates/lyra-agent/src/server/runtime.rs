use std::{collections::BTreeMap, convert::Infallible, fs, io::{self, SeekFrom}, path::PathBuf, sync::Arc, time::{Duration, Instant}};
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
        .route("/model/display-name", post(set_display_name))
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
    last_label_refresh: Option<Instant>,
    // User preferences are independent of the disposable discovery cache.
    aliases: BTreeMap<String, String>,
    aliases_read_failed: bool,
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
        let aliases = match fs::read(path.with_file_name("model-aliases.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(error) => Err(error),
        };
        let aliases_read_failed = aliases.is_err();
        if let Err(error) = &aliases { eprintln!("Cannot read model aliases: {error}"); }
        Self { path, data, dirty: false, last_label_refresh: None, aliases: aliases.unwrap_or_default(), aliases_read_failed }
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

    fn display_labels(&self) -> BTreeMap<String, String> {
        let mut labels = self.data.labels.clone();
        labels.extend(self.aliases.clone());
        labels
    }

    fn set_alias(&mut self, model: String, alias: Option<String>) -> io::Result<()> {
        if self.aliases_read_failed {
            return Err(io::Error::other("Model aliases could not be loaded; refusing to overwrite"));
        }
        let mut next = self.aliases.clone();
        match alias {
            Some(alias) => { next.insert(model, alias); }
            None => { next.remove(&model); }
        }
        if next == self.aliases { return Ok(()); }
        let path = self.path.with_file_name("model-aliases.json");
        lyra_workspace::storage::write_json_pretty(&path, &next)?;
        self.aliases = next;
        Ok(())
    }

    fn persist(&self) -> io::Result<()> {
        lyra_workspace::storage::write_json(&self.path, &self.data)
    }
}

#[derive(serde::Serialize)]
struct DashboardMetrics {
    #[serde(flatten)]
    telemetry: telemetry::Metrics,
    inference_models: Vec<String>,
    inference_model_labels: BTreeMap<String, String>,
    model_aliases: BTreeMap<String, String>,
    cached_ollama_models: Option<Vec<String>>,
    cached_rustingstrata_models: Option<Vec<String>>,
    rustingstrata_catalog_online: bool,
    ollama_confirmed_stopped: bool,
    rustingstrata_confirmed_stopped: bool,
    rustingstrata_residency: Option<super::rustingstrata::Residency>,
}

// All telemetry consumers share one cache and observation path. A fresh
// request explicitly invalidates; ordinary polling/sampling reuses it.
pub(super) async fn sample_metrics(app: &App, fresh: bool) -> telemetry::Metrics {
    let mut cache = app.metrics.lock().await;
    if fresh { cache.invalidate(); }
    let metrics = cache.sample().await;
    if let Some((at, sample)) = cache.peek() {
        app.runtime_profiles.observe(at, sample, app.task.borrow().active_delegation_count() > 1);
    }
    metrics
}

// LAN shares the hardware sample cache, not the dashboard's model catalog
// or per-process RAM view. This route cannot write benchmark registrations.
pub(super) async fn lan_telemetry(app: &App, path: &str) -> Response {
    let metrics = app.metrics.lock().await.sample().await;
    match path {
        "/metrics" => Json(metrics.hardware_summary()).into_response(),
        "/ram" => Json(serde_json::json!({"physical": metrics.ram})).into_response(),
        _ => StatusCode::FORBIDDEN.into_response(),
    }
}

async fn metrics(State(app): State<Arc<App>>) -> Json<DashboardMetrics> {
    // Serialize refreshes so a late older poll cannot replace a newer catalog.
    let mut cache = app.catalog_cache.lock().await;
    let metrics = sample_metrics(&app, false).await;
    let mut inference_models = metrics.installed_models().unwrap_or_default().to_vec();
    if !inference_models.is_empty() {
        register_benchmarks(app.clone(), inference_models.clone()).await;
    }
    let store = app.clone();
    let ollama_unknown = metrics.models.is_none();
    let refresh_labels = cache.last_label_refresh.is_none_or(|at| at.elapsed() >= Duration::from_secs(30));
    let previous = cache.names(providers::Provider::RustingStrata).map(<[String]>::to_vec);
    let (additional, labels, labels_checked, residency, ollama_confirmed_stopped, rustingstrata_confirmed_stopped) =
        tokio::task::spawn_blocking(move || {
            let provider = providers::Provider::RustingStrata;
            let additional = provider.catalog(&store).ok();
            let residency = provider.pi(Some(&store)).ok().and_then(|worker| store.strata_models.residency(&worker).ok());
            let ollama_stopped = ollama_unknown && store.ollama_service.confirmed_stopped().unwrap_or(false);
            let strata_stopped = additional.is_none() && residency.is_none() && store.strata_models.confirmed_stopped().unwrap_or(false);
            let labels_checked = refresh_labels || additional.as_ref().is_some_and(|names| Some(names) != previous.as_ref());
            let labels = if labels_checked { store.strata_models.imported_model_labels().ok() } else { None };
            (additional, labels, labels_checked, residency, ollama_stopped, strata_stopped)
        }).await.unwrap_or_default();
    if labels_checked { cache.last_label_refresh = Some(Instant::now()); }
    cache.refresh(metrics.installed_models(), additional.as_deref(), labels);
    inference_models.extend(additional.iter().flatten().cloned());
    Json(DashboardMetrics {
        telemetry: metrics,
        inference_models,
        inference_model_labels: cache.display_labels(),
        model_aliases: cache.aliases.clone(),
        cached_ollama_models: cache.data.ollama.clone(),
        cached_rustingstrata_models: cache.data.rustingstrata.clone(),
        rustingstrata_catalog_online: additional.is_some(),
        ollama_confirmed_stopped,
        rustingstrata_confirmed_stopped,
        rustingstrata_residency: residency,
    })
}

#[derive(Deserialize)]
struct DisplayNameRequest {
    model: String,
    display_name: String,
}

fn normalize_alias(value: &str) -> Result<Option<String>, StatusCode> {
    let value = value.trim();
    if value.chars().count() > 80 || value.chars().any(char::is_control) {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

async fn set_display_name(State(app): State<Arc<App>>, Json(request): Json<DisplayNameRequest>) -> StatusCode {
    let alias = match normalize_alias(&request.display_name) {
        Ok(alias) => alias,
        Err(status) => return status,
    };
    let provider = match providers::ModelRef::parse(&request.model) {
        Ok(model) => model.provider,
        Err(_) => return StatusCode::BAD_REQUEST,
    };
    if app.task.borrow().closed() { return StatusCode::CONFLICT; }
    // A display-only preference may be edited even with the engine stopped,
    // but only for a model known to the latest successfully discovered catalog.
    let mut cache = app.catalog_cache.lock().await;
    if !cache.names(provider).is_some_and(|names| names.contains(&request.model)) {
        return StatusCode::NOT_FOUND;
    }
    match cache.set_alias(request.model, alias) {
        Ok(()) => {
            drop(cache);
            app.task.send_modify(run::Snapshot::model_record_changed);
            StatusCode::NO_CONTENT
        }
        Err(error) => {
            eprintln!("Cannot save model alias: {error}");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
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
    fn aliases_override_imported_labels_and_survive_refresh_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model-catalog.json");
        let model = "rustingstrata::long-name".to_owned();
        let ollama = "long-name:latest".to_owned();
        let mut cache = CatalogCache::load(path.clone());
        cache.refresh(Some(std::slice::from_ref(&ollama)), Some(std::slice::from_ref(&model)),
            Some(BTreeMap::from([(model.clone(), "Imported".into())])));
        cache.set_alias(model.clone(), Some("RS short".into())).unwrap();
        cache.set_alias(ollama.clone(), Some("Ollama short".into())).unwrap();
        cache.refresh(None, None, Some(BTreeMap::from([(model.clone(), "New imported".into())])));
        let mut cache = CatalogCache::load(path.clone());
        assert_eq!(cache.display_labels()[&model], "RS short");
        assert_eq!(cache.display_labels()[&ollama], "Ollama short");
        assert_eq!(cache.names(providers::Provider::Ollama).unwrap(), std::slice::from_ref(&ollama));
        cache.set_alias(model.clone(), None).unwrap();
        let cache = CatalogCache::load(path);
        assert_eq!(cache.display_labels()[&model], "New imported");
        assert_eq!(cache.display_labels()[&ollama], "Ollama short");
    }

    #[test]
    fn alias_validation_and_reset() {
        assert_eq!(normalize_alias("  Inkling IQ3  ").unwrap(), Some("Inkling IQ3".into()));
        assert_eq!(normalize_alias("   ").unwrap(), None);
        assert!(normalize_alias(&"a".repeat(81)).is_err());
        assert!(normalize_alias("a\nb").is_err());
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
