use std::{
    fs, io,
    path::PathBuf,
    sync::Arc,
};

use axum::{Json, Router, extract::{Query, State}, http::StatusCode, routing::get};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::{App, providers::{ModelRef, Provider, resolve_model}};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ModelStrategy {
    #[default]
    Tiers,
    Single,
}

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProjectModels {
    #[serde(default)]
    pub(super) strategy: ModelStrategy,
    #[serde(default)]
    pub(super) single: Option<String>,
    #[serde(default)]
    pub(super) keep_resident: bool,
    #[serde(default)]
    pub(super) warm_on_start: bool,
    #[serde(alias = "implement")]
    pub(super) medium: Option<String>,
    #[serde(alias = "fix")]
    pub(super) low: Option<String>,
    #[serde(alias = "review")]
    pub(super) high: Option<String>,
}

impl ProjectModels {
    pub(super) fn retained_model(&self) -> Option<&str> {
        (self.strategy == ModelStrategy::Single && self.keep_resident).then_some(self.single.as_deref()).flatten()
    }

    pub(super) fn startup_model(&self) -> Option<&str> {
        self.retained_model().filter(|_| self.warm_on_start)
    }

    // Older orchestrators still see the effective three roles. The saved
    // tier choices are preserved independently when switching to Single.
    pub(super) fn effective_roles(&self) -> serde_json::Value {
        match self.strategy {
            ModelStrategy::Single => serde_json::json!({"low":self.single,"medium":self.single,"high":self.single}),
            ModelStrategy::Tiers => serde_json::json!({"low":self.low,"medium":self.medium,"high":self.high}),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RoutingMode {
    #[default]
    Both,
    Ollama,
    Rustingstrata,
}

impl RoutingMode {
    pub(super) fn allows(self, provider: Provider) -> bool {
        match self {
            Self::Both => true,
            Self::Ollama => provider == Provider::Ollama,
            Self::Rustingstrata => provider == Provider::RustingStrata,
        }
    }

    pub(super) fn allows_model(self, name: &str) -> bool {
        ModelRef::parse(name).is_ok_and(|model| self.allows(model.provider))
    }

    pub(super) fn benchmark_analysis(self, app: &App) -> io::Result<serde_json::Value> {
        match self {
            Self::Both => app.benchmarks.combined_analysis(&app.strata_benchmarks),
            Self::Ollama => app.benchmarks.benchmark_analysis(),
            Self::Rustingstrata => app.strata_benchmarks.benchmark_analysis(),
        }
    }

    pub(super) fn save_analysis(self, app: &App, markdown: String, revision: String) -> io::Result<bool> {
        match self {
            Self::Both => app.benchmarks.save_combined_analysis(&app.strata_benchmarks, markdown, revision),
            Self::Ollama => app.benchmarks.save_benchmark_analysis(markdown, revision),
            Self::Rustingstrata => app.strata_benchmarks.save_benchmark_analysis(markdown, revision),
        }
    }
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Profiles {
    mode: RoutingMode,
    both: ProjectModels,
    ollama: ProjectModels,
    rustingstrata: ProjectModels,
}

impl Profiles {
    fn migrate(roles: ProjectModels) -> Self {
        let filtered = |mode: RoutingMode| ProjectModels {
            low: roles.low.clone().filter(|name| mode.allows_model(name)),
            medium: roles.medium.clone().filter(|name| mode.allows_model(name)),
            high: roles.high.clone().filter(|name| mode.allows_model(name)),
            single: roles.single.clone().filter(|name| mode.allows_model(name)),
            keep_resident: roles.keep_resident,
            warm_on_start: roles.warm_on_start,
            strategy: if roles.strategy == ModelStrategy::Single && roles.single.as_ref().is_some_and(|name|mode.allows_model(name)) {ModelStrategy::Single} else {ModelStrategy::Tiers},
        };
        Self {
            mode: RoutingMode::Both,
            ollama: filtered(RoutingMode::Ollama),
            rustingstrata: filtered(RoutingMode::Rustingstrata),
            both: roles,
        }
    }

    fn roles(&self, mode: RoutingMode) -> &ProjectModels {
        match mode {
            RoutingMode::Both => &self.both,
            RoutingMode::Ollama => &self.ollama,
            RoutingMode::Rustingstrata => &self.rustingstrata,
        }
    }

    fn roles_mut(&mut self, mode: RoutingMode) -> &mut ProjectModels {
        match mode {
            RoutingMode::Both => &mut self.both,
            RoutingMode::Ollama => &mut self.ollama,
            RoutingMode::Rustingstrata => &mut self.rustingstrata,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredProfiles {
    Profiles(Profiles),
    Legacy(ProjectModels),
}

pub(super) struct ProjectModelStore {
    path: PathBuf,
    current: Mutex<Profiles>,
}

impl ProjectModelStore {
    pub(super) fn load(path: PathBuf) -> io::Result<Self> {
        let current = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes).map_err(io::Error::other)? {
                StoredProfiles::Profiles(profiles) => profiles,
                StoredProfiles::Legacy(roles) => Profiles::migrate(roles),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Profiles::migrate(ProjectModels::default())
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            path,
            current: Mutex::new(current),
        })
    }

    pub(super) async fn mode(&self) -> RoutingMode {
        self.current.lock().await.mode
    }

    pub(super) async fn snapshot(&self) -> (RoutingMode, ProjectModels) {
        let current = self.current.lock().await;
        (current.mode, current.roles(current.mode).clone())
    }

    pub(super) async fn get(&self) -> ProjectModels {
        self.snapshot().await.1
    }

    async fn get_for(&self, mode: Option<RoutingMode>) -> ProjectModels {
        let current = self.current.lock().await;
        current.roles(mode.unwrap_or(current.mode)).clone()
    }

    async fn set_mode(&self, mode: RoutingMode) -> Result<RoutingMode, (StatusCode, String)> {
        let mut current = self.current.lock().await;
        if current.mode != mode {
            let mut next = current.clone();
            next.mode = mode;
            *current = persist(self.path.clone(), next).await?;
        }
        Ok(current.mode)
    }

    async fn save(&self, mode: Option<RoutingMode>, requested: ProjectModels, resolve: impl Fn(&str) -> Result<String, (StatusCode, String)> + Send + 'static) -> Result<ProjectModels, (StatusCode, String)> {
        let mut current = self.current.lock().await;
        let mode = mode.unwrap_or(current.mode);
        let previous = current.roles(mode).clone();
        if requested.warm_on_start && !requested.keep_resident {
            return Err((StatusCode::BAD_REQUEST, "Startup warmup requires keeping the primary model resident".into()));
        }
        if requested.strategy == ModelStrategy::Single && requested.single.is_none() {
            return Err((StatusCode::BAD_REQUEST, "Select a model for the single-model strategy".into()));
        }
        if previous == requested {
            return Ok(previous);
        }
        let validated = tokio::task::spawn_blocking(move || {
            let mut requested = requested;
            let changes = [
                (&previous.medium, &mut requested.medium),
                (&previous.low, &mut requested.low),
                (&previous.high, &mut requested.high),
                (&previous.single, &mut requested.single),
            ];
            for (old, new) in changes {
                if let Some(name) = new.as_deref() {
                    if !mode.allows_model(name) {
                        return Err((StatusCode::BAD_REQUEST, format!("Model is outside routing profile: {name}")));
                    }
                    if old != new {
                        *new = Some(resolve(name)?);
                    }
                }
            }
            Ok(requested)
        }).await.map_err(storage_error)??;
        let mut next = current.clone();
        *next.roles_mut(mode) = validated.clone();
        *current = persist(self.path.clone(), next).await?;
        Ok(validated)
    }
}

async fn persist(path: PathBuf, profiles: Profiles) -> Result<Profiles, (StatusCode, String)> {
    tokio::task::spawn_blocking(move || {
        lyra_workspace::storage::write_json(&path, &profiles).map_err(storage_error)?;
        Ok(profiles)
    }).await.map_err(storage_error)?
}

fn storage_error(error: impl std::fmt::Display) -> (StatusCode, String) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Не удалось сохранить уровни интеллекта моделей. {error}"),
    )
}

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/model/intelligence", get(get_roles).post(set_roles))
        .route("/model/routing", get(get_mode).post(set_mode))
}

#[derive(Deserialize)]
struct ProfileQuery { mode: Option<RoutingMode> }

#[derive(Deserialize)]
struct ModeRequest { mode: RoutingMode }

async fn get_mode(State(app): State<Arc<App>>) -> Json<RoutingMode> {
    Json(app.project_models.mode().await)
}

async fn set_mode(State(app): State<Arc<App>>, Json(request): Json<ModeRequest>) -> Result<Json<RoutingMode>, (StatusCode, String)> {
    // Finish the atomic preference update even if the HTTP client disconnects.
    tokio::spawn(async move { app.project_models.set_mode(request.mode).await })
        .await.map_err(storage_error)?.map(Json)
}

async fn get_roles(State(app): State<Arc<App>>, Query(query): Query<ProfileQuery>) -> Json<ProjectModels> {
    Json(match query.mode {
        Some(mode) => app.project_models.get_for(Some(mode)).await,
        None => app.project_models.get().await,
    })
}

async fn set_roles(
    State(app): State<Arc<App>>,
    Query(query): Query<ProfileQuery>,
    Json(roles): Json<ProjectModels>,
) -> Result<Json<ProjectModels>, (StatusCode, String)> {
    tokio::spawn(async move {
        let store = app.clone();
        app.project_models.save(query.mode, roles, move |name| {
            let provider = ModelRef::parse(name).map_err(|error| (StatusCode::BAD_REQUEST, error))?.provider;
            // Roles are saved preferences, not permission to execute an offline model.
            let installed = provider.preference_catalog(&store)
                .map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?;
            resolve_model(&installed, name).map_err(|error| (StatusCode::BAD_REQUEST, error))
        }).await
    })
        .await
        .map_err(storage_error)?
        .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn persisted_roles_override_defaults_and_can_be_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project-models.json");
        fs::write(
            &path,
            r#"{"implement":"worker:latest","fix":null,"review":"reviewer:latest"}"#,
        )
        .unwrap();
        let store = ProjectModelStore::load(path.clone()).unwrap();
        assert_eq!(store.get().await.high.as_deref(), Some("reviewer:latest"));
        store
            .save(None, ProjectModels {
                medium: Some("worker:latest".into()),
                low: None,
                high: None,
                ..Default::default()
            }, |_| panic!("unchanged roles do not require a catalog lookup"))
            .await
            .unwrap();
        let reopened = ProjectModelStore::load(path).unwrap().get().await;
        assert_eq!(reopened.medium.as_deref(), Some("worker:latest"));
        assert!(reopened.high.is_none());
    }

    #[tokio::test]
    async fn single_model_preserves_tiers_and_exposes_effective_roles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roles.json");
        let store = ProjectModelStore::load(path.clone()).unwrap();
        let tiers = ProjectModels { low: Some("small".into()), high: Some("large".into()), ..Default::default() };
        store.save(None, tiers.clone(), |name| Ok(name.into())).await.unwrap();
        let single = ProjectModels { strategy: ModelStrategy::Single, single: Some("large".into()), keep_resident:true, warm_on_start:true, ..tiers.clone() };
        store.save(None, single.clone(), |name| Ok(name.into())).await.unwrap();
        let reopened = ProjectModelStore::load(path).unwrap();
        let profile = reopened.get().await;
        assert_eq!(profile.effective_roles(), serde_json::json!({"low":"large","medium":"large","high":"large"}));
        assert_eq!(profile.low.as_deref(), Some("small"));
        assert_eq!(profile.retained_model(),Some("large"));
        assert_eq!(profile.startup_model(),Some("large"));
        assert!(reopened.save(None,ProjectModels{keep_resident:false,..profile.clone()},|_|unreachable!()).await.is_err());
        assert!(reopened.save(None, ProjectModels { strategy: ModelStrategy::Single, ..Default::default() }, |_| unreachable!()).await.is_err());
        reopened.save(None, ProjectModels { strategy: ModelStrategy::Tiers, ..profile }, |_| unreachable!()).await.unwrap();
        let tier_profile=reopened.get().await;
        assert_eq!(tier_profile.effective_roles(), tiers.effective_roles());
        assert_eq!(tier_profile.retained_model(),None);
        assert_eq!(tier_profile.startup_model(),None);
    }

