//! Exclusive benchmark admission, runner isolation and batch lifecycle.
//! Measurement protocols live in benchmark_v5 and provider-specific samplers.
use std::{collections::BTreeSet, sync::Arc};
use axum::http::{HeaderMap, StatusCode};
use crate::{benchmark, context, ollama, run};
use super::{App, benchmark_v5, models::matches_selection, providers::{ModelRef, Provider}, rustingstrata};

pub(super) async fn start_code_mode_comparison(
    app: Arc<App>, model: String, headers: Option<HeaderMap>, scenarios:Option<Vec<String>>,
) -> StatusCode {
    let selected=match scenarios {None=>None,Some(names)=>{
        if names.is_empty()||names.len()>7{return StatusCode::BAD_REQUEST;}
        let mut result=Vec::new();for name in names {let Some(s)=benchmark::tasks::Scenario::from_id(&name) else{return StatusCode::BAD_REQUEST;};if result.contains(&s){return StatusCode::BAD_REQUEST;}result.push(s);}Some(result)
    }};
    let admission = app.context_admission.lock().await;
    if app.other_scope_busy() || app.task.borrow().busy() { return StatusCode::CONFLICT; }
    let store = app.clone();
    let target = model.clone();
    let valid = tokio::task::spawn_blocking(move || {
        let engine = ModelRef::parse(&target)?.provider;
        if !engine.catalog(&store)?.contains(&target) { return Err("Model is not installed".into()); }
        checked_runners(&store, &[target]).map(|_| ())
    }).await;
    if !matches!(valid, Ok(Ok(()))) { return StatusCode::CONFLICT; }
    if !app.task.send_if_modified(|snapshot| {
        headers.as_ref().is_none_or(|h| matches_selection(snapshot, h))
            && snapshot.begin_benchmark_profile(model.clone())
    }) { return StatusCode::CONFLICT; }
    drop(admission);
    tokio::spawn(async move {
        let result = benchmark_v5::run_agent_only(&app, &model, selected).await;
        let result = if result.is_err() {
            cleanup_result(result, isolate_benchmark(&app, vec![model]).await).0
        } else { result };
        app.metrics.lock().await.invalidate();
        app.task.send_modify(|snapshot| snapshot.finish_benchmark(result));
    });
    StatusCode::ACCEPTED
}

async fn run_full_profile(app: &Arc<App>, model: String, quick: bool) -> Result<(), String> {
    let store = app.clone();
    let source = model.clone();
    let result = tokio::task::spawn_blocking(move || {
        let profile = benchmark::measure_profile(&source, |stage| {
            store.task.send_modify(|snapshot| snapshot.set_benchmark_stage(stage));
        }, || store.task.borrow().benchmark_stop_requested(), || {
            if store.strata_models.benchmark_resident(&store)?.is_some() {
                return Err("RustingStrata runner appeared during Ollama profiling".into());
            }
            Ok(())
        }, store.resources.limits())?;
        store.task.send_modify(|snapshot| snapshot.set_benchmark_stage(benchmark::Stage::Saving));
        store.benchmarks.save_profile(source, profile)
            .map_err(|error| format!("Не удалось сохранить профиль: {error}"))
    })
    .await
    .unwrap_or_else(|error| Err(error.to_string()));
    result?;
    app.task.send_modify(run::Snapshot::model_record_changed);
    if app.task.borrow().benchmark_stop_requested() { return Ok(()); }
    if quick { return Ok(()); }
    let (tokens, source) = benchmark_v5::benchmark_context(app, &model).await?;
    benchmark_v5::run_native_long_context(app, &model, tokens, source).await
}

pub(super) async fn start_ordered_benchmark_batch(
    app: Arc<App>, models: Vec<String>, headers: Option<HeaderMap>, quick: bool,
) -> Result<StatusCode, (StatusCode, String)> {
    if models.is_empty() || models.iter().any(|name| ModelRef::parse(name).is_err()) ||
        models.iter().collect::<BTreeSet<_>>().len() != models.len() {
        return Err((StatusCode::BAD_REQUEST, "Select distinct valid benchmark models".into()));
    }
    let admission = app.context_admission.lock().await;
    if app.other_scope_busy() || app.task.borrow().busy() { return Err((StatusCode::CONFLICT, "Lyra is busy".into())); }
    let store = app.clone();
    let names = models.clone();
    tokio::task::spawn_blocking(move || {
        // Validate every selected model before starting any work.
        for provider in Provider::ALL {
            let selected: Vec<_> = names.iter().filter(|name| ModelRef::parse(name).is_ok_and(|model| model.provider == provider)).collect();
            if selected.is_empty() { continue; }
            let installed = provider.catalog(&store).map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?;
            for name in selected {
                if !installed.contains(name) {
                    return Err((StatusCode::NOT_FOUND, format!("Model is not installed: {name}")));
                }
                provider.context_preference(&store, name, None).map_err(|error| (StatusCode::BAD_REQUEST, error))?;
            }
        }
        // Never confuse a failed residency query with a clean GPU.
        checked_runners(&store, &names).map(|_| ()).map_err(|error| (StatusCode::CONFLICT, error))
    }).await.map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;
    if !app.task.send_if_modified(|snapshot| {
        headers.as_ref().is_none_or(|h| matches_selection(snapshot, h)) &&
            snapshot.begin_benchmark_batch(models.clone())
    }) { return Err((StatusCode::CONFLICT, "Lyra or model selection changed".into())); }
    drop(admission);
    tokio::spawn(run_benchmark_batch(app, models, quick));
    Ok(StatusCode::ACCEPTED)
}

