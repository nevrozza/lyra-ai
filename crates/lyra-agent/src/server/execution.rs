//! Shared execution of saved chats and queued work. No HTTP or JSON-RPC handling.
use std::{num::NonZeroU32, panic::AssertUnwindSafe, path::PathBuf, sync::Arc};

use futures_util::FutureExt;
use serde::{Deserialize, Serialize};

use crate::{benchmark, run::{ContextNotice, DelegationScope, RunPhase}};
use super::{
    App,
    context_policy::{AutoChoice, plan_context},
    models::model_settings,
    pi,
    projects::{self, ChatMode},
    providers::{ModelRef, Provider},
    sessions::{Call, Kind},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RunPi {
    model: String,
    workspace: Option<PathBuf>,
    pub(super) project_id: Option<u64>,
    pub(super) project_session_id: Option<u64>,
    pub(super) request_id: Option<String>,
    mode: Option<ChatMode>,
    context_tokens: Option<NonZeroU32>,
    #[serde(skip)]
    chat_session_id: Option<u64>,
    #[serde(skip)]
    context_selection: Option<AutoChoice>,
    prompt: String,
    skills: Option<Vec<String>>,
    // Older clients may still send this field. It never grants permission.
    #[serde(rename = "allow_commands")]
    _allow_commands: Option<bool>,
    role: Option<pi::Role>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct PiContext {
    pub(super) context_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notice: Option<ContextNotice>,
}

#[derive(Serialize)]
pub(super) struct GenerationInfo {
    stop_reason: Option<String>,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    text_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<PiContext>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_progress: Option<pi::WorkProgress>,
}

pub(super) struct Outcome {
    pub(super) text: String,
    pub(super) is_error: bool,
    pub(super) generation: GenerationInfo,
}

pub(super) fn validate_pi_generation(prompt: &str) -> Result<(), String> {
    if prompt.trim().is_empty() {
        return Err("Prompt is empty".into());
    }
    Ok(())
}

fn require_saved_chat(project: Option<u64>, chat: Option<u64>) -> Result<(u64, u64), String> {
    match (project, chat) {
        (Some(project), Some(chat)) if project > 0 && chat > 0 => Ok((project, chat)),
        _ => Err("Model inference requires an existing saved project chat: provide project_id and project_session_id. Use save_project and create_project_session first, or enqueue a project task.".into()),
    }
}

pub(super) fn report_phase(app: &App, id: u64, phase: RunPhase) {
    if app.task.send_if_modified(|snapshot| snapshot.set_delegation_phase(id, phase)) && app.compute.is_some() {
        lyra_protocol::client_connection::connection_log(&format!("host: delegation {id} phase {phase:?}"));
    }
}

pub(super) async fn run_pi(
    app: Arc<App>,
    request: RunPi,
    trace: &Call,
    origin: projects::MessageOrigin,
    reserved: Option<u64>,
) -> Result<Outcome, String> {
    validate_pi_generation(&request.prompt)?;
    if reserved.is_none() && matches!(origin, projects::MessageOrigin::Orchestrator)
        && !app.project_models.mode().await.allows_model(&request.model)
    {
        return Err(format!("Model is outside active routing profile: {}", request.model));
    }
    let (project_id, owner_id) = require_saved_chat(request.project_id, request.project_session_id)?;
    if let Some(compute) = &app.compute {
        if !compute.has_root(project_id) || request.workspace.is_some() {
            return Err("COMPUTE_ONLY: remote project and workspace are pinned".into());
        }
    }
    // Direct chats must resolve their project scope under the same admission
    // lock as archive, mode/folder changes and queue reservations. Queued
    // workers already have their reservation and persisted Running state.
    let admission = if reserved.is_none() {
        Some(projects::queue::direct_admission(&app).await?)
    } else {
        None
    };
    let session_id = Some(owner_id);
    let requested_workspace = request.workspace;
    let chat_session_id = request.chat_session_id.unwrap_or(owner_id);
    let task_project = projects::work(app.clone(), move |app| {
        app.projects.task(project_id, Some(chat_session_id), requested_workspace.as_deref())
    })
    .await
    .map_err(|(_, error)| error)?;
    if app.compute.is_some() && !task_project.project.folders.is_empty() {
        return Err("COMPUTE_ONLY: refusing a project with local folders".into());
    }
    if reserved.is_none() && task_project.project.has_pending_task(owner_id) {
        return Err("Дождитесь завершения задачи в очереди или отмените её.".into());
    }
    let project = task_project;
    let workspace = &project.workspace;
    let saved_mode = project.mode;
    if let Some((expected, current)) = request.mode.zip(saved_mode)
        && expected != current
    {
        return Err(format!(
            "Режим чата изменился: сейчас {}, ожидался {}.",
            current.as_str(),
            expected.as_str(),
        ));
    }
    let mode = saved_mode.or(request.mode).unwrap_or_default();
    let dashboard = matches!(origin, projects::MessageOrigin::Dashboard);
    let text_only = mode == ChatMode::Chat;
    if text_only && request.role.is_some() {
        return Err("role requires Work mode".into());
    }
    let requested_context = request.context_tokens.map(NonZeroU32::get);
    let store = app.clone();
    let requested = request.model;
    let (model, engine, (mut tokens, think, code_mode)) = tokio::task::spawn_blocking(move || {
        let engine = ModelRef::parse(&requested)?.provider;
        let model = engine.resolve(&store, &requested)?;
        let worker = engine.pi(Some(&store))?;
        let settings = engine.dispatch_settings(&store, &worker, &model, requested_context, text_only, dashboard)?;
        Ok::<_, String>((model, engine, settings))
    }).await.map_err(|error| error.to_string())??;
    let scope = DelegationScope::Project {
        session_id,
        work: !text_only,
    };
    let mut selection = request.context_selection.unwrap_or_else(|| AutoChoice::manual(tokens));
    let delegation = match reserved {
        Some(id) => {
            if tokens.is_none() {
                return Err(format!("Auto context unavailable: {}. Run full benchmark or set context_tokens explicitly.", selection.reason));
            }
            id
        }
        None => {
            if app.compute.is_some() && app.task.borrow().active_delegation_count() != 0 {
                return Err("Remote workspace is busy; wait for its current task".into());
            }
            if !engine.permits(&app.task.borrow()) || !app.task.borrow().can_begin_delegation(&model, scope) {
                return Err("Lyra is busy, stopped, or the project chat is already active".into());
            }
            selection = plan_context(&app, engine, &model, tokens, 1, 1).await?
                .ok_or("No safe automatic context available while other models are starting or running; wait or specify context_tokens explicitly")?;
            tokens = selection.tokens;
            if tokens.is_none() {
                return Err(format!("Auto context unavailable: {}. Run full benchmark or set context_tokens explicitly.", selection.reason));
            }
            let id = begin_delegation(&app, &model, scope)?;
            app.task.send_modify(|state| state.set_delegation_context_tokens(id, tokens));
            id
        }
    };
    drop(admission);
    if app.compute.is_some() {
        lyra_protocol::client_connection::connection_log(&format!("host: delegation {delegation} admitted; preparing"));
    }
    let context_window = tokens.expect("Pi context selected before delegation");
    app.task.send_modify(|state| state.set_context_selection(delegation, context_window, selection.source, selection.reason));
    if app.resources.limits().collect_runtime {
        // Runtime profiling is optional. For paired work never queue behind
        // LAN dashboard telemetry or an unavailable secondary engine just
        // to capture a baseline. The periodic sampler will observe the run.
        if app.compute.is_none() {
            super::runtime::sample_metrics(&app, false).await;
        }
        let record = if selection.source == "measured" && engine == Provider::RustingStrata {
            model_settings(&app,&model).ok()
        } else { None };
        let cache = if app.compute.is_some() {
            app.metrics.try_lock().ok()
        } else {
            Some(app.metrics.lock().await)
        };
        let baseline=cache.as_ref().and_then(|cache| cache.peek())
            .filter(|(at,_)|at.elapsed()<std::time::Duration::from_secs(8));
        let identity=if engine==Provider::Ollama {
            baseline.and_then(|(_,metrics)|benchmark::current_runtime_identity(metrics,&model))
        }else if selection.source=="measured" {
            record.as_ref().and_then(|r|r.provider_profile.as_ref()).map(|p|p.identity.clone())
        }else{None};
        app.runtime_profiles.begin(delegation,&model,context_window,identity,think.as_ref(),code_mode,
            app.task.borrow().active_delegation_count()>1,baseline.map(|(_,metrics)|metrics),app.resources.limits());
    }
    let context_description = format!("{context_window} tokens; {}: {}", selection.source, selection.reason);
    trace.event(Kind::Pi, "Context window", &context_description, None);
    let skill_store = app.clone();
    let selected = if text_only || app.compute.is_some() { Some(Vec::new()) } else { request.skills };
    let role = request.role;
    let (skills, role_skill_enabled) = match tokio::task::spawn_blocking(move || {
        let skills = skill_store.skills.paths(selected.as_deref())?;
        let role_skill_enabled = match role {
            Some(role) if !text_only && skill_store.compute.is_none() => skill_store.skills.enabled(role.skill_name())?,
            _ => false,
        };
        Ok::<_, String>((skills, role_skill_enabled))
    }).await {
        Ok(Ok(selection)) => selection,
        result => {
            if reserved.is_none() {
                if finish_delegation(&app, delegation, false).await {
                    return Ok(user_cancelled_output(trace, context_window));
                }
            }
            return Err(match result {
                Ok(Err(error)) => error,
                _ => "Could not read installed Pi skills".into(),
            });
        }
    };
    report_phase(&app, delegation, RunPhase::PreparingProvider);
    let store = app.clone();
    let target = model.clone();
    let prepared = tokio::task::spawn_blocking(move || engine.prepare_worker(&store, &target, context_window))
        .await.map_err(|error| error.to_string()).and_then(|result| result);
    let provider = match prepared {
        Ok(worker) => worker,
        Err(error) => {
            app.runtime_profiles.outcome(delegation, Some(&error), None, None);
            if reserved.is_none() && finish_delegation(&app, delegation, false).await {
                return Ok(user_cancelled_output(trace, context_window));
            }
            return Err(error);
        }
    };
    let config = app
        .pi_agent_dir
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join(format!("lyra-pi-{}", std::process::id())));
    let result = {
        let mut state = app.task.subscribe();
        let task = pi::Task {
            trace,
            skills: &skills,
            agents_file: &app.agents_file,
            project: Some(&project),
            origin,
            text_only,
            model: &model,
            provider: &provider,
            delegation,
            context_window: Some(context_window),
            context_description: &context_description,
            think: think.as_ref(),
            code_mode,
            role: request.role,
            role_skill_enabled,
            request_id: (dashboard || reserved.is_some())
                .then_some(request.request_id.as_deref())
                .flatten(),
        };
        tokio::select! {
            biased;
            cancelled = async {
                // Drop the watch borrow before cancellation can drop a pending command.
                state.wait_for(|snapshot| snapshot.closed() || snapshot.delegation_stopping(delegation))
                    .await.is_ok_and(|snapshot| !snapshot.closed())
            } => {
                if cancelled { None } else { Some(Err("Lyra stopped".into())) }
            },
            result = AssertUnwindSafe(pi::run(workspace, &model, &request.prompt, &config, tokens, Some(task)))
                .catch_unwind() => Some(match result {
                    Ok(reply) => reply,
                    Err(_) => Err("Pi failed with an internal Lyra error".into()),
                }),
        }
    };
    let Some(result) = result else {
        finish_delegation(&app, delegation, false).await;
        return Ok(user_cancelled_output(trace, context_window));
    };
    let error = match &result {
        Ok(reply) => reply.error.as_deref(),
        Err(error) => Some(error.as_str()),
    };
    app.runtime_profiles.outcome(delegation,error,result.as_ref().ok().map(|reply|&reply.agent_usage),
        result.as_ref().ok().and_then(|reply|reply.observed_context_tokens));
    if let Some(error) = error {
        trace.event(Kind::Pi, "Pi", error, Some("error"));
    }
    let context_full = error.is_some_and(pi::is_context_overflow)
        || result.as_ref().is_ok_and(|reply| reply.context_overflow);
    if context_full {
        app.task.send_if_modified(|snapshot| {
            snapshot.delegation_context(delegation, ContextNotice::Full)
        });
    }
    let context = Some(PiContext {
        context_tokens: context_window,
        notice: app.task.borrow().context_notice(delegation),
    });
    if finish_delegation(&app, delegation, !context_full && error.is_none()).await {
        return Ok(user_cancelled_output(trace, context_window));
    }
    if context_full {
        let work_progress = result.as_ref().ok().and_then(|reply| reply.work_progress.clone());
        let evidence = work_progress.as_ref().map(pi::WorkProgress::recovery_note).unwrap_or_default();
        return Ok(Outcome {
            text: format!(
                "Контекст модели заполнен. Окно Pi: {context_window} токенов. Увеличьте окно или начните новый чат с кратким состоянием задачи.{evidence}"
            ),
            is_error: true,
            generation: GenerationInfo {
                stop_reason: Some("context_full".into()),
                truncated: true,
                text_only: text_only.then_some(true),
                context,
                work_progress,
            },
        });
    }
    let reply = result?;
    let is_error = reply.error.is_some();
    if reserved.is_none() && !is_error && !reply.text.trim().is_empty()
        && !matches!(reply.stop_reason.as_deref(), Some("aborted" | "error"))
        && let Some(session_id) = project.session_id
    {
        let project_id = project.project.id;
        let text = reply.text.clone();
        let truncated = reply.truncated;
        let timestamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().as_millis() as u64;
        match projects::work(app.clone(), move |app| app.projects.record_group_answer(
            project_id, session_id, &text, truncated, timestamp
        )).await {
            Ok(true) => app.task.send_modify(crate::run::Snapshot::projects_changed),
            Ok(false) => {},
            Err((_, error)) => trace.event(Kind::Pi, "Group context", &error, Some("error")),
        }
    }
    let status = if reply.stop_reason.as_deref() == Some("length") {
        " (output limit reached)"
    } else if reply.truncated {
        " (partial answer)"
    } else {
        ""
    };
    let evidence = reply.work_progress.as_ref().map(pi::WorkProgress::recovery_note).unwrap_or_default();
    Ok(Outcome {
        text: reply
            .error
            .map(|error| format!("{error}{evidence}"))
            .unwrap_or_else(|| format!("{model}{status}\n{}", reply.text)),
        is_error,
        generation: GenerationInfo {
            stop_reason: reply.stop_reason,
            truncated: reply.truncated,
            text_only: text_only.then_some(true),
            context,
            work_progress: reply.work_progress,
        },
    })
}

pub(super) fn queued_request(
    key: &projects::SessionKey,
    model: String,
    input: projects::queue::Prompt,
    role: Option<pi::Role>,
    chat_session_id: Option<u64>,
    selection: AutoChoice,
) -> RunPi {
    RunPi {
        model,
        prompt: input.prompt,
        skills: input.skills,
        context_tokens: input.context_tokens,
        chat_session_id,
        context_selection: Some(selection),
        workspace: None,
        project_id: Some(key.project_id),
        project_session_id: Some(key.project_session_id),
        request_id: Some(format!("queue-{}", key.project_session_id)),
        mode: Some(ChatMode::Work),
        _allow_commands: None,
        role,
    }
}

pub(super) async fn run_queued(
    app: Arc<App>,
    request: RunPi,
    origin: projects::MessageOrigin,
    delegation: u64,
) -> (projects::queue::Status, projects::queue::JobResult) {
    use projects::queue::{JobResult, Status};

    let trace = Call::untracked(app.clone());
    let result = run_pi(app.clone(), request, &trace, origin, Some(delegation)).await;
    let mut pending = {
        let snapshot = app.task.borrow();
        snapshot
            .has_delegation(delegation)
            .then(|| snapshot.delegation_stopping(delegation))
    };
    if pending.is_some() {
        pending = Some(finish_delegation(&app, delegation, false).await);
    }
    match result {
        Ok(reply) => {
            let GenerationInfo { stop_reason, truncated, context, work_progress, .. } = reply.generation;
            let status = match stop_reason.as_deref() {
                Some(projects::USER_STOP_REASON) => Status::Cancelled,
                Some("context_full") => Status::ContextFull,
                Some("length") => Status::OutputLimit,
                Some("file_conflict" | "task_blocked" | "task_incomplete") => Status::Blocked,
                _ if app.task.borrow().closed() && (reply.is_error || truncated || stop_reason.as_deref() != Some("stop")) => Status::Interrupted,
                _ if reply.is_error => Status::Failed,
                _ if truncated || stop_reason.as_deref() != Some("stop") => Status::Blocked,
                _ => Status::Completed,
            };
            (
                status,
                JobResult {
                    text: reply.text,
                    stop_reason,
                    truncated,
                    context,
                    work_progress,
                },
            )
        }
        Err(text) => (
            if pending == Some(true) {
                Status::Cancelled
            } else if app.task.borrow().closed() {
                Status::Interrupted
            } else {
                Status::Failed
            },
            JobResult {
                text: if pending == Some(true) { projects::USER_STOP_TEXT.into() } else { text },
                stop_reason: if pending == Some(true) { Some(projects::USER_STOP_REASON.into()) } else if app.task.borrow().closed() { Some("interrupted".into()) } else { None },
                truncated: pending != Some(true) && app.task.borrow().closed(),
                context: None,
                work_progress: None,
            },
        ),
    }
}

fn begin_delegation(app: &App, model: &str, scope: DelegationScope) -> Result<u64, String> {
    let mut id = None;
    app.task.send_if_modified(|snapshot| {
        id = snapshot.begin_delegation(model, scope);
        id.is_some()
    });
    id.ok_or_else(|| "Lyra is busy, stopped, or the project chat is already active".into())
}

fn user_cancelled_output(trace: &Call, context_window: u32) -> Outcome {
    let text = projects::USER_STOP_TEXT;
    trace.event(Kind::Pi, "Остановлено пользователем", text, Some("ok"));
    Outcome {
        text: text.into(),
        is_error: false,
        generation: GenerationInfo {
            stop_reason: Some(projects::USER_STOP_REASON.into()),
            truncated: false,
            text_only: None,
            context: Some(PiContext { context_tokens: context_window, notice: None }),
            work_progress: None,
        },
    }
}

async fn finish_delegation(app: &App, id: u64, succeeded: bool) -> bool {
    {
        let mut cache=app.metrics.lock().await;
        if let Some((at,metrics))=cache.peek() {
            app.runtime_profiles.observe(at,metrics,app.task.borrow().active_delegation_count()>1);
        }
        cache.invalidate();
    }
    let mut stopped = false;
    app.task.send_modify(|snapshot| {
        stopped = snapshot.delegation_stopping(id);
        snapshot.finish_delegation(id, succeeded && !stopped);
    });
    app.fifo.wake();
    if app.runtime_profiles.finish(id,succeeded&&!stopped,stopped) {
        app.task.send_modify(crate::run::Snapshot::model_record_changed);
    }
    stopped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_inference_requires_both_saved_ids() {
        for (project, chat) in [(None, None), (Some(1), None), (None, Some(2)), (Some(0), Some(2)), (Some(1), Some(0))] {
            assert!(require_saved_chat(project, chat).is_err());
        }
        assert_eq!(require_saved_chat(Some(1), Some(2)).unwrap(), (1, 2));
    }
}