    #[tokio::test]
    async fn profiles_migrate_and_persist_independently() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roles.json");
        fs::write(&path, r#"{"low":"local:latest","medium":"rustingstrata::qwen","high":null}"#).unwrap();
        let store = ProjectModelStore::load(path.clone()).unwrap();
        assert_eq!(store.mode().await, RoutingMode::Both);
        assert!(store.get_for(Some(RoutingMode::Ollama)).await.medium.is_none());
        assert!(store.get_for(Some(RoutingMode::Rustingstrata)).await.low.is_none());
        store.set_mode(RoutingMode::Rustingstrata).await.unwrap();
        assert!(store.save(None, ProjectModels {
            low: Some("local:latest".into()), ..Default::default()
        }, |_| panic!("excluded model must not be resolved")).await.is_err());
        store.save(None, ProjectModels::default(), |_| unreachable!()).await.unwrap();
        let reopened = ProjectModelStore::load(path).unwrap();
        assert_eq!(reopened.mode().await, RoutingMode::Rustingstrata);
        assert!(reopened.get().await.medium.is_none());
        assert_eq!(reopened.get_for(Some(RoutingMode::Both)).await.medium.as_deref(), Some("rustingstrata::qwen"));
        assert_eq!(reopened.get_for(Some(RoutingMode::Ollama)).await.low.as_deref(), Some("local:latest"));
    }
}
