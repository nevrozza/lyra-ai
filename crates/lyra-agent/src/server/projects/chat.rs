//! HTTP adapter for saved project chats. Execution is shared with MCP and the queue.
use std::{fs, io, path::PathBuf, sync::Arc};
use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use crate::server::{
    App, execution::{RunPi, run_pi}, projects, sessions::Call, tool_output::ToolOutput,
};

// Commit a receipt before inference can touch a workspace. A pending
// receipt is never replayed after a crash: the old worker may have made
// changes. Completed receipts return the original response.
#[derive(Deserialize, Serialize)]
struct Receipt {
    revision: String,
    reply: Option<SavedReply>,
}

#[derive(Clone, Deserialize, Serialize)]
enum SavedReply {
    Success(Value),
    Error(String),
}

impl SavedReply {
    fn response(self) -> super::Result<Json<Value>> {
        match self {
            Self::Success(value) => Ok(Json(value)),
            Self::Error(error) => Err((StatusCode::BAD_REQUEST, error)),
        }
    }
}

impl super::Store {
    pub(super) fn receipt_directory(&self, session: u64) -> PathBuf {
        self.directory.join("chat-requests").join(session.to_string())
    }

    fn receipt_path(&self, session: u64, id: &str) -> PathBuf {
        // Encode validated IDs to avoid filesystem case folding on Windows.
        let encoded: String = id.bytes().map(|byte| format!("{byte:02x}")).collect();
        self.receipt_directory(session).join(format!("{encoded}.json"))
    }

    fn claim_request(&self, project: u64, session: u64, id: &str, revision: &str)
        -> super::Result<Option<SavedReply>>
    {
        let _guard = self.lock.lock().expect("project store lock");
        let catalog = self.snapshot()?;
        let project = catalog.projects.iter().find(|item| item.id == project)
            .ok_or_else(|| super::missing("Project"))?;
        let chat = project.session(session)?;
        let path = self.receipt_path(session, id);
        match fs::read(&path) {
            Ok(bytes) => {
                let receipt: Receipt = serde_json::from_slice(&bytes).map_err(super::storage)?;
                if receipt.revision != revision {
                    return Err((StatusCode::CONFLICT, "request_id already belongs to a different request".into()));
                }
                return receipt.reply.map(Some).ok_or_else(|| (StatusCode::CONFLICT,
                    "Запрос уже принят, но его результат ещё не сохранён или выполнение было прервано. Проверьте историю и рабочие файлы; повторный запуск с этим ID запрещён.".into()));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(super::storage(error)),
        }
        project.ensure_active()?;
        chat.ensure_active()?;
        lyra_workspace::storage::write_json(&path, &Receipt { revision: revision.into(), reply: None })
            .map_err(super::storage)?;
        Ok(None)
    }

    fn finish_request(&self, session: u64, id: &str, reply: SavedReply) -> super::Result<()> {
        let _guard = self.lock.lock().expect("project store lock");
        // Do not recreate a removed chat's receipt after archival deletion.
        let catalog = self.snapshot()?;
        if !catalog.projects.iter().any(|project| project.sessions.iter().any(|chat| chat.id == session)) {
            return Ok(());
        }
        let path = self.receipt_path(session, id);
        let mut receipt: Receipt = serde_json::from_slice(&fs::read(&path).map_err(super::storage)?)
            .map_err(super::storage)?;
        receipt.reply = Some(reply);
        lyra_workspace::storage::write_json(&path, &receipt).map_err(super::storage)
    }
}

pub(in crate::server) async fn run_project_chat(
    State(app): State<Arc<App>>,
    Json(payload): Json<Value>,
) -> super::Result<Json<Value>> {
    let request: RunPi = serde_json::from_value(payload.clone())
        .map_err(|error| (StatusCode::UNPROCESSABLE_ENTITY, error.to_string()))?;
    let (Some(project), Some(session)) = (request.project_id, request.project_session_id) else {
        return Err((StatusCode::BAD_REQUEST, "Choose a project session".into()));
    };
    if project == 0 || session == 0 {
        return Err((StatusCode::BAD_REQUEST, "Choose a project session".into()));
    }
    let request_id = request.request_id.clone();
    if request_id.as_deref().is_some_and(|id| !projects::is_session_id(id)) {
        return Err((StatusCode::BAD_REQUEST, "Invalid request_id".into()));
    }
    let revision = request_id.as_ref().map(|_| {
        // Same accidental-reuse protection as queue batch_id.
        format!("v1:{}", crate::benchmark::stable_revision(payload.to_string().as_bytes()))
    });
    tokio::spawn(async move {
        if let (Some(id), Some(revision)) = (request_id.as_ref(), revision) {
            let id = id.clone();
            if let Some(reply) = projects::work(app.clone(), move |app|
                app.projects.claim_request(project, session, &id, &revision)).await? {
                return reply.response();
            }
        }
        let trace = Call::untracked(app.clone());
        let reply = match run_pi(
            app.clone(), request, &trace, projects::MessageOrigin::Dashboard, None,
        ).await {
            Ok(reply) if !reply.is_error => SavedReply::Success(ToolOutput::from(reply).into_result()),
            Ok(reply) => SavedReply::Error(reply.text),
            Err(error) => SavedReply::Error(error),
        };
        if let Some(id) = request_id {
            let saved = reply.clone();
            if let Err((_, error)) = projects::work(app, move |app|
                app.projects.finish_request(session, &id, saved)).await {
                return Err((StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Выполнение завершилось, но результат запроса не удалось сохранить. Не запускайте его повторно без проверки истории и файлов: {error}")));
            }
        }
        reply.response()
    })
    .await
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

#[derive(Deserialize)]
pub(in crate::server) struct StopProjectChat {
    delegation_id: u64,
    project_session_id: u64,
}

pub(in crate::server) async fn stop_project_chat(
    State(app): State<Arc<App>>,
    Json(request): Json<StopProjectChat>,
) -> StatusCode {
    if app.task.send_if_modified(|snapshot| {
        snapshot.stop_project_delegation(request.delegation_id, request.project_session_id)
    }) {
        let session_id = request.project_session_id;
        if let Err((_, error)) = projects::work(app.clone(), move |app| {
            app.projects.record_user_stop(session_id)
        }).await {
            eprintln!("Could not persist user stop: {error}");
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
        app.task.send_modify(crate::run::Snapshot::projects_changed);
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

