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
    crate::server::models::read_analysis(app, crate::server::ai_settings::RoutingMode::Rustingstrata).await
}

async fn export_benchmarks(State(app): State<Arc<App>>) -> Result<Json<Value>, StatusCode> {
    crate::server::models::export_provider(app, Provider::RustingStrata).await
}

async fn save_analysis(
    State(app): State<Arc<App>>,
    Json(request): Json<crate::server::models::AnalysisRequest>,
) -> StatusCode {
    crate::server::models::write_analysis(app, crate::server::ai_settings::RoutingMode::Rustingstrata, request).await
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
    #[serde(default)]
    load_options: Option<std::collections::BTreeMap<String, Value>>,
}

// RS 1.7.0 model options. Process-only overrides are handled by engine.rs;
// keep arbitrary JSON, environment variables and thinking out of this contract.
fn validate_load_options(options: &mut std::collections::BTreeMap<String, Value>) -> Result<(), String> {
    options.retain(|_, value| !value.is_null());
    for (key, value) in options.iter_mut() {
        let range = match key.as_str() {
            "cache_ram" | "vram_margin" | "chunk" => Some((0, 1 << 20)),
            "mtp" => Some((0, 8)),
            "threads" => Some((1, 1024)),
            "parallel" => Some((1, 255)),
            "auto_unload" => Some((0, 31_536_000)),
            "kv" => {
                if !value.as_str().is_some_and(|s| matches!(s, "f16" | "q8" | "q4" | "q2" | "turbo4" | "turbo4-3" | "turbo4-2" | "turbo3" | "turbo2" | "turbo3-2")) {
                    return Err("Неизвестный формат KV-кэша.".into());
                }
                None
            }
            "kv_host" => {
                let mode = value.as_str().ok_or("Укажи off, all или индекс блока KV-кэша.")?;
                if !matches!(mode, "off" | "all") && mode.parse::<u32>().is_err() {
                    return Err("Укажи off, all или индекс блока KV-кэша.".into());
                }
                None
            }
            "draft_model" => {
                let path = std::path::Path::new(value.as_str().ok_or("Укажи локальный путь к draft-модели.")?);
                if !path.is_absolute() || !(path.is_file() || path.is_dir()) {
                    return Err("Укажи абсолютный путь к существующему файлу или папке draft-модели.".into());
                }
                None
            }
            "device" => {
                let devices = value.as_str().ok_or("Укажи индексы GPU через запятую.")?;
                let indexes = devices.split(',').map(|s| s.trim().parse::<u32>()).collect::<Result<Vec<_>, _>>()
                    .map_err(|_| "Укажи индексы GPU через запятую.")?;
                if indexes.is_empty() || indexes.len() > 32 || indexes.iter().collect::<std::collections::BTreeSet<_>>().len() != indexes.len() {
                    return Err("Индексы GPU должны быть уникальными.".into());
                }
                *value = json!(indexes.iter().map(u32::to_string).collect::<Vec<_>>().join(","));
                None
            }
            _ => return Err(format!("Неизвестный параметр загрузки: {key}")),
        };
        if let Some((min, max)) = range {
            if !value.as_u64().is_some_and(|n| (min..=max).contains(&n)) {
                return Err(format!("{key}: ожидается целое число от {min} до {max}."));
            }
        }
    }
    if options.get("parallel").and_then(Value::as_u64).unwrap_or(1) > 1
        && (options.get("mtp").and_then(Value::as_u64).unwrap_or(0) > 0 || options.contains_key("draft_model")) {
        return Err("MTP и внешняя draft-модель несовместимы с несколькими слотами RS.".into());
    }
    Ok(())
}

