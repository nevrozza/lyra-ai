use std::{collections::BTreeSet, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};

use crate::{benchmark, context, model_name, ollama, run};

use super::{App, ai_settings::RoutingMode, context_policy, providers::{ModelRef, Provider}};
use super::benchmark_runner::start_ordered_benchmark_batch;

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/model/pin", post(pin_model))
        .route("/model/load", post(load_model))
        .route("/model/unload", post(unload_model))
        .route("/model/select", post(select_model))
        .route("/model/benchmark", get(get_benchmark))
        .route("/model/benchmark/models", get(benchmark_models))
        .route("/model/benchmark/analysis", get(get_analysis).post(save_analysis))
        .route("/model/benchmark/both/analysis", get(get_both_analysis).post(save_both_analysis))
        .route("/model/benchmark/export", get(export_benchmarks))
        .route("/model/benchmark/profile", post(start_profile))
        .route("/model/benchmark/batch", post(start_batch_profile))
        .route("/model/benchmark/ordered", post(start_ordered_http))
        .route("/model/benchmark/ordered/stop", post(stop_batch_profile))
        .route("/model/benchmark/batch/quick", post(start_quick_batch))
        .route("/model/benchmark/batch/stop", post(stop_batch_profile))
        .route("/model/benchmark/stop", post(stop_profile))
        .route("/model/description", post(describe_model))
        .route("/model/context", post(set_model_context))
        .route("/model/code-mode", post(set_model_code_mode))
        .route("/model/context/estimate", get(context_estimate))
}

async fn benchmark_models(State(app): State<Arc<App>>) -> Result<Json<Vec<String>>, StatusCode> {
    tokio::task::spawn_blocking(move || app.benchmarks.model_names())
        .await.ok().and_then(Result::ok).map(Json).ok_or(StatusCode::INTERNAL_SERVER_ERROR)
}

#[derive(serde::Deserialize)]
struct PinRequest {
    pinned: bool,
}

async fn pin_model(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<PinRequest>,
) -> StatusCode {
    let action = if request.pinned {
        ollama::ModelAction::Pin
    } else {
        ollama::ModelAction::Unpin
    };
    change_model(app, &headers, action).await
}

async fn load_model(State(app): State<Arc<App>>, headers: HeaderMap) -> StatusCode {
    change_model(app, &headers, ollama::ModelAction::Load).await
}

async fn unload_model(State(app): State<Arc<App>>, headers: HeaderMap) -> StatusCode {
    change_model(app, &headers, ollama::ModelAction::Unload).await
}

#[derive(serde::Deserialize)]
struct SelectRequest {
    model: String,
}

