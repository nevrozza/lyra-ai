use std::{collections::BTreeSet, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};

use crate::{benchmark, context, model_name, ollama, run};

use super::{App, ai_settings::RoutingMode, context_policy, providers::Provider};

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
    let model=match control_model(&app,&headers).await {Ok(m)=>m,Err(status)=>return status};
    start_code_mode_comparison(app,model,Some(headers),Some(request.scenarios)).await
}
#[derive(serde::Deserialize)]
struct DescriptionRequest {
    description: String,
}

async fn check_pi(app: &Arc<App>, model: &str) -> Result<bool, String> {
    let store = app.clone();
    let source = model.to_owned();
    let tokens = tokio::task::spawn_blocking(move || model_context(&store, &source))
        .await.map_err(|error| error.to_string())??;
    let tokens = if tokens.is_some() {
        context_policy::release_idle_profiles(model, tokens, false).await?;
        tokens
    } else {
        let choice = context_policy::select_idle_auto(app, model, 1, 1).await?;
        Some(choice.tokens.ok_or_else(|| format!("Pi check: Auto context unavailable: {}", choice.reason))?)
    };
    let settings=model_settings(app,model)?;
    super::benchmark_v5::check_pi(app, model, tokens.ok_or("Missing Pi context")?, settings.think.as_ref()).await
}

async fn run_pi_benchmark(app: &Arc<App>, model: String, quick: bool) -> Result<(), String> {
    let result = check_pi(app, &model).await;
    let eligible = matches!(&result, Ok(true));
    let cleanup = isolate_benchmark(app, vec![model.clone()]).await;
    let store = app.clone();
    let source = model.clone();
    tokio::task::spawn_blocking(move || store.benchmarks.save_pi_check(source, result))
        .await.map_err(|error| error.to_string())?
        .map_err(|error| format!("Не удалось сохранить результат проверки Pi: {error}"))?;
    cleanup?;
    if !quick && eligible && !app.task.borrow().benchmark_stop_requested() {
        run_code_mode_benchmark(app, &model, None).await?;
    }
    Ok(())
}

async fn run_code_mode_benchmark(app: &Arc<App>, model: &str, selected: Option<Vec<benchmark::tasks::Scenario>>) -> Result<(), String> {
    // Release both engines before resolving the real solo dispatch window.
    isolate_benchmark(app, vec![model.to_owned()]).await?;
    // Benchmark the actual solo dispatch configuration, not an artificial cap.
    // Resolve the window once, then use exactly that window in every A/B arm.
    let mut settings=model_settings(app,model)?;
    let manual=settings.context_tokens;
    let think=settings.think;
    let auto = context_policy::select_idle_auto(app, model, 1, 1).await;
    let (auto_tokens, auto_reason) = match auto {
        Ok(choice) => (choice.tokens, choice.reason.to_owned()),
        Err(error) => (None, error),
    };
    let (tokens, context_source) = benchmark::tasks::solo_window(manual, auto_tokens)
        .ok_or_else(|| format!("Agent benchmark: Auto context unavailable: {auto_reason}"))?;
    let source = model.to_owned();
    let (model_digest, ollama_version) = tokio::task::spawn_blocking(move || {
        let digest = ollama::model_catalog_details().and_then(|mut catalog| catalog.remove(&source)).and_then(|(_, digest)| digest);
        (digest, ollama::server_version())
    }).await.unwrap_or_default();
    let environment=super::benchmark_v5::agent_environment(think.as_ref());
    let measured_at_unix=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    let report = if selected.is_some(){
        let mut old=settings.code_mode_benchmark.take().ok_or("Run the full V5 benchmark first")?;
        if old.scenario!=benchmark::tasks::SUITE || old.context_tokens!=tokens || old.context_source.as_deref()!=Some(context_source) || old.identity_matches(model_digest.as_ref(),ollama_version.as_ref())!=Some(true) || old.environment.as_ref()!=Some(&environment){return Err("Benchmark configuration changed: run the full V5 benchmark first".into());}
        old.measured_at_unix=measured_at_unix;
        old.stopped_reason=None;
        old
    }else{super::benchmark_v5::new_agent_report(tokens, context_source, think.as_ref(), model_digest, ollama_version)};
    super::benchmark_v5::run_agent_suite(app, model, tokens, think.as_ref(), selected, report).await
}

