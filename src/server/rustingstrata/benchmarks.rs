use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{App, HttpError, local_dashboard, storage_error};
use crate::{
    benchmark::{
        self, GpuSampler, ProviderPerformance, ProviderPoint, ProviderProfile, Stage,
    },
    run::Snapshot,
    server::{
        benchmark_v5,
        providers::{ModelRef, PiProvider, Provider},
    },
};

#[derive(Deserialize)]
struct Selection {
    model: String,
}

#[derive(Deserialize)]
struct Request {
    model: String,
    #[serde(default)]
    quick: bool,
}

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/model/rustingstrata/benchmark", get(read).post(start))
        .route(
            "/model/rustingstrata/benchmark/models",
            get(measured_models),
        )
        .route("/model/rustingstrata/benchmark/stop", post(stop))
        .route("/model/rustingstrata/preferences", post(save_preferences))
        .route("/model/rustingstrata/context", post(save_context))
        .route("/model/rustingstrata/benchmark/analysis", get(get_analysis).post(save_analysis))
        .route("/model/rustingstrata/benchmark/export", get(export_benchmarks))
        .route("/model/rustingstrata/benchmark/batch", post(start_batch))
        .route("/model/rustingstrata/benchmark/batch/stop", post(stop_batch))
}

async fn get_analysis(State(app): State<Arc<App>>) -> Result<Json<Value>, StatusCode> {
    tokio::task::spawn_blocking(move || app.strata_benchmarks.benchmark_analysis())
        .await.ok().and_then(Result::ok).map(Json).ok_or(StatusCode::INTERNAL_SERVER_ERROR)
}

async fn export_benchmarks(State(app): State<Arc<App>>) -> Result<Json<Value>, StatusCode> {
    tokio::task::spawn_blocking(move || {
        let mut export=app.strata_benchmarks.benchmark_export()?;
        export["runtime_profiles"]=app.runtime_profiles.export_provider(Some(true));
        export["delegation_quality"]=app.delegation_quality.export(None,Some(true),false);
        Ok::<_,std::io::Error>(export)
    }).await.ok().and_then(Result::ok).map(Json).ok_or(StatusCode::INTERNAL_SERVER_ERROR)
}

async fn save_analysis(
    State(app): State<Arc<App>>,
    Json(request): Json<crate::server::models::AnalysisRequest>,
) -> StatusCode {
    if request.markdown.len() > 65536 { return StatusCode::BAD_REQUEST; }
    match tokio::task::spawn_blocking(move || app.strata_benchmarks.save_benchmark_analysis(request.markdown, request.revision)).await {
        Ok(Ok(true)) => StatusCode::NO_CONTENT,
        Ok(Ok(false)) => StatusCode::CONFLICT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn model_id(model: &str) -> Result<&str, HttpError> {
    match ModelRef::parse(model) {
        Ok(model) if model.provider == Provider::RustingStrata => Ok(model.id),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "Выбери модель RustingStrata.".into(),
        )),
    }
}

async fn read(
    State(app): State<Arc<App>>,
    Query(selection): Query<Selection>,
) -> Result<Json<benchmark::Record>, HttpError> {
    model_id(&selection.model)?;
    tokio::task::spawn_blocking(move || app.strata_benchmarks.get(&selection.model))
        .await
        .map_err(storage_error)?
        .map(Json)
        .map_err(storage_error)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    model: String,
    description: Option<String>,
    code_mode: Option<bool>,
}

