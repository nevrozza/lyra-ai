//! HTTP adapter for saved project chats. Execution is shared with MCP and the queue.
use std::sync::Arc;
use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use serde_json::Value;
use crate::server::{
    App, execution::{RunPi, run_pi}, projects, sessions::Call, tool_output::ToolOutput,
};

pub(in crate::server) async fn run_project_chat(
    State(app): State<Arc<App>>,
    Json(request): Json<RunPi>,
) -> Result<Json<Value>, (StatusCode, String)> {
    if request.project_id.is_none() || request.project_session_id.is_none() {
        return Err((StatusCode::BAD_REQUEST, "Choose a project session".into()));
    }
    if request
        .request_id
        .as_deref()
        .is_some_and(|id| !projects::is_session_id(id))
    {
        return Err((StatusCode::BAD_REQUEST, "Invalid request_id".into()));
    }
    tokio::spawn(async move {
        let trace = Call::untracked(app.clone());
        match run_pi(
            app,
            request,
            &trace,
            projects::MessageOrigin::Dashboard,
            None,
        )
        .await
        {
            Ok(reply) if !reply.is_error => Ok(Json(ToolOutput::from(reply).into_result())),
            Ok(reply) => Err((StatusCode::BAD_REQUEST, reply.text)),
            Err(error) => Err((StatusCode::BAD_REQUEST, error)),
        }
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