pub(super) async fn start_code_mode_comparison(
    app: Arc<App>, model: String, headers: Option<HeaderMap>, scenarios:Option<Vec<String>>,
) -> StatusCode {
    let selected=match scenarios {None=>None,Some(names)=>{
        if names.is_empty()||names.len()>7{return StatusCode::BAD_REQUEST;}
        let mut result=Vec::new();for name in names {let Some(s)=benchmark::tasks::Scenario::from_id(&name) else{return StatusCode::BAD_REQUEST;};if result.contains(&s){return StatusCode::BAD_REQUEST;}result.push(s);}Some(result)
    }};
    let admission = app.context_admission.lock().await;
    let Some(loaded) = tokio::task::spawn_blocking(ollama::running_models).await.ok().flatten() else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    // Respect the same exclusive cold-test conditions as the full dashboard profile.
    let base = context::alias(&model);
    if loaded.iter().any(|entry| entry.is_pinned() ||
        (!ollama::same_model(&entry.name, &model) && context::profile_base(&entry.name) != Some(base.as_str()))) {
        return StatusCode::CONFLICT;
    }
    if !app.task.send_if_modified(|snapshot| {
        headers.as_ref().is_none_or(|h| matches_selection(snapshot, h))
            && snapshot.begin_benchmark_profile(model.clone())
    }) { return StatusCode::CONFLICT; }
    drop(admission);
    tokio::spawn(async move {
        let result = run_code_mode_benchmark(&app, &model, selected).await;
        app.metrics.lock().await.invalidate();
        app.task.send_modify(|snapshot| snapshot.finish_benchmark(result));
    });
    StatusCode::ACCEPTED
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
    if request
        .context_tokens
        .is_some_and(|tokens| !context::PRESETS.contains(&tokens))
    {
        return StatusCode::BAD_REQUEST;
    }
    let model = match control_model(&app, &headers).await {
        Ok(model) => model,
        Err(status) => return status,
    };
    if app.task.borrow().busy() {
        return StatusCode::CONFLICT;
    }
    let store = app.clone();
    let saved_model = model.clone();
    match tokio::task::spawn_blocking(move || {
        store.benchmarks.set_context(saved_model, request.context_tokens)
    })
    .await
    {
        Ok(Ok(())) => {
            app.task.send_modify(|snapshot| {
                snapshot.record_model_action(model, None);
                snapshot.model_record_changed();
            });
            StatusCode::NO_CONTENT
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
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
            let known = engine.catalog(&app).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            if !known.contains(&request.model) { return Err(StatusCode::NOT_FOUND); }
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
    use super::providers::{ModelRef, Provider};
    let target = match headers.get("x-lyra-target-model") {
        Some(value) => match value.to_str() { Ok(value) => Some(value.to_owned()), Err(_) => return StatusCode::BAD_REQUEST },
        None => app.task.borrow().model().map(str::to_owned),
    };
    if let Some(model) = target
        && ModelRef::parse(&model).is_ok_and(|reference| reference.provider == Provider::RustingStrata)
    {
        if request.think.as_ref().is_some_and(|value| !matches!(value, ollama::Think::Enabled(_))) {
            return StatusCode::BAD_REQUEST;
        }
        let _admission = app.context_admission.lock().await;
        {
            let snapshot = app.task.borrow();
            if !matches_selection(&snapshot, &headers) || snapshot.closed() {
                return StatusCode::CONFLICT;
            }
        }
        let store = app.clone();
        let result = tokio::task::spawn_blocking(move || {
            let known = Provider::RustingStrata.catalog(&store).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            if !known.contains(&model) { return Err(StatusCode::NOT_FOUND); }
            let provider = Provider::RustingStrata.pi(Some(&store)).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
            if request.think.as_ref().is_some_and(|value| matches!(value, ollama::Think::Enabled(true)))
                && Provider::RustingStrata.thinking_capability(&store, &provider, &model) == super::rustingstrata::ThinkingCapability::NonThinking {
                return Err(StatusCode::BAD_REQUEST);
            }
            Provider::RustingStrata.store(&store).set_thinking(model, request.think).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
        }).await;
        return match result {
            Ok(Ok(())) => {
                app.task.send_modify(run::Snapshot::model_record_changed);
                StatusCode::NO_CONTENT
            }
            Ok(Err(status)) => status,
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
    }
    let model = match control_model(&app, &headers).await {
        Ok(model) => model,
        Err(status) => return status,
    };
    let store = app.clone();
    let result = tokio::task::spawn_blocking(move || {
        if let Some(think) = &request.think {
            let estimate = context::estimate(&model).ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
            if !estimate.thinking_options.contains(think) {
                return Err(StatusCode::BAD_REQUEST);
            }
        }
        store
            .benchmarks
            .set_thinking(model, request.think)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
    })
    .await;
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
    match result {
        Ok(()) => {
            app.task.send_modify(run::Snapshot::model_record_changed);
            if app.task.send_if_modified(run::Snapshot::begin_benchmark_pi_stage) {
                let result = run_pi_benchmark(app, model, quick).await;
                app.task.send_modify(run::Snapshot::model_record_changed);
                result
            } else {
                Ok(())
            }
        }
        Err(error) => Err(error),
    }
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

// Validate the entire selection before reserving the GPU. Only selected raw
// runners and Lyra-owned idle context profiles may be released; never pinned
// or unrelated raw runners.
fn batch_can_release(loaded: &[ollama::Model], models: &[String]) -> bool {
    loaded.iter().all(|entry| !entry.is_pinned() &&
        (context::is_alias(&entry.name) || models.iter().any(|model| ollama::same_model(&entry.name, model))))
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

pub(super) async fn start_ordered_benchmark_batch(
    app: Arc<App>, models: Vec<String>, headers: Option<HeaderMap>, quick: bool,
) -> Result<StatusCode, (StatusCode, String)> {
    use super::providers::{ModelRef, Provider};
    if models.is_empty() || models.iter().any(|name| ModelRef::parse(name).is_err()) ||
        models.iter().collect::<BTreeSet<_>>().len() != models.len() {
        return Err((StatusCode::BAD_REQUEST, "Select distinct valid benchmark models".into()));
    }
    let admission = app.context_admission.lock().await;
    if app.task.borrow().busy() { return Err((StatusCode::CONFLICT, "Lyra is busy".into())); }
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
                provider.managed_context(&store, name, None).map_err(|error| (StatusCode::BAD_REQUEST, error))?;
            }
        }
        // Never confuse a failed residency query with a clean GPU.
        check_benchmark_isolation(&store, &names).map_err(|error| (StatusCode::CONFLICT, error))
    }).await.map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;
    if !app.task.send_if_modified(|snapshot| {
        headers.as_ref().is_none_or(|h| matches_selection(snapshot, h)) &&
            snapshot.begin_benchmark_batch(models.clone())
    }) { return Err((StatusCode::CONFLICT, "Lyra or model selection changed".into())); }
    drop(admission);
    tokio::spawn(run_benchmark_batch(app, models, quick));
    Ok(StatusCode::ACCEPTED)
}

fn check_benchmark_isolation(app: &App, allowed: &[String]) -> Result<(), String> {
    let loaded = app.ollama_service.benchmark_runners()?;
    if !batch_can_release(&loaded, allowed) {
        return Err("Unpin Ollama models and unload unrelated runners before benchmarking".into());
    }
    if app.strata_models.pinned() { return Err("Unpin RustingStrata before benchmarking".into()); }
    if let Some(resident) = app.strata_models.benchmark_resident(app)?
        && !allowed.contains(&resident)
    {
        return Err(format!("Unload unrelated RustingStrata runner {resident} before benchmarking"));
    }
    Ok(())
}

pub(super) async fn isolate_benchmark(app: &Arc<App>, allowed: Vec<String>) -> Result<(), String> {
    let store = app.clone();
    tokio::task::spawn_blocking(move || {
        check_benchmark_isolation(&store, &allowed)?;
        let loaded = store.ollama_service.benchmark_runners()?;
        if !batch_can_release(&loaded, &allowed) { return Err("Ollama runner state changed".into()); }
        for entry in &loaded { ollama::unload_profile(&entry.name)?; }
        if !loaded.is_empty() { ollama::wait_unloaded(|_| true)?; }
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

async fn run_benchmark_batch(app: Arc<App>, models: Vec<String>, quick: bool) {
    use super::providers::{ModelRef, Provider};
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
            app.task.send_modify(|snapshot| { snapshot.advance_benchmark_batch(Ok(()), false); });
            break;
        }
        // Recheck both engines before every entry; no unrelated runner is
        // implicitly evicted after admission.
        let ready = isolate_benchmark(&app, Vec::new()).await;
        if let Err(error) = ready {
            app.task.send_modify(|snapshot| { snapshot.advance_benchmark_batch(Err(error), false); });
            break;
        }
        let comparison = super::benchmark_v5::run(&app, &model, &models, index, quick).await;
        let result = match comparison {
            Err(error) => Err(error),
            Ok(()) if app.task.borrow().benchmark_stop_requested() => Ok(()),
            Ok(()) => match ModelRef::parse(&model).map(|reference| reference.provider) {
                Ok(Provider::Ollama) => run_full_profile(&app, model.clone(), quick).await,
                Ok(Provider::RustingStrata) => super::rustingstrata::run_benchmark_model(&app, &model, quick).await,
                Err(error) => Err(error),
            },
        };
        let cleanup = isolate_benchmark(&app, vec![model]).await;
        let safe = cleanup.is_ok();
        let result = cleanup.and(result);
        app.metrics.lock().await.invalidate();
        let mut more = false;
        app.task.send_modify(|snapshot| { more = snapshot.advance_benchmark_batch(result, safe); });
        if !more { break; }
    }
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
    let model = match control_model(&app, headers).await {
        Ok(model) => model,
        Err(status) => return status,
    };
    let admission = app.context_admission.lock().await;
    if !app.task.send_if_modified(|snapshot| {
        matches_selection(snapshot, headers) && snapshot.begin_model_action(model.clone(), action)
    }) {
        return StatusCode::CONFLICT;
    }

    drop(admission);
    execute_model_action(app, model, action, None);
    StatusCode::ACCEPTED
}

pub(super) fn execute_model_action(
    app: Arc<App>,
    model: String,
    action: ollama::ModelAction,
    ai_action: Option<run::AiAction>,
) -> tokio::task::JoinHandle<Result<bool, String>> {
    tokio::spawn(async move {
        let result = async {
            if super::providers::ModelRef::parse(&model)?.provider == super::providers::Provider::RustingStrata {
                let store = app.clone();
                return tokio::task::spawn_blocking(move || store.strata_models.change_model(&store, &model, action))
                    .await.map_err(|error| error.to_string())?;
            }
            let tokens = if action.uses_context() {
                let record = model_settings(&app, &model)?;
                if record.context_tokens.is_some() {
                    context_policy::release_idle_profiles(&model, record.context_tokens, false).await?;
                    record.context_tokens
                } else {
                    let selected = context_policy::select_idle_auto(&app, &model, 1, 1).await?;
                    if selected.tokens.is_none() { eprintln!("Auto context for {model}: {}. Using Ollama default for load/pin.", selected.reason); }
                    selected.tokens
                }
            } else {
                None
            };
            tokio::task::spawn_blocking(move || ollama::change_model(&model, action, tokens))
                .await.map_err(|error| error.to_string())?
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