async fn get_benchmark(
    State(app): State<Arc<App>>,
    Query(request): Query<SelectRequest>,
) -> Result<Json<benchmark::Record>, StatusCode> {
    model_name(&request.model).map_err(|_| StatusCode::BAD_REQUEST)?;
    match tokio::task::spawn_blocking(move || app.benchmarks.get(&request.model)).await {
        Ok(Ok(record)) => Ok(Json(record)),
        _ => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

#[derive(serde::Deserialize)]
pub(super) struct AnalysisRequest {pub markdown:String,pub revision:String}
// Keep the public routes stable, but use one implementation for each
// operation. Combined analysis never creates a combined benchmark export.
pub(super) async fn read_analysis(app: Arc<App>, mode: RoutingMode) -> Result<Json<serde_json::Value>, StatusCode> {
    tokio::task::spawn_blocking(move || mode.benchmark_analysis(&app))
        .await.ok().and_then(Result::ok).map(Json).ok_or(StatusCode::INTERNAL_SERVER_ERROR)
}

pub(super) async fn write_analysis(app: Arc<App>, mode: RoutingMode, request: AnalysisRequest) -> StatusCode {
    if request.markdown.len() > 65536 { return StatusCode::BAD_REQUEST; }
    match tokio::task::spawn_blocking(move || mode.save_analysis(&app, request.markdown, request.revision)).await {
        Ok(Ok(true)) => StatusCode::NO_CONTENT,
        Ok(Ok(false)) => StatusCode::CONFLICT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

pub(super) async fn export_provider(app: Arc<App>, provider: Provider) -> Result<Json<serde_json::Value>, StatusCode> {
    tokio::task::spawn_blocking(move || {
        let mut export = provider.store(&app).benchmark_export()?;
        let strata = Some(provider == Provider::RustingStrata);
        export["runtime_profiles"] = app.runtime_profiles.export_provider(strata);
        export["delegation_quality"] = app.delegation_quality.export(None, strata, false);
        Ok::<_, std::io::Error>(export)
    }).await.ok().and_then(Result::ok).map(Json).ok_or(StatusCode::INTERNAL_SERVER_ERROR)
}

async fn get_analysis(State(app): State<Arc<App>>) -> Result<Json<serde_json::Value>, StatusCode> {
    read_analysis(app, RoutingMode::Ollama).await
}

async fn save_analysis(State(app): State<Arc<App>>, Json(request): Json<AnalysisRequest>) -> StatusCode {
    write_analysis(app, RoutingMode::Ollama, request).await
}

async fn get_both_analysis(State(app): State<Arc<App>>) -> Result<Json<serde_json::Value>, StatusCode> {
    read_analysis(app, RoutingMode::Both).await
}

async fn save_both_analysis(State(app): State<Arc<App>>, Json(request): Json<AnalysisRequest>) -> StatusCode {
    write_analysis(app, RoutingMode::Both, request).await
}

async fn export_benchmarks(State(app): State<Arc<App>>) -> Result<Json<serde_json::Value>, StatusCode> {
    export_provider(app, Provider::Ollama).await
}

#[derive(serde::Deserialize)]
struct DescriptionRequest {
    description: String,
}

async fn describe_model(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<DescriptionRequest>,
) -> StatusCode {
    let model = match control_model(&app, &headers).await {
        Ok(model) => model,
        Err(status) => return status,
    };
    save_description(app, model, request.description, None).await
}

pub(super) async fn save_description(
    app: Arc<App>,
    model: String,
    description: String,
    ai_action: Option<run::AiAction>,
) -> StatusCode {
    if description.chars().count() > 2_000 {
        return StatusCode::BAD_REQUEST;
    }
    let store = app.clone();
    let saved_model = model.clone();
    match tokio::task::spawn_blocking(move || model_store(&store, &saved_model).map_err(std::io::Error::other)?.describe(saved_model, description))
        .await
    {
        Ok(Ok(())) => {
            app.task.send_modify(|snapshot| {
                snapshot.record_model_action(model, ai_action);
                snapshot.model_record_changed();
            });
            StatusCode::NO_CONTENT
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

#[derive(serde::Deserialize)]
struct ContextRequest {
    context_tokens: Option<u32>,
}

async fn context_estimate(
    State(app): State<Arc<App>>,
    Query(request): Query<SelectRequest>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    if super::providers::ModelRef::parse(&request.model).is_ok_and(|model| model.provider == super::providers::Provider::RustingStrata) {
        let metrics = app.metrics.lock().await.sample().await;
        let store = app.clone();
        let model = request.model;
        return tokio::task::spawn_blocking(move || {
            let record = store.strata_benchmarks.get(&model).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            let (auto, points) = match store.strata_models.context_budget(&store, &model, &metrics.gpus, metrics.ram.as_ref(), &record) {
                Ok(budget) => {
                    let auto = budget.choose(&store, &model, &record);
                    let points = record.provider_profile.iter().flat_map(|profile| &profile.points)
                        .filter(|point| point.resource_bytes(store.resources.limits().hybrid).is_some())
                        .map(|point| (point.sample.context_tokens, budget.preview(&store, &model, &record, point)))
                        .collect::<std::collections::BTreeMap<_,_>>();
                    (auto, points)
                }
                Err(choice) => (choice, std::collections::BTreeMap::new()),
            };
            Ok(Json(serde_json::json!({
                "auto_context_tokens":auto.tokens,"auto_context_source":auto.source,"auto_context_reason":auto.reason,
                "auto_memory":auto.tokens.and_then(|tokens| points.get(&tokens)), "memory_by_context":points
            })))
        }).await.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    }
    let model = model_name(&request.model).map_err(|_| StatusCode::BAD_REQUEST)?;
    let source = model.clone();
    let estimate = tokio::task::spawn_blocking(move || context::estimate_auto(&source))
        .await.ok().flatten().unwrap_or_default();
    let metrics = app.metrics.lock().await.sample().await;
    let record = app.benchmarks.get(&model).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let reclaimable = if app.other_scope_busy() || app.task.borrow().busy() { 0 } else {
        context_policy::preview_reclaimable(&app, &metrics, &model, &record)
    };
    let auto = context_policy::auto_context_estimate(&app, &metrics, &model, &record, &estimate, 1, 1, reclaimable);
    let preview = |tokens| {
        let resident = metrics.models.as_deref().unwrap_or_default().iter()
            .find(|entry| ollama::same_model(&entry.name, &model) && entry.context_length == Some(tokens));
        context_policy::memory_estimate(&app, &metrics, &model, &record, &estimate, resident, Some(tokens), reclaimable)
    };
    let memory_by_context: std::collections::BTreeMap<_, _> = context::PRESETS.into_iter()
        .chain(record.context_tokens)
        .chain(record.memory_profile.iter().flat_map(|profile|profile.windows()))
        .map(|tokens| (tokens, preview(u64::from(tokens)))).collect();
    let mut result = serde_json::to_value(&estimate).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    result["auto_context_tokens"] = serde_json::json!(auto.tokens);
    result["auto_context_source"] = serde_json::json!(auto.source);
    result["auto_context_reason"] = serde_json::json!(auto.reason);
    result["auto_memory"] = serde_json::json!(auto.tokens.map(|tokens| preview(u64::from(tokens))));
    result["memory_by_context"] = serde_json::json!(memory_by_context);
    Ok(Json(result))
}
async fn set_model_context(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<ContextRequest>,
) -> StatusCode {
    // Use the same target selection rules as the legacy Ollama endpoint.
    // An explicit model may be configured while the engine is offline.
    let model = match preference_target(&app, &headers) {
        Ok(model) => model,
        Err(status) => return status,
    };
    if ModelRef::parse(&model).is_err() { return StatusCode::BAD_REQUEST; }
    save_context_preference(app, model, request.context_tokens, Some(&headers))
        .await.unwrap_or_else(|(status, _)| status)
}

pub(super) async fn save_context_preference(
    app: Arc<App>,
    model: String,
    tokens: Option<u32>,
    headers: Option<&HeaderMap>,
) -> Result<StatusCode, (StatusCode, String)> {
    if tokens.is_some_and(|tokens| !context::PRESETS.contains(&tokens)) {
        return Err((StatusCode::BAD_REQUEST, "Выбери поддерживаемый размер контекста.".into()));
    }
    let provider = ModelRef::parse(&model).map_err(|error| (StatusCode::BAD_REQUEST, error))?.provider;
    let _admission = app.context_admission.lock().await;
    {
        let other_busy = app.other_scope_busy();
        let snapshot = app.task.borrow();
        if other_busy || snapshot.busy() || headers.is_some_and(|headers| !matches_selection(&snapshot, headers)) {
            return Err((StatusCode::CONFLICT, "Lyra занята или модель изменилась.".into()));
        }
    }
    let store = app.clone();
    let saved_model = model.clone();
    tokio::task::spawn_blocking(move || {
        let known = provider.preference_catalog(&store)
            .map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?;
        if !known.contains(&saved_model) {
            return Err((StatusCode::NOT_FOUND, "Модель отсутствует в каталоге.".into()));
        }
        provider.store(&store).set_context(saved_model, tokens)
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
    }).await.map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;
    app.task.send_modify(|snapshot| {
        snapshot.record_model_action(model, None);
        snapshot.model_record_changed();
    });
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn model_context(app: &App, model: &str) -> Result<Option<u32>, String> {
    Ok(model_settings(app, model)?.context_tokens)
}

pub(super) fn model_store<'a>(app: &'a App, model: &str) -> Result<&'a benchmark::Store, String> {
    Ok(super::providers::ModelRef::parse(model)?.provider.store(app))
}

pub(super) fn model_settings(app: &App, model: &str) -> Result<benchmark::Record, String> {
    model_store(app, model)?
        .get(model)
        .map_err(|error| format!("Не удалось прочитать настройки модели: {error}"))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeModeRequest {
    enabled: bool,
}

async fn set_model_code_mode(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<CodeModeRequest>,
) -> StatusCode {
    let model = match control_model(&app, &headers).await {
        Ok(model) => model,
        Err(status) => return status,
    };
    save_code_mode(app, model, request.enabled).await
}

pub(super) async fn save_code_mode(app: Arc<App>, model: String, enabled: bool) -> StatusCode {
    let store = app.clone();
    match tokio::task::spawn_blocking(move || model_store(&store, &model).map_err(std::io::Error::other)?.set_code_mode(model, enabled)).await {
        Ok(Ok(())) => {
            app.task.send_modify(run::Snapshot::model_record_changed);
            StatusCode::NO_CONTENT
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

async fn start_profile(State(app): State<Arc<App>>, headers: HeaderMap) -> StatusCode {
    let model = match control_model(&app, &headers).await {
        Ok(model) => model,
        Err(status) => return status,
    };
    start_batch(app, vec![model], Some(headers), false).await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BatchProfileRequest {
    pub models: Vec<String>,
}

async fn start_batch_profile(
    State(app): State<Arc<App>>, headers: HeaderMap, Json(request): Json<BatchProfileRequest>,
) -> StatusCode {
    start_benchmark_batch(app, request.models, Some(headers)).await
}

async fn start_quick_batch(
    State(app): State<Arc<App>>, headers: HeaderMap, Json(request): Json<BatchProfileRequest>,
) -> StatusCode {
    start_batch(app, request.models, Some(headers), true).await
}

pub(super) async fn start_benchmark_batch(
    app: Arc<App>, models: Vec<String>, headers: Option<HeaderMap>,
) -> StatusCode {
    start_batch(app, models, headers, false).await
}

async fn start_batch(
    app: Arc<App>, models: Vec<String>, headers: Option<HeaderMap>, quick: bool,
) -> StatusCode {
    start_ordered_benchmark_batch(app, models, headers, quick).await.unwrap_or_else(|(status, _)| status)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderedBenchmarkRequest {
    models: Vec<String>,
    #[serde(default)]
    quick: bool,
}

async fn start_ordered_http(
    State(app): State<Arc<App>>, headers: HeaderMap, Json(request): Json<OrderedBenchmarkRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    start_ordered_benchmark_batch(app, request.models, Some(headers), request.quick).await
}

async fn stop_batch_profile(State(app): State<Arc<App>>, headers: HeaderMap) -> StatusCode {
    if app.task.send_if_modified(|snapshot| matches_selection(snapshot, &headers) && snapshot.request_benchmark_batch_stop()) {
        StatusCode::ACCEPTED
    } else { StatusCode::CONFLICT }
}

async fn stop_profile(State(app): State<Arc<App>>, headers: HeaderMap) -> StatusCode {
    // Do not query Ollama here: cancellation must remain available while it is busy.
    let explicit = match headers.get("x-lyra-target-model") {
        Some(value) => match value.to_str().ok().and_then(|name| model_name(name).ok()) {
            Some(model) => Some(model),
            None => return StatusCode::BAD_REQUEST,
        },
        None => None,
    };
    if app.task.send_if_modified(|snapshot| {
        if !matches_selection(snapshot, &headers) { return false; }
        let target = explicit.clone().or_else(|| snapshot.model().map(str::to_owned));
        target.is_some_and(|model| snapshot.request_benchmark_stop(&model))
    }) {
        StatusCode::ACCEPTED
    } else {
        StatusCode::CONFLICT
    }
}

async fn select_model(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<SelectRequest>,
) -> StatusCode {
    let Some(names) = tokio::task::spawn_blocking(ollama::installed_models)
        .await
        .ok()
        .flatten()
    else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    if !names.contains(&request.model) {
        return StatusCode::NOT_FOUND;
    }
    if !app.task.send_if_modified(|snapshot| {
        matches_selection(snapshot, &headers) && snapshot.select_model(request.model)
    }) {
        return StatusCode::CONFLICT;
    }
    StatusCode::NO_CONTENT
}

pub(super) fn matches_selection(snapshot: &run::Snapshot, headers: &HeaderMap) -> bool {
    headers.get("x-lyra-model").is_none_or(|requested| {
        requested.as_bytes() == snapshot.model().unwrap_or_default().as_bytes()
    })
}

fn preference_target(app: &App, headers: &HeaderMap) -> Result<String, StatusCode> {
    let snapshot = app.task.borrow();
    if !matches_selection(&snapshot, headers) || snapshot.closed() {
        return Err(StatusCode::CONFLICT);
    }
    match headers.get("x-lyra-target-model") {
        Some(value) => value.to_str().map(str::to_owned).map_err(|_| StatusCode::BAD_REQUEST),
        None => snapshot.model().map(str::to_owned).ok_or(StatusCode::CONFLICT),
    }
}

pub(super) async fn control_model(app: &App, headers: &HeaderMap) -> Result<String, StatusCode> {
    let explicit = if let Some(value) = headers.get("x-lyra-target-model") {
        let model = model_name(value.to_str().map_err(|_| StatusCode::BAD_REQUEST)?)
            .map_err(|_| StatusCode::BAD_REQUEST)?;
        let installed = tokio::task::spawn_blocking(ollama::installed_models)
            .await
            .ok()
            .flatten()
            .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        if !installed.contains(&model) {
            return Err(StatusCode::NOT_FOUND);
        }
        Some(model)
    } else {
        None
    };
    let snapshot = app.task.borrow();
    if !matches_selection(&snapshot, headers) || snapshot.closed() {
        return Err(StatusCode::CONFLICT);
    }
    explicit
        .or_else(|| snapshot.model().map(str::to_owned))
        .ok_or(StatusCode::CONFLICT)
}

async fn change_model(
    app: Arc<App>,
    headers: &HeaderMap,
    action: ollama::ModelAction,
) -> StatusCode {
    let model = match preference_target(&app, headers) {
        Ok(model) => model,
        Err(status) => return status,
    };
    if !ModelRef::parse(&model).is_ok_and(|model| model.provider == Provider::Ollama) {
        return StatusCode::BAD_REQUEST;
    }
    match start_model_action(app, model, action, Some(headers), None).await {
        Ok(_) => StatusCode::ACCEPTED,
        Err((status, _)) => status,
    }
}

// One reservation and detached execution path for Dashboard and MCP. A
// provider-specific route may still wait for completion (RS unload/restart).
pub(super) async fn start_model_action(
    app: Arc<App>,
    model: String,
    action: ollama::ModelAction,
    headers: Option<&HeaderMap>,
    ai_action: Option<run::AiAction>,
) -> Result<tokio::task::JoinHandle<Result<bool, String>>, (StatusCode, String)> {
    start_model_action_inner(app,model,action,headers,ai_action,false).await
}
async fn start_model_action_inner(
    app:Arc<App>,model:String,action:ollama::ModelAction,headers:Option<&HeaderMap>,
    ai_action:Option<run::AiAction>,startup:bool,
)->Result<tokio::task::JoinHandle<Result<bool,String>>,(StatusCode,String)>{
    let _admission = app.context_admission.lock().await;
    if startup&&app.comfyui_service.generation_used(){
        return Err((StatusCode::PRECONDITION_FAILED,"Startup warmup superseded by generation".into()))
    }
    if app.other_scope_busy() || app.task.borrow().busy() {
        return Err((StatusCode::CONFLICT, "Lyra занята или остановлена.".into()));
    }
    let engine = ModelRef::parse(&model).map_err(|error| (StatusCode::BAD_REQUEST, error))?.provider;
    if matches!(action, ollama::ModelAction::Calibrate)
        && (engine != Provider::RustingStrata || ai_action.is_some() || headers.is_some()) {
        return Err((StatusCode::FORBIDDEN, "Calibration is only available in local RustingStrata controls.".into()));
    }
    let store = app.clone();
    let target = model.clone();
    tokio::task::spawn_blocking(move || engine.require_installed(&store, &target))
        .await.map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;
    if !app.task.send_if_modified(|snapshot| {
        headers.is_none_or(|headers| matches_selection(snapshot, headers))
            && snapshot.begin_model_action(model.clone(), action)
    }) {
        return Err((StatusCode::CONFLICT, "Lyra занята или модель изменилась.".into()));
    }
    Ok(execute_model_action(app.clone(), model, action, ai_action))
}

fn execute_model_action(
    app: Arc<App>,
    model: String,
    action: ollama::ModelAction,
    ai_action: Option<run::AiAction>,
) -> tokio::task::JoinHandle<Result<bool, String>> {
    tokio::spawn(async move {
        let result = async {
            let engine = ModelRef::parse(&model)?.provider;
            let tokens = if action.uses_context() {
                let store=app.clone();
                if tokio::task::spawn_blocking(move||store.comfyui_service.release_generation_for_text()).await.map_err(|e|e.to_string())??{app.metrics.lock().await.invalidate();}
                let selected = context_policy::plan_model_context(&app, &model, None, 1, 1).await?
                    .ok_or("Context admission is busy")?;
                if selected.tokens.is_none() {
                    if engine == Provider::RustingStrata { return Err(selected.reason.into()); }
                    // Preserve Ollama's existing engine-default fallback for
                    // explicit Load/Pin only. Inference still requires a window.
                    eprintln!("Auto context for {model}: {}. Using Ollama default for load/pin.", selected.reason);
                }
                selected.tokens
            } else {
                None
            };
            if matches!(action, ollama::ModelAction::Calibrate) {
                // Use the same isolation as benchmarks; do not silently evict
                // unrelated or pinned runners, or compete with image generation.
                super::benchmark_runner::isolate_benchmark(&app, vec![model.clone()]).await?;
            }
            let store = app.clone();
            tokio::task::spawn_blocking(move || match engine {
                Provider::Ollama => ollama::change_model(&model, action, tokens),
                Provider::RustingStrata => store.strata_models.change_model(&store, &model, action, tokens),
            }).await.map_err(|error| error.to_string())?
        }.await;
        app.metrics.lock().await.invalidate();
        app.task.send_modify(|snapshot| {
            snapshot.finish_model_action(action, &result, ai_action);
            if matches!(action, ollama::ModelAction::Calibrate) { snapshot.model_record_changed(); }
        });
        result
    })
}

pub(super) async fn clean_context_profiles(app: Arc<App>) {
    let mut ticker = tokio::time::interval(Duration::from_secs(15));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut seen_orphans = BTreeSet::new();
    loop {
        ticker.tick().await;
        let _admission = app.context_admission.lock().await;
        if app.other_scope_busy() || app.task.borrow().busy() {
            continue;
        }
        let (mode, strategy)=app.project_models.snapshot().await;
        let retained=strategy.retained_model().filter(|model|mode.allows_model(model))
            .filter(|model|ModelRef::parse(model).is_ok_and(|r|r.provider==Provider::Ollama)).map(str::to_owned);
        let store = app.clone();
        seen_orphans = tokio::task::spawn_blocking(move || {
            if let Some(model)=retained.as_deref(){
                if let Err(error)=ollama::retain_resident(model){eprintln!("Primary model retention: {error}");}
            }
            context::clean_orphans(&store.benchmarks, seen_orphans)
        })
        .await
        .unwrap_or_default();
    }
}


// Opt-in warmup uses the normal model action admission and context policy.
// It never starts a disabled engine or bypasses resource admission.
pub(super) async fn warm_primary_on_start(app:Arc<App>){
    let (mode,profile)=app.project_models.snapshot().await;
    let Some(model)=profile.startup_model().filter(|name|mode.allows_model(name)).map(str::to_owned) else{return};
    for _ in 0..55{
        if app.task.borrow().closed(){return}
        let (current_mode,current)=app.project_models.snapshot().await;
        if current_mode!=mode||current.startup_model()!=Some(model.as_str()){return}
        match start_model_action_inner(app.clone(),model.clone(),ollama::ModelAction::Load,None,None,true).await{
            Ok(worker)=>{
                match worker.await{
                    Ok(Ok(_))=>{},
                    Ok(Err(error))=>eprintln!("Primary model warmup: {error}"),
                    Err(error)=>eprintln!("Primary model warmup: {error}"),
                }
                return
            }
            Err((status,error))=>{
                if status==StatusCode::PRECONDITION_FAILED{return}
                if status!=StatusCode::CONFLICT&&status!=StatusCode::SERVICE_UNAVAILABLE{
                    eprintln!("Primary model warmup: {error}");return
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    eprintln!("Primary model warmup: engine unavailable or busy");
}