// Read and validate both engines before releasing anything. Unknown
// residency is an error, not an empty runner. Keep this policy identical
// for admission, cold trial preparation and final cleanup.
fn checked_runners(app: &App, allowed: &[String]) -> Result<Vec<ollama::Model>, String> {
    let loaded = app.ollama_service.benchmark_runners()?;
    if loaded.iter().any(|entry| entry.is_pinned() ||
        (!context::is_alias(&entry.name) && !allowed.iter().any(|model| ollama::same_model(&entry.name, model)))) {
        return Err("Unpin Ollama models and unload unrelated runners before benchmarking".into());
    }
    if app.strata_models.pinned() { return Err("Unpin RustingStrata before benchmarking".into()); }
    if let Some(resident) = app.strata_models.benchmark_resident(app)?
        && !allowed.contains(&resident)
    {
        return Err(format!("Unload unrelated RustingStrata runner {resident} before benchmarking"));
    }
    Ok(loaded)
}

pub(super) async fn isolate_benchmark(app: &Arc<App>, allowed: Vec<String>) -> Result<(), String> {
    let store = app.clone();
    tokio::task::spawn_blocking(move || {
        let loaded = checked_runners(&store, &allowed)?;
        for entry in &loaded { ollama::unload_profile(&entry.name)?; }
        if !loaded.is_empty() { ollama::wait_unloaded(|_| true)?; }
        // Recheck the runner and pin after Ollama unload, before restarting RS.
        if store.strata_models.pinned() { return Err("RustingStrata became pinned during isolation".into()); }
        if let Some(resident) = store.strata_models.benchmark_resident(&store)? {
            if !allowed.contains(&resident) { return Err("RustingStrata runner state changed".into()); }
            store.strata_models.empty_for_profile(&store)?;
        }
        if !store.ollama_service.benchmark_runners()?.is_empty()
            || store.strata_models.benchmark_resident(&store)?.is_some()
        {
            return Err("Cannot verify cold isolation of both engines".into());
        }
        Ok(())
    }).await.map_err(|error| error.to_string())?
}

// Preserve the actual measurement failure as well as a cleanup failure.
// Only verified cleanup permits advancing to the next model.
fn cleanup_result(result: Result<(), String>, cleanup: Result<(), String>) -> (Result<(), String>, bool) {
    match (result, cleanup) {
        (result, Ok(())) => (result, true),
        (Ok(()), Err(cleanup)) => (Err(format!("Cleanup: {cleanup}")), false),
        (Err(error), Err(cleanup)) => (Err(format!("{error}; cleanup: {cleanup}")), false),
    }
}

async fn run_benchmark_batch(app: Arc<App>, models: Vec<String>, quick: bool) {
    // One exclusive reservation and one ordered loop, including repeated
    // provider transitions. Cleanup failure is fatal, model failure is not.
    let initial = if app.task.borrow().benchmark_stop_requested() { Ok(()) }
        else { isolate_benchmark(&app, models.clone()).await };
    if initial.is_err() || app.task.borrow().benchmark_stop_requested() {
        app.metrics.lock().await.invalidate();
        app.task.send_modify(|snapshot| { snapshot.advance_benchmark_batch(initial, false); });
        return;
    }
    for (index, model) in models.iter().cloned().enumerate() {
        if app.task.borrow().benchmark_stop_requested() {
            app.metrics.lock().await.invalidate();
            app.task.send_modify(|snapshot| { snapshot.advance_benchmark_batch(Ok(()), false); });
            break;
        }
        // Recheck both engines before every entry; no unrelated runner is
        // implicitly evicted after admission.
        let ready = isolate_benchmark(&app, Vec::new()).await;
        if let Err(error) = ready {
            app.metrics.lock().await.invalidate();
            app.task.send_modify(|snapshot| { snapshot.advance_benchmark_batch(Err(error), false); });
            break;
        }
        // A stop can arrive during isolation. Do not initialize a new
        // report (and replace old measurements) after that stop.
        if app.task.borrow().benchmark_stop_requested() {
            app.metrics.lock().await.invalidate();
            app.task.send_modify(|snapshot| { snapshot.advance_benchmark_batch(Ok(()), false); });
            break;
        }
        let comparison = benchmark_v5::run(&app, &model, &models, index, quick).await;
        let result = match comparison {
            Err(error) => Err(error),
            Ok(()) if app.task.borrow().benchmark_stop_requested() => Ok(()),
            Ok(()) => match ModelRef::parse(&model).map(|reference| reference.provider) {
                Ok(Provider::Ollama) => run_full_profile(&app, model.clone(), quick).await,
                Ok(Provider::RustingStrata) => rustingstrata::run_benchmark_model(&app, &model, quick).await,
                Err(error) => Err(error),
            },
        };
        let cleanup = isolate_benchmark(&app, vec![model]).await;
        let (result, safe) = cleanup_result(result, cleanup);
        app.metrics.lock().await.invalidate();
        let mut more = false;
        app.task.send_modify(|snapshot| { more = snapshot.advance_benchmark_batch(result, safe); });
        if !more { break; }
    }
}

