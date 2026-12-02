//! One host scheduler. Catalog IDs and snapshots remain scope-local.
use super::{App, DispatchInfo, JobResult, Result, Status, TaskView, invalid, work};
use crate::{
    ollama,
    run::{DelegationScope, Snapshot},
    server::{ai_settings::AI_SETTINGS, context_policy, providers::{ModelRef, Provider}},
};
use std::{collections::BTreeSet, num::NonZeroU32, sync::{Arc, atomic::Ordering}, time::Duration};

struct Ready {
    app: Arc<App>,
    task: TaskView,
}

fn scopes(app: &App) -> Vec<Arc<App>> {
    app.shared.scopes.lock().expect("scope registry").iter()
        .filter_map(std::sync::Weak::upgrade)
        .filter(|scope| scope.queue_ready.load(Ordering::Acquire) && !scope.task.borrow().closed())
        .collect()
}

// The shared order lock makes this snapshot atomic with respect to queue
// submissions, retries, workflow children and direct-chat registration.
async fn ready(app: &Arc<App>, block_failed: bool) -> Result<(Vec<Ready>, Option<u64>)> {
    work(app.clone(), move |app| {
        let scopes = scopes(app);
        let order = app.fifo.lock();
        let mut tasks = Vec::new();
        for scope in scopes {
            if block_failed && scope.projects.block_failed_dependencies()? {
                scope.task.send_modify(Snapshot::projects_changed);
            }
            for task in scope.projects.ready_tasks()? {
                if scope.compute.as_ref().is_some_and(|compute| !compute.has_root(task.project_id)) {
                    continue;
                }
                tasks.push(Ready { app: scope.clone(), task });
            }
        }
        // Stable sort resolves pre-upgrade (zero-ticket) jobs in registration
        // order for equal IDs. Their original cross-catalog order is unknown.
        tasks.sort_by_key(|entry| (entry.task.job.fifo, entry.task.project_session_id));
        Ok((tasks, order.first_direct()))
    }).await
}