async fn save_context(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<ContextSetting>,
) -> Result<StatusCode, HttpError> {
    local_dashboard(&app, &headers)?;
    model_id(&request.model)?;
    let Some(mut options) = request.load_options else {
        return crate::server::models::save_context_preference(app, request.model, request.context_tokens, None).await;
    };
    validate_load_options(&mut options).map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    if request.context_tokens.is_some_and(|tokens| !crate::context::PRESETS.contains(&tokens)) {
        return Err((StatusCode::BAD_REQUEST, "Выбери поддерживаемый размер контекста.".into()));
    }
    let _admission = app.context_admission.lock().await;
    if app.other_scope_busy() || app.task.borrow().busy() {
        return Err((StatusCode::CONFLICT, "Сначала дождись завершения работы Lyra.".into()));
    }
    let store = app.clone();
    let model = request.model;
    let changed_model = model.clone();
    tokio::task::spawn_blocking(move || {
        let known = Provider::RustingStrata.preference_catalog(&store)
            .map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?;
        if !known.contains(&model) {
            return Err((StatusCode::NOT_FOUND, "Модель отсутствует в каталоге.".into()));
        }
        let previous = store.strata_benchmarks.get(&model).map_err(storage_error)?;
        if previous.strata_load_options != options && store.strata_models.pinned() {
            return Err((StatusCode::CONFLICT, "Сначала отключи удержание модели в памяти.".into()));
        }
        store.strata_benchmarks.set_strata_settings(model, request.context_tokens, options).map_err(storage_error)
    }).await.map_err(storage_error)??;
    app.task.send_modify(|snapshot| {
        snapshot.record_model_action(changed_model, None);
        snapshot.model_record_changed();
    });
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
    crate::server::benchmark_runner::start_ordered_benchmark_batch(app, models, None, quick).await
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
    crate::server::benchmark_runner::start_ordered_benchmark_batch(app, vec![request.model], None, request.quick).await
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
        let identity = store.strata_models.profile_identity(&store, &worker, &key, &gpus);
        if let Ok((identity, weights)) = identity {
            let mut profile = ProviderProfile { identity, protocol: Some("hybrid_v1".into()), points: Vec::new(), stopped_reason: None };
            let mut search = benchmark::ProfileSearch::new(4096);
            let mut initialized = false;
            loop {
                if store.task.borrow().benchmark_stop_requested() {
                    profile.stopped_reason = Some("Прогон остановлен пользователем.".into()); break;
                }
                let Some(tokens) = search.next() else { break; };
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
                let point = store.strata_models.prepare(&store, &worker, &key, tokens)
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
                            search.set_remaining_ceiling(maximum, tokens);
                        }
                        let mut point = point;
                        let same_identity = store.strata_models.profile_identity(&store, &worker, &key, &benchmark::gpu_snapshot())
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
                        search.record(tokens, valid);
                        if !valid { profile.stopped_reason = Some(reason); }
                    }
                    Err(error) => { search.record(tokens, false); profile.stopped_reason = Some(format!("{tokens} tokens: {error}")); }
                }
            }
            // Match Ollama: an interrupted/failed run without any points
            // must not erase the previously measured profile.
            if profile.points.is_empty() {
                if store.task.borrow().benchmark_stop_requested() { return Ok(None); }
                return Err(profile.stopped_reason.unwrap_or_else(|| "No context measurements completed".into()));
            }
            profile.points.sort_by_key(|point| point.sample.context_tokens);
            store.task.send_modify(|state| state.set_benchmark_stage(Stage::Saving));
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
        let reused = store.strata_models.prepare(&store, &worker, &key, tokens)?;
        let sample = measure_performance(&worker, model_id(&key).map_err(|(_, error)| error)?,
            tokens, sampler, started.elapsed().as_millis() as u64, reused, None)?.sample;
        store.strata_benchmarks.save_provider_performance(key, sample).map_err(|error| error.to_string())?;
        Ok::<_, String>(Some((tokens, context_source)))
    }).await.map_err(|error| error.to_string())??;
    let Some((context_tokens, context_source)) = prepared else { return Ok(()); };
    app.task.send_modify(Snapshot::model_record_changed);
    if quick { return Ok(()); }
    benchmark_v5::run_native_long_context(app, model, context_tokens, context_source).await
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

#[cfg(test)]
mod load_settings_tests {
    use super::*;
    #[test]
    fn validates_rs_170_options() {
        let mut options = std::collections::BTreeMap::from([
            ("kv".into(), json!("q8")), ("parallel".into(), json!(2)),
            ("device".into(), json!("0, 1")), ("auto_unload".into(), json!(0)),
            ("cache_ram".into(), Value::Null),
        ]);
        validate_load_options(&mut options).unwrap();
        assert_eq!(options["device"], "0,1");
        assert!(!options.contains_key("cache_ram"));
        options.insert("mtp".into(), json!(2));
        assert!(validate_load_options(&mut options).is_err());
        options.remove("mtp");
        options.insert("threads".into(), json!(8));
        options.insert("kv_host".into(), json!("all"));
        validate_load_options(&mut options).unwrap();
        options.insert("threads".into(), json!(1025));
        assert!(validate_load_options(&mut options).is_err());
        options.insert("threads".into(), json!(8));
        options.insert("kv_host".into(), json!("invalid"));
        assert!(validate_load_options(&mut options).is_err());
        options.insert("kv_host".into(), json!("off"));
        options.insert("draft_model".into(), json!("relative.gguf"));
        assert!(validate_load_options(&mut options).is_err());
        options.remove("draft_model");
        options.insert("thinking".into(), json!(false));
        assert!(validate_load_options(&mut options).is_err());
    }
}