async fn save_preferences(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<Preferences>,
) -> Result<StatusCode, HttpError> {
    local_dashboard(&app, &headers)?;
    model_id(&request.model)?;
    if request.description.is_none() && request.code_mode.is_none() {
        return Err((StatusCode::BAD_REQUEST, "Нет изменённых настроек.".into()));
    }
    if request.description.as_ref().is_some_and(|description| description.chars().count() > 2000) {
        return Err((StatusCode::BAD_REQUEST, "Описание слишком длинное.".into()));
    }
    let store = app.clone();
    tokio::task::spawn_blocking(move || {
        let models = Provider::RustingStrata.catalog(&store)
            .map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?;
        if !models.contains(&request.model) {
            return Err((StatusCode::NOT_FOUND, "Модель отсутствует в каталоге RustingStrata.".into()));
        }
        store.strata_benchmarks.set_provider_preferences(request.model, request.description, request.code_mode)
            .map_err(storage_error)
    }).await.map_err(storage_error)??;
    app.task.send_modify(Snapshot::model_record_changed);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextSetting {
    model: String,
    context_tokens: Option<u32>,
}

async fn save_context(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<ContextSetting>,
) -> Result<StatusCode, HttpError> {
    local_dashboard(&app, &headers)?;
    model_id(&request.model)?;
    if request.context_tokens.is_some_and(|tokens| !crate::context::PRESETS.contains(&tokens)) {
        return Err((StatusCode::BAD_REQUEST, "Выбери поддерживаемый размер контекста.".into()));
    }
    let _admission = app.context_admission.lock().await;
    if app.task.borrow().busy() {
        return Err((StatusCode::CONFLICT, "Lyra занята.".into()));
    }
    let store = app.clone();
    tokio::task::spawn_blocking(move || {
        let known = match Provider::RustingStrata.catalog(&store) {
            Ok(names) => names,
            Err(error) => store.catalog_cache.blocking_lock().names(Provider::RustingStrata)
                .map(|names| names.to_vec()).ok_or((StatusCode::SERVICE_UNAVAILABLE, error))?,
        };
        if !known.contains(&request.model) {
            return Err((StatusCode::NOT_FOUND, "Модель отсутствует в каталоге RustingStrata.".into()));
        }
        store.strata_benchmarks.set_context(request.model, request.context_tokens).map_err(storage_error)
    }).await.map_err(storage_error)??;
    app.task.send_modify(Snapshot::model_record_changed);
    Ok(StatusCode::NO_CONTENT)
}

async fn measured_models(State(app): State<Arc<App>>) -> Result<Json<Vec<String>>, HttpError> {
    tokio::task::spawn_blocking(move || app.strata_benchmarks.model_names())
        .await
        .map_err(storage_error)?
        .map(Json)
        .map_err(storage_error)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchRequest {
    models: Vec<String>,
    #[serde(default)]
    quick: bool,
}

async fn start_batch(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<BatchRequest>,
) -> Result<StatusCode, HttpError> {
    local_dashboard(&app, &headers)?;
    start_batch_for_models(app, request.models, request.quick).await
}

pub(super) async fn start_batch_for_models(app: Arc<App>, models: Vec<String>, quick: bool) -> Result<StatusCode, HttpError> {
    for model in &models { model_id(model)?; }
    crate::server::models::start_ordered_benchmark_batch(app, models, None, quick).await
}

async fn stop_batch(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<StatusCode, HttpError> {
    local_dashboard(&app, &headers)?;
    if app.task.send_if_modified(|state| {
        state.benchmark_model().is_some_and(|model| ModelRef::parse(model)
            .is_ok_and(|model| model.provider == Provider::RustingStrata))
            && state.request_benchmark_batch_stop()
    }) {
        Ok(StatusCode::ACCEPTED)
    } else {
        Err((StatusCode::CONFLICT, "Нет активной очереди RustingStrata.".into()))
    }
}

async fn start(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<Request>,
) -> Result<StatusCode, HttpError> {
    local_dashboard(&app, &headers)?;
    model_id(&request.model)?;
    crate::server::models::start_ordered_benchmark_batch(app, vec![request.model], None, request.quick).await
}

async fn stop(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(selection): Json<Selection>,
) -> Result<StatusCode, HttpError> {
    local_dashboard(&app, &headers)?;
    model_id(&selection.model)?;
    if app
        .task
        .send_if_modified(|state| state.request_benchmark_stop(&selection.model))
    {
        return Ok(StatusCode::ACCEPTED);
    }
    Err((
        StatusCode::CONFLICT,
        "Нет активного замера для этой модели.".into(),
    ))
}

pub(super) async fn run(
    app: &Arc<App>,
    _provider: &PiProvider,
    model: &str,
    quick: bool,
    manual_context: Option<u32>,
) -> Result<(), String> {
    if app.task.borrow().benchmark_stop_requested() {
        return Ok(());
    }
    app.task
        .send_modify(|state| state.set_benchmark_stage(Stage::LoadingAndPrefill));
    let store = app.clone();
    let key = model.to_owned();
    let prepared = tokio::task::spawn_blocking(move || {
        store.ollama_service.require_benchmark_empty()?;
        let worker = store.strata_models.empty_for_profile(&store)?;
        let gpus = benchmark::gpu_snapshot();
        let identity = store.strata_models.profile_identity(&worker, &key, &gpus);
        if let Ok((identity, weights)) = identity {
            let mut profile = ProviderProfile { identity, protocol: Some("hybrid_v1".into()), points: Vec::new(), stopped_reason: None };
            let mut windows = vec![4096u32].into_iter();
            let mut lower = None::<u32>;
            let mut upper = None::<u32>;
            let mut initialized = false;
            loop {
                if store.task.borrow().benchmark_stop_requested() {
                    profile.stopped_reason = Some("Прогон остановлен пользователем.".into()); break;
                }
                let tokens = match (lower, upper) {
                    (Some(low), Some(high)) if high.saturating_sub(low) > 2048 => {
                        let mid = (low + (high-low)/2) / 1024 * 1024;
                        if mid <= low || mid >= high { break; } mid
                    }
                    (_, Some(_)) => break,
                    (_, None) => match windows.next() { Some(tokens) => tokens, None => break },
                };
                if let Err(error) = store.ollama_service.require_benchmark_empty() {
                    profile.stopped_reason = Some(error); break;
                }
                if store.strata_models.benchmark_resident(&store)?.is_some_and(|resident|resident!=key) {
                    profile.stopped_reason = Some("Unrelated RustingStrata model appeared during profiling".into()); break;
                }
                let worker = store.strata_models.empty_for_profile(&store)?;
                let limits=store.resources.limits();
                let Some((gpu,ram))=benchmark::profile_resource_budget(limits) else {profile.stopped_reason=Some("Memory telemetry unavailable".into());break;};
                if weights>gpu.saturating_add(if limits.hybrid{ram}else{0}) {profile.stopped_reason=Some("Model weights exceed combined resource budget".into());break;}
                let sampler = GpuSampler::start();
                let started = Instant::now();
                let point = store.strata_models.prepare(&worker, &key, tokens)
                    .and_then(|reused| measure_performance(&worker, model_id(&key).map_err(|(_,error)| error)?,
                        tokens, sampler, started.elapsed().as_millis() as u64, reused, (!reused).then_some(weights)));
                match point {
                    Ok(point) => {
                        if let Err(error) = store.ollama_service.require_benchmark_empty() {
                            profile.stopped_reason = Some(error); break;
                        }
                        let props = worker.strata_props()?;
                        if !initialized {
                            initialized = true;
                            let maximum = props["n_ctx_train"].as_u64().filter(|value| *value >= 4096).unwrap_or(4096).min(1 << 20);
                            windows = benchmark::profile_windows(maximum).into_iter();
                            let _ = windows.next();
                        }
                        let mut point = point;
                        let same_identity = store.strata_models.profile_identity(&worker, &key, &benchmark::gpu_snapshot())
                            .is_ok_and(|(identity, _)| identity == profile.identity);
                        let ceiling_ok = props["n_ctx_train"].as_u64().is_some_and(|ceiling| u64::from(tokens) <= ceiling);
                        if !same_identity || !ceiling_ok {
                            point.verified_gpu_bytes = None;
                            point.resident_gpu_bytes = None;
                            point.speed_probe = None;
                        }
                        let fits=point.resource_bytes(limits.hybrid).is_some_and(|(v,r)|v<=gpu && r<=ram);
                        let slowdown = profile.slowdown(&point);
                        let verified = point.comparable_generation_rate().is_some();
                        let reason = if let Some(percent) = slowdown {
                            format!("At {tokens} tokens short-probe generation slowed by {percent}% compared with a smaller verified window")
                        } else if verified && !fits {
                            format!("At {tokens} tokens the measured RAM/VRAM peak exceeded the budget or hybrid policy")
                        } else {
                            format!("At {tokens} tokens full-context GPU measurement or comparable short-probe generation could not be verified")
                        };
                        let valid = fits && verified && slowdown.is_none();
                        profile.points.push(point);
                        if !same_identity {
                            profile.stopped_reason = Some("Profile identity changed during benchmark".into()); break;
                        }
                        if valid { lower = Some(tokens); } else {
                            upper = Some(tokens); profile.stopped_reason = Some(reason);
                        }
                    }
                    Err(error) => { upper = Some(tokens); profile.stopped_reason = Some(format!("{tokens} tokens: {error}")); }
                }
            }
            profile.points.sort_by_key(|point| point.sample.context_tokens);
            store.strata_benchmarks.save_provider_profile(key.clone(), profile).map_err(|error| error.to_string())?;
            store.task.send_modify(Snapshot::model_record_changed);
        } else if manual_context.is_none() {
            return Err(identity.err().unwrap_or_else(|| "Cannot establish profile identity".into()));
        }
        if store.task.borrow().benchmark_stop_requested() { return Ok(None); }
        // Free the measured runner before selecting against the actual free budget.
        store.ollama_service.require_benchmark_empty()?;
        if store.strata_models.benchmark_resident(&store)?.is_some_and(|resident|resident!=key) {
            return Err("Cannot verify isolation before final RustingStrata probe".into());
        }
        let worker = store.strata_models.empty_for_profile(&store)?;
        let (tokens, context_source) = match manual_context {
            Some(tokens) => (tokens, "manual"),
            None => {
                let choice = store.strata_models.auto_context(&store, &key, &benchmark::gpu_snapshot());
                let tokens = choice.tokens.ok_or_else(|| {
                    let detail = store.strata_benchmarks.get(&key).ok()
                        .and_then(|record| record.provider_profile)
                        .and_then(|profile| profile.stopped_reason);
                    match detail {
                        Some(detail) => format!("Auto context unavailable: {}; context profiling stopped: {detail}", choice.reason),
                        None => format!("Auto context unavailable: {}", choice.reason),
                    }
                })?;
                (tokens, choice.source)
            }
        };
        let sampler = GpuSampler::start();
        let started = Instant::now();
        let reused = store.strata_models.prepare(&worker, &key, tokens)?;
        let sample = measure_performance(&worker, model_id(&key).map_err(|(_, error)| error)?,
            tokens, sampler, started.elapsed().as_millis() as u64, reused, None)?.sample;
        store.strata_benchmarks.save_provider_performance(key, sample).map_err(|error| error.to_string())?;
        Ok::<_, String>(Some((tokens, context_source)))
    }).await.map_err(|error| error.to_string())??;
    let Some((context_tokens, context_source)) = prepared else { return Ok(()); };
    app.task.send_modify(Snapshot::model_record_changed);
    if !app
        .task
        .send_if_modified(Snapshot::begin_benchmark_pi_stage)
    {
        return Ok(());
    }
    let store = app.clone();
    let key = model.to_owned();
    let think = tokio::task::spawn_blocking(move || {
        let provider = Provider::RustingStrata.pi(Some(&store))?;
        let capability = Provider::RustingStrata.thinking_capability(&store, &provider, &key);
        let saved = Provider::RustingStrata.store(&store).get(&key).map_err(|error| error.to_string())?.think;
        Ok::<_, String>(capability.effective(saved))
    }).await.map_err(|error| error.to_string())??;
    let pi = benchmark_v5::check_pi(app, model, context_tokens, think.as_ref()).await;
    let passed = matches!(pi, Ok(true));
    let store = app.clone();
    let key = model.to_owned();
    tokio::task::spawn_blocking(move || store.strata_benchmarks.save_pi_check(key, pi))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    app.task.send_modify(Snapshot::model_record_changed);
    if !quick && passed && !app.task.borrow().benchmark_stop_requested() {
        let mut report = benchmark_v5::new_agent_report(context_tokens, context_source, think.as_ref(), None, None);
        // Persist the actual live RS identity with this agent run, not the
        // identity of an unrelated earlier hardware profile.
        let store=app.clone();
        let key=model.to_owned();
        let identity=tokio::task::spawn_blocking(move||{
            let provider=Provider::RustingStrata.pi(Some(&store)).ok()?;
            store.strata_models.profile_identity(&provider,&key,&benchmark::gpu_snapshot()).ok().map(|(id,_)|id)
        }).await.ok().flatten();
        if let Some(environment)=report.environment.as_mut(){environment["rustingstrata_identity"]=serde_json::json!(identity);}
        benchmark_v5::run_agent_suite(app, model, context_tokens, think.as_ref(), None, report).await?;
    }
    Ok(())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn completion(
    provider: &PiProvider,
    model: &str,
    text: &str,
    limit: u32,
    timeout: u64,
) -> Result<Value, String> {
    let request = provider.request(
        "POST",
        &format!("{}/chat/completions", provider.base_url),
        Duration::from_secs(timeout),
    );
    let response: Value = request
        .send_json(json!({
            "model": model, "stream": false, "max_tokens": limit, "temperature": 0.0, "seed": benchmark::SEED,
            "chat_template_kwargs": { "enable_thinking": false },
            "messages": [{ "role": "user", "content": text }]
        }))
        .map_err(|error| format!("RustingStrata benchmark request failed: {error}"))?
        .into_json()
        .map_err(|error| format!("Invalid RustingStrata benchmark response: {error}"))?;
    if response["model"].as_str() != Some(model) {
        return Err("RustingStrata returned a different model for the benchmark".into());
    }
    Ok(response)
}

use benchmark::profile_fill_verified;

fn profile_prompt(provider: &PiProvider, window: u32) -> Result<String, String> {
    let root = provider.base_url.strip_suffix("/v1").ok_or("Invalid provider URL")?;
    let count = |content: &str| -> Result<usize, String> {
        let result: Value = provider.request("POST", &format!("{root}/tokenize"), Duration::from_secs(60))
            .send_json(json!({"content":content,"add_special":false}))
            .map_err(|error| error.to_string())?.into_json().map_err(|error| error.to_string())?;
        Ok(result["tokens"].as_array().ok_or("Tokenizer did not return token IDs")?.len())
    };
    // Leave space for template overhead and 128 output tokens, while
    // still reaching 95% even at the initial 4096-token window.
    let target = (window as usize).saturating_sub(176);
    let make = benchmark::profile_fill_prompt;
    let mut rows = (target / 12).max(1);
    for _ in 0..6 {
        let prompt = make(rows);
        let actual = count(&prompt)?;
        if actual <= target && actual >= target.saturating_sub(16) { return Ok(prompt); }
        if actual == 0 { return Err("Tokenizer returned no tokens".into()); }
        let scaled = rows.saturating_mul(target.saturating_sub(12)) / actual;
        rows = if scaled == rows { if actual > target { rows.saturating_sub(1) } else { rows.saturating_add(1) } } else { scaled };
        if rows > 200_000 { return Err("Synthetic context fixture exceeds safety limit".into()); }
    }
    Err("Could not calibrate a near-full context prompt".into())
}

fn measure_performance(provider: &PiProvider, model: &str, context_tokens: u32, sampler: GpuSampler, preparation_ms: u64, reused: bool, weights: Option<u64>) -> Result<ProviderPoint, String> {
    let started = Instant::now();
    let probe_response = completion(provider, model, benchmark::PROMPT, benchmark::TOKEN_LIMIT, 300)?;
    let probe = performance_sample(provider, &probe_response, context_tokens, started.elapsed().as_millis() as u64, preparation_ms, reused, Default::default())?;
    // The short probe matches Ollama's workload; the separate filled prompt
    // establishes physical memory demand on this lazy-cache engine.
    let filled = if weights.is_some() {
        Some(profile_prompt(provider, context_tokens)?)
    } else { None };
    let fill_started = Instant::now();
    let response = match &filled {
        Some(prompt) => completion(provider, model, prompt, benchmark::TOKEN_LIMIT, 1800)?,
        None => probe_response,
    };
    let usage = &response["usage"];
    let count = |key: &str| usage[key].as_u64().filter(|count| *count > 0);
    let observed = provider.observed_context();
    if observed != Some(u64::from(context_tokens)) {
        return Err(format!(
            "RustingStrata reported context {observed:?}, expected {context_tokens}"
        ));
    }
    let input_tokens = count("prompt_tokens").ok_or("RustingStrata did not report input tokens")?;
    let output_tokens = measured_output_tokens(&response)?;
    let stats = provider.strata_stats()?;
    let filled_window = profile_fill_verified(context_tokens, input_tokens, output_tokens)
        && stats.resident() == Some(model) && stats.slots <= 1
        && matches!(stats.backend.as_str(), "cuda" | "vulkan");
    let (memory, verified_gpu_bytes, resident_gpu_bytes, available_gpu_bytes, full_gpu_verified) =
        sampler.finish_provider(weights.filter(|_| filled_window));
    let elapsed_ms = if filled.is_some() { fill_started.elapsed().as_millis() as u64 } else { probe.elapsed_ms };
    let sample = performance_sample(provider, &response, context_tokens, elapsed_ms, preparation_ms, reused, memory)?;
    Ok(ProviderPoint { sample, speed_probe: filled.is_some().then_some(probe), verified_gpu_bytes, resident_gpu_bytes, available_gpu_bytes, full_gpu_verified })
}

fn measured_output_tokens(response: &Value) -> Result<u64, String> {
    let finish = response["choices"][0]["finish_reason"].as_str().unwrap_or("unknown");
    match response["usage"]["completion_tokens"].as_u64() {
        Some(n) if n > 0 => Ok(n),
        Some(_) => Err(format!("RustingStrata generated zero tokens (finish_reason={finish})")),
        None => Err(format!("RustingStrata did not report completion_tokens (finish_reason={finish})")),
    }
}

fn performance_sample(provider: &PiProvider, response: &Value, context_tokens: u32, elapsed_ms: u64,
    preparation_ms: u64, reused: bool, memory: benchmark::AgentMemory) -> Result<ProviderPerformance, String> {
    let (timing, usage) = (&response["timings"], &response["usage"]);
    if provider.observed_context() != Some(u64::from(context_tokens)) {
        return Err(format!("RustingStrata changed context during benchmark: expected {context_tokens}"));
    }
    let count = |key: &str| usage[key].as_u64().filter(|count| *count > 0);
    let output_tokens = measured_output_tokens(response)?;
    Ok(ProviderPerformance {
        measured_at_unix: now(),
        context_tokens,
        elapsed_ms,
        preparation_ms: Some(preparation_ms),
        reused_model: Some(reused),
        input_tokens: count("prompt_tokens").ok_or("RustingStrata did not report input tokens")?,
        cached_input_tokens: usage["prompt_tokens_details"]["cached_tokens"].as_u64().or_else(|| timing["cache_n"].as_u64()),
        output_tokens,
        prefill_ms: timing["prompt_ms"].as_f64(),
        generation_ms: timing["predicted_ms"].as_f64(),
        prefill_tokens_per_second: timing["prompt_per_second"].as_f64(),
        generation_tokens_per_second: timing["predicted_per_second"].as_f64(),
        memory,
    })
}


#[cfg(test)]
mod auto_profile_tests {
    use super::*;
    #[test]
    fn zero_generation_is_distinct_from_missing_usage() {
        assert!(measured_output_tokens(&json!({"usage":{"completion_tokens":0},"choices":[{"finish_reason":"stop"}]})).unwrap_err().contains("zero tokens"));
        assert!(measured_output_tokens(&json!({"choices":[{"finish_reason":"length"}]})).unwrap_err().contains("did not report completion_tokens"));
        assert_eq!(measured_output_tokens(&json!({"usage":{"completion_tokens":128}})).unwrap(),128);
    }
    #[test]
    fn short_prompts_cannot_establish_lazy_cache_demand() {
        assert!(profile_fill_verified(4096, 3920, 128));
        assert!(profile_fill_verified(32768, 32580, 128));
        assert!(!profile_fill_verified(32768, 256, 128));
        assert!(!profile_fill_verified(4096, 4000, 128));
        assert!(!profile_fill_verified(4096, 3920, 16));
    }
}
