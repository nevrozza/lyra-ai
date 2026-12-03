use std::{path::PathBuf, sync::Arc};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::Deserialize;

use super::App;

pub(super) use lyra_workspace::skills::{Store, IMPLEMENT, FIX, REVIEW, is_role_skill, prompt_catalog, selected_manifest, resource_path, split_frontmatter};
use lyra_workspace::skills::{Skill, UploadedFile, HttpError};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetEnabled {
    name: String,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveSkill {
    name: String,
}

#[derive(Deserialize)]
struct Import {
    path: PathBuf,
}

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/skills", get(list).post(install))
        .route("/skills/enabled", post(set_enabled))
        .route("/skills/remove", post(remove))
        .route(
            "/skills/upload",
            post(upload).layer(DefaultBodyLimit::max(24 * 1024 * 1024)),
        )
}

async fn list(State(app): State<Arc<App>>) -> Result<Json<Vec<Skill>>, HttpError> {
    tokio::task::spawn_blocking(move || app.skills.list().map(Json))
        .await
        .map_err(storage_error)?
        .map_err(storage_error)
}

async fn install(
    State(app): State<Arc<App>>,
    Json(import): Json<Import>,
) -> Result<(StatusCode, Json<Skill>), HttpError> {
    tokio::task::spawn_blocking(move || {
        app.skills
            .install(&import.path)
            .map(|skill| {
                app.task.send_modify(crate::run::Snapshot::skills_changed);
                (StatusCode::CREATED, Json(skill))
            })
    })
    .await
    .map_err(storage_error)?
}

async fn upload(
    State(app): State<Arc<App>>,
    Json(files): Json<Vec<UploadedFile>>,
) -> Result<(StatusCode, Json<Skill>), HttpError> {
    tokio::task::spawn_blocking(move || {
        app.skills
            .upload(files)
            .map(|skill| {
                app.task.send_modify(crate::run::Snapshot::skills_changed);
                (StatusCode::CREATED, Json(skill))
            })
    })
    .await
    .map_err(storage_error)?
}

async fn set_enabled(
    State(app): State<Arc<App>>,
    Json(input): Json<SetEnabled>,
) -> Result<Json<Skill>, HttpError> {
    tokio::task::spawn_blocking(move || {
        let skill = app.skills.set_enabled(&input.name, input.enabled)?;
        app.task.send_modify(crate::run::Snapshot::skills_changed);
        Ok(Json(skill))
    })
        .await
        .map_err(storage_error)?
}

async fn remove(
    State(app): State<Arc<App>>,
    Json(input): Json<RemoveSkill>,
) -> Result<StatusCode, HttpError> {
    tokio::task::spawn_blocking(move || {
        let snapshot = app.task.borrow();
        if snapshot.busy() {
            return Err((StatusCode::CONFLICT, "Дождитесь завершения активных запусков перед удалением скилла.".into()));
        }
        app.skills.remove(&input.name)?;
        drop(snapshot);
        app.task.send_modify(crate::run::Snapshot::skills_changed);
        Ok(StatusCode::NO_CONTENT)
    }).await.map_err(storage_error)?
}

fn storage_error(error: impl std::fmt::Display) -> HttpError {
    (StatusCode::INTERNAL_SERVER_ERROR, format!("Не удалось открыть хранилище скиллов Lyra. {error}"))
}