pub(in crate::server) async fn dispatch(local: Arc<App>) {
    // All scopes share one scheduler. A bounded tick also wakes on changes
    // made by another scope, without retaining its App after disconnect.
    while !local.task.borrow().closed() {
        if let Err((_, error)) = start_next(&local).await {
            eprintln!("Could not dispatch project task: {error}");
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

pub(in crate::server) async fn direct_admission(app: &Arc<App>) -> std::result::Result<tokio::sync::MutexGuard<'_, ()>, String> {
    let order = app.fifo.clone();
    let ticket = tokio::task::spawn_blocking(move || order.direct()).await
        .map_err(|error| error.to_string())?.map_err(|(_, error)| error)?;
    loop {
        if app.task.borrow().closed() { return Err("Lyra workspace disconnected or stopped".into()); }
        let admission = app.context_admission.lock().await;
        if app.task.borrow().closed() { return Err("Lyra workspace disconnected or stopped".into()); }
        if !app.other_scope_busy() && !app.task.borrow().busy() {
            let (queued, direct) = ready(app, false).await.map_err(|(_, error)| error)?;
            if direct == Some(ticket.id) && queued.first().is_none_or(|entry| entry.task.job.fifo > ticket.id) {
                // Dropping the ticket while retaining admission is atomic
                // with the reservation made by run_pi.
                drop(ticket);
                return Ok(admission);
            }
        }
        drop(admission);
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

async fn start_next(local: &Arc<App>) -> Result<()> {
    let _admission = local.context_admission.lock().await;
    if local.task.borrow().closed() { return Ok(()); }
    let (mut ready, direct) = ready(local, true).await?;
    if ready.is_empty() { return Ok(()); }
    if direct.is_some_and(|id| id < ready[0].task.job.fifo) { return Ok(()); }
    let Ready { app, mut task } = ready.remove(0);
    // Never skip an older eligible task because its model is cold, busy,
    // missing or temporarily out of memory. Dependencies and offline or
    // revoked workspaces are not eligible in the first place.
    if app.task.borrow().closed() || app.other_scope_busy() { return Ok(()); }
    let provider = ModelRef::parse(&task.job.model).map_err(invalid)?.provider;
    let available = if provider == Provider::Ollama {
        tokio::task::spawn_blocking(ollama::running_models).await.ok().flatten().is_some()
    } else {
        let store = app.clone();
        tokio::task::spawn_blocking(move || provider.ready(&store)).await.unwrap_or(false)
    };
    if !available { return Ok(()); }
    let parallel = app.compute.is_none() && task.job.parallel && provider == Provider::Ollama;
    if app.compute.is_some() && app.task.borrow().active_delegation_count() != 0 { return Ok(()); }
    let requested = task.job.input.as_ref().and_then(|input| input.context_tokens).map(NonZeroU32::get);
    let scope = |context_tokens| DelegationScope::Queued {
        session_id: task.project_session_id,
        parallel,
        context_tokens,
        max_tasks: AI_SETTINGS.parallel_project_tasks,
        max_models: AI_SETTINGS.parallel_project_models,
    };
    let can_attempt = {
        let state = app.task.borrow();
        let hint = requested.or_else(|| state.active_context_for_model(&task.job.model).flatten());
        provider.permits(&state) && state.can_begin_delegation(&task.job.model, scope(hint))
    };
    if !can_attempt { return Ok(()); }
    let (slots, models) = if parallel {
        let active = app.task.borrow().active_context_profiles();
        let waiting = ready.iter().take_while(|entry| {
            Arc::ptr_eq(&app, &entry.app) && entry.task.job.parallel
                && direct.is_none_or(|id| entry.task.job.fifo < id)
                && ModelRef::parse(&entry.task.job.model).is_ok_and(|model| model.provider == Provider::Ollama)
        }).map(|entry| entry.task.job.model.as_str());
        let names: Vec<_> = std::iter::once(task.job.model.as_str())
            .chain(active.iter().map(|(model, _)| model.as_str())).chain(waiting).collect();
        let slots = names.iter().filter(|&&model| model == task.job.model).count();
        let models = names.into_iter().collect::<BTreeSet<_>>().len();
        (slots.min(AI_SETTINGS.parallel_project_tasks), models.min(AI_SETTINGS.parallel_project_models))
    } else { (1, 1) };
    let selected = match context_policy::plan_model_context(&app, &task.job.model, requested, slots, models).await {
        Ok(Some(selected)) => selected,
        Ok(None) => return Ok(()),
        Err(error) => {
            let key = task.key();
            let updated = work(app.clone(), move |app| {
                app.projects.set_job(&key, &[Status::Queued], Status::Failed, Some(JobResult {
                    text: format!("Could not prepare model/context: {error}"),
                    stop_reason: None, truncated: false, context: None, work_progress: None,
                }))
            }).await?;
            if updated { app.task.send_modify(Snapshot::projects_changed); }
            return Ok(());
        }
    };
    if app.task.borrow().closed() { return Ok(()); }
    let scope = scope(selected.tokens);
    let mut delegation = None;
    if !app.task.send_if_modified(|state| {
        delegation = state.begin_delegation(&task.job.model, scope);
        delegation.is_some()
    }) { return Ok(()); }
    let delegation = delegation.expect("queue reservation");
    if let Some(input) = task.job.input.as_mut() {
        input.context_tokens = selected.tokens.and_then(NonZeroU32::new);
    }
    let key = task.key();
    let info = DispatchInfo {
        reason: "global_fifo".into(),
        context_tokens: selected.tokens, context_source: selected.source.into(), context_reason: selected.reason.into(),
    };
    let claimed = work(app.clone(), move |app| {
        app.projects.transition_job(&key, |status| status == Status::Queued, Status::Running, None, Some(info))
    }).await;
    if !matches!(claimed, Ok(true)) {
        app.task.send_modify(|state| state.finish_delegation(delegation, false));
        claimed?;
        return Ok(());
    }
    app.task.send_modify(Snapshot::projects_changed);
    tokio::spawn(super::worker::run_task(app.clone(), task, delegation, selected));
    Ok(())
}
