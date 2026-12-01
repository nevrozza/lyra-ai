use std::{collections::BTreeSet, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};

use crate::{benchmark, context, model_name, ollama, run};

use super::{App, ai_settings::RoutingMode, context_policy, providers::{ModelRef, Provider}};
use super::benchmark_runner::{start_code_mode_comparison, start_ordered_benchmark_batch};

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
        .route("/model/benchmark/scenarios", post(start_scenarios))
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
        .route(
            "/model/thinking",
            get(model_thinking).post(set_model_thinking),
        )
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
#[derive(serde::Deserialize)]
struct ScenarioRequest {scenarios:Vec<String>}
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

async fn start_scenarios(State(app):State<Arc<App>>,headers:HeaderMap,Json(request):Json<ScenarioRequest>)->StatusCode{
    let model = if let Some(value) = headers.get("x-lyra-target-model") {
        let Ok(value) = value.to_str() else { return StatusCode::BAD_REQUEST; };
        if super::providers::ModelRef::parse(value).is_err() { return StatusCode::BAD_REQUEST; }
        value.to_owned()
    } else {
        match control_model(&app, &headers).await { Ok(model) => model, Err(status) => return status }
    };
    start_code_mode_comparison(app,model,Some(headers),Some(request.scenarios)).await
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
            let auto = store.strata_models.auto_context(&store, &model, &metrics.gpus);
            let record = store.strata_benchmarks.get(&model).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            let limits=store.resources.limits();
            let ram=metrics.ram.as_ref().map(|r|limits.ram_budget(r.total,r.used));
            let gpu=metrics.gpus.iter().filter_map(|g|g.vram.as_ref()).map(|v|context::gpu_budget(limits.vram_available(v.total,v.used,0),1)).max();
            let preview = |point: &benchmark::ProviderPoint| {
                let measured=point.resource_bytes(limits.hybrid);
                let adjusted=measured.map(|(v,r)|{
                    if let Some(profile) = record.provider_profile.as_ref() {
                        return context_policy::adjust_measured(&store, &model, &profile.identity, &record, limits,
                            point.sample.context_tokens, (gpu.unwrap_or(0), ram.unwrap_or(0)), (v, r));
                    }
                    (v,r)
                });
                let rejected=adjusted.is_some_and(|(v,r)|v==u64::MAX||r==u64::MAX);
                let adjusted=adjusted.filter(|(v,r)|*v!=u64::MAX&&*r!=u64::MAX);
                let demand=adjusted.or(measured);
                serde_json::json!({
                    "source":"measured", "total_bytes_excluding_unknown_kv":demand.map(|(v,_)|v),
                    "required_ram_bytes":demand.map(|(_,r)|r), "ram_available_bytes":ram,
                    "best_gpu_vram_available_bytes":gpu, "kv_included":true,
                    "runtime_adjusted":adjusted!=measured&&adjusted.is_some(),"runtime_rejected":rejected,
                    "speed_approved":record.provider_profile.as_ref().map(|p|point.comparable_generation_rate().is_some()&&p.slowdown(point).is_none()),
                    "vram_shortfall_bytes":demand.zip(gpu).map(|((v,_),b)|v.saturating_sub(b)),
                    "ram_shortfall_bytes":demand.zip(ram).map(|((_,r),b)|r.saturating_sub(b)),
                    "resource_limits":limits
                })
            };
            let points = record.provider_profile.as_ref()
                .map(|profile| profile.points.iter().filter(|p| p.verified_gpu_bytes.is_some())
                    .map(|p| (p.sample.context_tokens, preview(p))).collect::<std::collections::BTreeMap<_,_>>()).unwrap_or_default();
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
    let reclaimable = if app.task.borrow().busy() { 0 } else {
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
        let snapshot = app.task.borrow();
        if snapshot.busy() || headers.is_some_and(|headers| !matches_selection(&snapshot, headers)) {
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

#[derive(serde::Deserialize)]
struct ThinkingRequest {
    think: Option<ollama::Think>,
}

#[derive(serde::Serialize)]
struct ThinkingSettings {
    options: Vec<ollama::Think>,
    think: Option<ollama::Think>,
    default: serde_json::Value,
    off_uses_lowest: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    capability: Option<super::rustingstrata::ThinkingCapability>,
}

async fn model_thinking(
    State(app): State<Arc<App>>,
    Query(request): Query<SelectRequest>,
) -> Result<Json<ThinkingSettings>, StatusCode> {
    use super::providers::{ModelRef, Provider};
    let engine = ModelRef::parse(&request.model).map_err(|_| StatusCode::BAD_REQUEST)?.provider;
    tokio::task::spawn_blocking(move || {
        if engine == Provider::RustingStrata {
            engine.require_installed(&app, &request.model).map_err(|(status, _)| status)?;
            use super::rustingstrata::ThinkingCapability;
            let provider = engine.pi(Some(&app)).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            let capability = engine.thinking_capability(&app, &provider, &request.model);
            let saved = engine.store(&app).get(&request.model).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?.think;
            let think = capability.effective(saved);
            let non_thinking = capability == ThinkingCapability::NonThinking;
            // Upstream accepts enable_thinking. Whether a model can truly omit
            // reasoning is architecture-specific (e.g. Inkling retains a short block).
            return Ok(Json(ThinkingSettings {
                options: if non_thinking { Vec::new() } else { vec![ollama::Think::Enabled(false), ollama::Think::Enabled(true)] },
                think,
                default: serde_json::json!(!non_thinking),
                off_uses_lowest: false,
                capability: Some(capability),
            }));
        }
        let estimate = context::estimate(&request.model).ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        let think = app
            .benchmarks
            .get(&request.model)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .think;
        let off_uses_lowest = estimate.thinking["values"]
            .as_array()
            .is_some_and(|values| !values.iter().any(|value| value == &false));
        Ok(Json(ThinkingSettings {
            options: estimate.thinking_options,
            think,
            default: estimate.thinking["default"].clone(),
            off_uses_lowest,
            capability: None,
        }))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}

async fn set_model_thinking(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<ThinkingRequest>,
) -> StatusCode {
    let model = match preference_target(&app, &headers) {
        Ok(model) => model,
        Err(status) => return status,
    };
    let engine = match ModelRef::parse(&model) {
        Ok(model) => model.provider,
        Err(_) => return StatusCode::BAD_REQUEST,
    };
    let _admission = app.context_admission.lock().await;
    {
        let snapshot = app.task.borrow();
        if !matches_selection(&snapshot, &headers) || snapshot.closed() {
            return StatusCode::CONFLICT;
        }
    }
    let store = app.clone();
    let result = tokio::task::spawn_blocking(move || {
        // Preserve the selected Ollama model's ability to reset a saved
        // thinking preference offline; explicit targets require live names.
        if engine == Provider::RustingStrata || headers.contains_key("x-lyra-target-model") {
            engine.require_installed(&store, &model).map_err(|(status, _)| status)?;
        }
        if let Some(think) = &request.think {
            match engine {
                Provider::Ollama => {
                    let estimate = context::estimate(&model).ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
                    if !estimate.thinking_options.contains(think) {
                        return Err(StatusCode::BAD_REQUEST);
                    }
                }
                Provider::RustingStrata => {
                    if !matches!(think, ollama::Think::Enabled(_)) {
                        return Err(StatusCode::BAD_REQUEST);
                    }
                    let worker = engine.pi(Some(&store)).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
                    if matches!(think, ollama::Think::Enabled(true))
                        && engine.thinking_capability(&store, &worker, &model) == super::rustingstrata::ThinkingCapability::NonThinking
                    {
                        return Err(StatusCode::BAD_REQUEST);
                    }
                }
            }
        }
        engine.store(&store).set_thinking(model, request.think).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
    }).await;
    match result {
        Ok(Ok(())) => {
            app.task.send_modify(run::Snapshot::model_record_changed);
            StatusCode::NO_CONTENT
        }
        Ok(Err(status)) => status,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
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
    let _admission = app.context_admission.lock().await;
    if app.task.borrow().busy() {
        return Err((StatusCode::CONFLICT, "Lyra занята или остановлена.".into()));
    }
    let engine = ModelRef::parse(&model).map_err(|error| (StatusCode::BAD_REQUEST, error))?.provider;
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
            let store = app.clone();
            tokio::task::spawn_blocking(move || match engine {
                Provider::Ollama => ollama::change_model(&model, action, tokens),
                Provider::RustingStrata => store.strata_models.change_model(&store, &model, action, tokens),
            }).await.map_err(|error| error.to_string())?
        }.await;
        app.metrics.lock().await.invalidate();
        app.task.send_modify(|snapshot| {
            snapshot.finish_model_action(action, &result, ai_action);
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
        if app.task.borrow().busy() {
            continue;
        }
        let store = app.clone();
        seen_orphans = tokio::task::spawn_blocking(move || {
            context::clean_orphans(&store.benchmarks, seen_orphans)
        })
        .await
        .unwrap_or_default();
    }
}

