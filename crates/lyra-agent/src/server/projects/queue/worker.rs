//! Execute one reserved task and publish its result without replaying work.
use super::{App, JobResult, MessageOrigin, Status, TaskView, execution, quality, work, workflow};
use axum::http::StatusCode;
use crate::{run::Snapshot, server::{context_policy, pi}};
use std::{sync::Arc, time::Duration};

pub(super) async fn run_task(app: Arc<App>, mut task: TaskView, delegation: u64, selection: context_policy::AutoChoice) {
    let key = task.key();
    let quality_started=quality::now_ms();
    let quality_timer=std::time::Instant::now();
    let mut candidates = Vec::new();
    let (status, result) = if let Some(mut input) = task.job.input.take() {
        if let Some(handoff) = input.retry_prompt.take() {
            input.prompt = format!("{}\n\n## Continuation of this same assignment\nInspect current files and saved evidence before editing. Do not replay successful operations. Complete only remaining requirements and verification; the original scope and result format still apply.\n{handoff}", input.prompt);
        }
        if let Some(flow) = task.job.workflow.as_ref().filter(|flow| flow.is_review()) {
            let slots = flow.remaining_fix_slots();
            if slots == 0 {
                input.prompt.push_str("\n\nNo automatic fix slots remain. Complete the full review. For confirmed defects return the full fixes verdict with an empty model field in each finding (report only, no fixes will run); use blocked only when essential verification is unavailable. Return pass only when verified.");
            } else {
                let metrics = context_policy::fresh_metrics(&app).await;
                let reviewer = task.job.model.clone();
                let sample = metrics.clone();
                let (mode, preferred) = app.project_models.snapshot().await;
                let project_id = task.project_id;
                let root_id = flow.root_id();
                let available = work(app.clone(), move |app| {
                    let origin = app.projects.workflow_origin(project_id, root_id)?;
                    let independent = matches!(origin, MessageOrigin::Orchestrator);
                    let mode = if independent { mode } else { crate::server::ai_settings::RoutingMode::Both };
                    Ok(workflow::candidates(app, &reviewer, &sample, mode, independent))
                })
                .await;
                let unavailable = match available {
                    Ok(models) => {
                        candidates = models;
                        "No eligible automatic fix model is available."
                    }
                    Err((_, error)) => {
                        eprintln!("Could not resolve automatic fix candidates: {error}");
                        "Automatic fix candidates could not be resolved because of a Lyra storage error."
                    }
                };
                if candidates.is_empty() {
                    input.prompt.push_str("\n\n");
                    input.prompt.push_str(unavailable);
                    input.prompt.push_str(" Complete the full review. For confirmed defects return the full fixes verdict with an empty model field in each finding (report only); use blocked only when essential verification is unavailable. Return pass only when verified. Do not invent a model tag.");
                } else {
                    use std::fmt::Write;
                    let _ = write!(input.prompt, "\n\nAt most {slots} coherent correction assignments may be scheduled in this round.");
                    workflow::add_candidates(
                        &mut input.prompt, &candidates, &metrics, &task.job.model, &preferred,
                    );
                }
            }
        }
        let preparation = if !task.job.after.is_empty() {
            let dependencies = task.job.after.clone();
            let project_id = task.project_id;
            work(app.clone(), move |app| {
                app.projects.dependency_artifacts(project_id, &dependencies)
            })
            .await
            .map(|artifacts| {
                if !artifacts.is_empty() {
                    input.prompt.push_str(
                        "\n\nFiles produced by completed prerequisite steps in this project:\n",
                    );
                    input.prompt.push_str(
                        &serde_json::to_string(&artifacts).expect("serialize project artifacts"),
                    );
                }
            })
        } else {
            Ok(())
        };
        if let Err((_, error)) = preparation {
            fail_dispatch(&app, delegation, error)
        } else {
            let request = execution::queued_request(
                &key,
                task.job.model,
                input,
                task.job
                    .workflow
                    .as_ref()
                    .map_or(Some(task.job.role.unwrap_or(pi::Role::Implement)), |flow| {
                        flow.role(task.job.role.unwrap_or(pi::Role::Implement))
                    }),
                task.job.chat_session_id,
                selection,
            );
            execution::run_queued(app.clone(), request, task.job.origin, delegation).await
        }
    } else {
        fail_dispatch(
            &app,
            delegation,
            "У задачи отсутствует сохранённый запрос.".into(),
        )
    };
    let quality_elapsed=u64::try_from(quality_timer.elapsed().as_millis()).unwrap_or(u64::MAX);
    // Retry only publication of the finished result, never execution. A
    // transient disk failure must not strand a task in Running forever.
    let mut delay = Duration::from_secs(1);
    let publication_id = key.project_session_id;
    loop {
        let key = key.clone();
        let result = result.clone();
        let candidates = candidates.clone();
        let saved = work(app.clone(), move |app| {
            let event = app.projects.complete_job(&key, status, result, &candidates)?;
            if let Some(mut event) = event {
                event.started_at_ms = quality_started;
                event.elapsed_ms = quality_elapsed;
                match app.delegation_quality.record(event, app.resources.limits().collect_runtime) {
                    Ok(true) => app.task.send_modify(Snapshot::model_record_changed),
                    Ok(false) => {},
                    Err(error) => eprintln!("Could not save delegation quality: {error}"),
                }
            }
            Ok(())
        }).await;
        match saved {
            Ok(()) => {
                app.task.send_if_modified(|state| state.set_task_save_error(publication_id, None));
                break;
            }
            Err((code, error)) if code == StatusCode::INTERNAL_SERVER_ERROR && !app.task.borrow().closed() => {
                app.task.send_if_modified(|state| state.set_task_save_error(publication_id, Some(error.clone())));
                eprintln!("Could not save project task result; retrying publication in {}s (no task replay): {error}", delay.as_secs());
                let mut state = app.task.subscribe();
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {},
                    _ = state.wait_for(|snapshot| snapshot.closed()) => break,
                }
                delay = (delay * 2).min(Duration::from_secs(30));
            }
            Err((_, error)) => {
                app.task.send_if_modified(|state| state.set_task_save_error(publication_id, Some(error.clone())));
                eprintln!("Could not save project task result: {error}");
                break;
            }
        }
    }
    app.task.send_modify(Snapshot::projects_changed);
    app.fifo.wake();
}

fn fail_dispatch(app: &App, delegation: u64, text: String) -> (Status, JobResult) {
    let mut stopped = false;
    app.task.send_modify(|state| {
        stopped = state.delegation_stopping(delegation);
        state.finish_delegation(delegation, false);
    });
    (
        if stopped { Status::Cancelled } else { Status::Failed },
        JobResult {
            text: if stopped { super::super::USER_STOP_TEXT.into() } else { text },
            stop_reason: stopped.then(|| super::super::USER_STOP_REASON.into()),
            truncated: false,
            context: None,
                work_progress: None,
        },
    )
}
