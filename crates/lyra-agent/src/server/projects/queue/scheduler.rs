//! Queue admission, ordering and resource reservations. No worker result publication here.
use super::{App, DispatchInfo, JobResult, Result, Status, TaskView, invalid, work, workflow};
use crate::{
    context, ollama,
    run::{DelegationScope, Snapshot},
    server::{ai_settings::AI_SETTINGS, context_policy, pi, providers::{ModelRef, Provider}},
};
use std::{collections::BTreeSet, num::NonZeroU32, sync::Arc, time::Duration};

pub(in crate::server) async fn dispatch(app: Arc<App>) {
    let mut state = app.task.subscribe();
    let mut bypassed_head = None;
    while !state.borrow_and_update().closed() {
        let waiting_for_provider = match start_next(&app, &mut bypassed_head).await {
            Ok(waiting) => waiting,
            Err((_, error)) => {
                eprintln!("Could not dispatch project task: {error}");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let changed = if waiting_for_provider {
            tokio::select! {
                changed = state.changed() => changed,
                () = tokio::time::sleep(Duration::from_secs(2)) => Ok(()),
            }
        } else {
            state.changed().await
        };
        if changed.is_err() {
            break;
        }
    }
}

// One bounded warm-model promotion within a single batch of ready serial
// tasks. Review, recovery, parallel and unrelated batches are barriers.
pub(super) fn preferred_ready_index(ready: &[TaskView], bypassed_head: Option<u64>, warm: impl Fn(&TaskView)->bool) -> Option<usize> {
    let head=ready.first()?;
    let ordinary=|task:&TaskView| !task.job.parallel && !task.job.external
        && !matches!(task.job.role,Some(pi::Role::Review))
        && !task.job.workflow.as_ref().is_some_and(workflow::Workflow::is_follow_up)
        && !task.job.input.as_ref().is_some_and(|input|input.retry_prompt.is_some());
    if bypassed_head==Some(head.project_session_id) || head.job.batch_id.is_none() || !ordinary(head) || warm(head) {
        return None;
    }
    ready.iter().enumerate().skip(1).take(3).take_while(|(_,task)|
        ordinary(task) && task.project_id==head.project_id && task.job.batch_id==head.job.batch_id
        && task.job.origin.as_str()==head.job.origin.as_str())
        .find_map(|(index,task)|warm(task).then_some(index))
}

// Returns true when a queued task should be retried after its provider starts.
async fn start_next(app: &Arc<App>, bypassed_head: &mut Option<u64>) -> Result<bool> {
    if work(app.clone(), |app| app.projects.block_failed_dependencies()).await? {
        app.task.send_modify(Snapshot::projects_changed);
    }
    let mut ready = work(app.clone(), |app| app.projects.ready_tasks()).await?;
    // Revoked workspaces retain their history and queued work but cannot
    // be admitted, even when tasks were persisted before the revocation.
    if let Some(compute) = &app.compute {
        ready.retain(|task| compute.has_root(task.project_id));
    }
    let head = ready.first().map(|task|task.project_session_id);
    if *bypassed_head != head { *bypassed_head=None; }
    if ready.is_empty() {
        return Ok(false);
    }
    let has_ollama = ready.iter().any(|task| ModelRef::parse(&task.job.model).is_ok_and(|model| model.provider == Provider::Ollama));
    let loaded = if has_ollama {
        tokio::task::spawn_blocking(ollama::running_models).await.ok().flatten()
    } else { None };
    let mut promoted=None;
    if let Some(loaded) = &loaded
        && ready.len()>1 && app.task.borrow().active_delegation_count()==0
    {
        let warm=|task:&TaskView| {
            let requested=task.job.input.as_ref().and_then(|p|p.context_tokens).map(NonZeroU32::get);
            let Ok(model) = ModelRef::parse(&task.job.model) else { return false; };
            if model.provider != Provider::Ollama { return false; }
            let base=context::alias(model.id);
            loaded.iter().any(|entry| {
                (ollama::same_model(&entry.name,&task.job.model) || context::profile_base(&entry.name)==Some(base.as_str()))
                && entry.context_length.is_some_and(|window|requested.is_none_or(|tokens|u64::from(tokens)==window))
            })
        };
        if let Some(index)=preferred_ready_index(&ready,*bypassed_head,warm) {
            let task=ready.remove(index);
            promoted=Some(task.project_session_id);
            ready.insert(0,task);
        }
    }
    let eligible_models: Vec<_> = ready.iter()
        .map(|task| (task.job.parallel && ModelRef::parse(&task.job.model).is_ok_and(|model| model.provider == Provider::Ollama))
            .then(|| task.job.model.clone())).collect();
    let mut waiting_for_provider = false;
    for (index, mut task) in ready.into_iter().enumerate() {
        let provider = ModelRef::parse(&task.job.model).map_err(invalid)?.provider;
        let ready = if provider == Provider::Ollama { loaded.is_some() } else {
            let store = app.clone();
            tokio::task::spawn_blocking(move || provider.ready(&store)).await.unwrap_or(false)
        };
        if !ready {
            waiting_for_provider = true;
            continue;
        }
        let parallel = app.compute.is_none() && task.job.parallel && provider == Provider::Ollama;
        let _admission = app.context_admission.lock().await;
        if app.other_scope_busy() { return Ok(true); }
        if app.compute.is_some() && app.task.borrow().active_delegation_count() != 0 {
            break;
        }
        let requested = task.job.input.as_ref()
            .and_then(|input| input.context_tokens).map(NonZeroU32::get);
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
        if !can_attempt {
            if !parallel { break; }
            continue;
        }
        let (slots, models) = if parallel {
            let active = app.task.borrow().active_context_profiles();
            let waiting = eligible_models[index + 1..].iter().map_while(Option::as_deref);
            let runner_names: Vec<_> = std::iter::once(task.job.model.as_str())
                .chain(active.iter().map(|(model, _)| model.as_str()))
                .chain(waiting).collect();
            // Marking a lone job parallel permits overlap, but by itself
            // should not reserve VRAM for work that is not currently ready.
            let slots = runner_names.iter().filter(|&&model| model == task.job.model).count();
            let models = runner_names.into_iter().collect::<BTreeSet<_>>().len();
            (slots.min(AI_SETTINGS.parallel_project_tasks), models.min(AI_SETTINGS.parallel_project_models))
        } else { (1, 1) };
        let selected = match context_policy::plan_model_context(app, &task.job.model, requested, slots, models).await {
            Ok(Some(selected)) => selected,
            Ok(None) => continue, // another runner is starting or safe headroom is unavailable
            Err(error) => {
                let key = task.key();
                let updated = work(app.clone(), move |app| {
                    app.projects.set_job(&key, &[Status::Queued], Status::Failed, Some(JobResult {
                        text: format!("Could not prepare model/context: {error}"),
                        stop_reason: None, truncated: false, context: None, work_progress: None,
                    }))
                }).await?;
                if updated { app.task.send_modify(Snapshot::projects_changed); }
                continue;
            }
        };
        let scope = scope(selected.tokens);
        let mut delegation = None;
        if !app.task.send_if_modified(|state| {
            delegation = state.begin_delegation(&task.job.model, scope);
            delegation.is_some()
        }) {
            if !parallel {
                break;
            }
            continue;
        }
        let delegation = delegation.expect("queue reservation");
        // Set only the execution copy, not the stored prompt: Auto is recalculated
        // for each dispatch, and a later retry can still use an explicit window.
        if let Some(input) = task.job.input.as_mut() {
            input.context_tokens = selected.tokens.and_then(NonZeroU32::new);
        }
        let key = task.key();
        let warm_preference=promoted==Some(task.project_session_id);
        let info=DispatchInfo {
            reason: if warm_preference {"resident_model_preference"} else {"ready_queue_order"}.into(),
            context_tokens:selected.tokens,context_source:selected.source.into(),context_reason:selected.reason.into(),
        };
        let claimed = work(app.clone(), move |app| {
            app.projects.transition_job(&key, |status| status == Status::Queued, Status::Running, None, Some(info))
        })
        .await;
        if !matches!(claimed, Ok(true)) {
            app.task
                .send_modify(|state| state.finish_delegation(delegation, false));
            claimed?;
            continue;
        }
        if warm_preference { *bypassed_head=head; }
        app.task.send_modify(Snapshot::projects_changed);
        tokio::spawn(super::worker::run_task(app.clone(), task, delegation, selected));
    }
    Ok(waiting_for_provider)
}

