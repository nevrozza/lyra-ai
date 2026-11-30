use std::{
    collections::BTreeSet,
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
        self, AgentTrial, CodeModeBenchmark, GpuSampler, ProviderPerformance, ProviderPoint, ProviderProfile, Stage, long_context,
        tasks,
    },
    run::Snapshot,
    server::{
        pi,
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
    tokio::task::spawn_blocking(move || app.strata_benchmarks.benchmark_export())
        .await.ok().and_then(Result::ok).map(Json).ok_or(StatusCode::INTERNAL_SERVER_ERROR)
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
    let request = BatchRequest { models, quick };
    if request.models.is_empty() || request.models.iter().collect::<BTreeSet<_>>().len() != request.models.len() {
        return Err((StatusCode::BAD_REQUEST, "Выбери разные модели RustingStrata.".into()));
    }
    for model in &request.models { model_id(model)?; }
    let admission = app.context_admission.lock().await;
    if app.task.borrow().busy() || app.strata_models.pinned() { return Err((StatusCode::CONFLICT, "Lyra занята или модель RustingStrata закреплена.".into())); }
    let store = app.clone();
    let names = request.models.clone();
    let (provider, windows) = tokio::task::spawn_blocking(move || {
        let engine = Provider::RustingStrata;
        let installed = engine.catalog(&store).map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?;
        if names.iter().any(|model| !installed.contains(model)) {
            return Err((StatusCode::NOT_FOUND, "Не все модели установлены.".into()));
        }
        let windows = names.iter().map(|model| engine.managed_context(&store, model, None))
            .collect::<Result<Vec<_>, _>>().map_err(|error| (StatusCode::BAD_REQUEST, error))?;
        let provider = engine.pi(Some(&store)).map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?;
        Ok::<_, HttpError>((provider, windows))
    }).await.map_err(storage_error)??;
    if !app.task.send_if_modified(|snapshot| snapshot.begin_benchmark_batch(request.models.clone())) {
        return Err((StatusCode::CONFLICT, "Lyra занята.".into()));
    }
    drop(admission);
    tokio::spawn(async move {
        for (model, tokens) in request.models.into_iter().zip(windows) {
            let result = run(&app, &provider, &model, request.quick, tokens).await;
            // The next model is admitted only after the previous run has returned.
            // On any failure, stop the batch instead of assuming runner state is safe.
            let safe = result.is_ok();
            app.metrics.lock().await.invalidate();
            let mut next = false;
            app.task.send_modify(|state| { next = state.advance_benchmark_batch(result, safe); });
            if !next { break; }
        }
    });
    Ok(StatusCode::ACCEPTED)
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
    let admission = app.context_admission.lock().await;
    if app.task.borrow().busy() || app.strata_models.pinned() {
        return Err((StatusCode::CONFLICT, "Lyra занята или модель RustingStrata закреплена.".into()));
    }
    let store = app.clone();
    let model = request.model.clone();
    let (provider, context_tokens) = tokio::task::spawn_blocking(move || {
        let engine = Provider::RustingStrata;
        let models = engine
            .catalog(&store)
            .map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?;
        if !models.contains(&model) {
            return Err((
                StatusCode::NOT_FOUND,
                "Модель отсутствует в каталоге RustingStrata.".into(),
            ));
        }
        let provider = engine.pi(Some(&store)).map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?;
        let context_tokens = engine.managed_context(&store, &model, None).map_err(|error| (StatusCode::BAD_REQUEST, error))?;
        Ok::<_, HttpError>((provider, context_tokens))
    })
    .await
    .map_err(storage_error)??;
    if !app
        .task
        .send_if_modified(|state| state.begin_benchmark_profile(request.model.clone()))
    {
        return Err((StatusCode::CONFLICT, "Lyra занята.".into()));
    }
    drop(admission);
    tokio::spawn(async move {
        let result = run(&app, &provider, &request.model, request.quick, context_tokens).await;
        app.metrics.lock().await.invalidate();
        app.task.send_modify(|state| state.finish_benchmark(result));
    });
    Ok(StatusCode::ACCEPTED)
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

async fn run(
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
        if crate::ollama::running_models().is_some_and(|models| !models.is_empty()) {
            return Err("Unload Ollama runners before cold RustingStrata profiling".into());
        }
        let worker = store.strata_models.empty_for_profile(&store)?;
        let gpus = benchmark::gpu_snapshot();
        let identity = store.strata_models.profile_identity(&worker, &key, &gpus);
        if let Ok((identity, weights)) = identity {
            // Quick means a fresh short request and Pi check. Reuse an existing
            // compatible measured profile when it still has a fitting window.
            // Full remains the explicit way to remeasure/extend the profile.
            let budget = gpus.first().and_then(|gpu| gpu.vram.as_ref())
                .map(|vram| crate::context::gpu_budget(vram.total.saturating_sub(vram.used), 1)).unwrap_or(0);
            let reuse_profile = quick && store.strata_benchmarks.get(&key).ok()
                .and_then(|record| record.provider_profile)
                .is_some_and(|profile| profile.identity == identity && profile.fit(budget).is_some());
            if !reuse_profile {
            let mut profile = ProviderProfile { identity, points: Vec::new(), stopped_reason: None };
            let mut windows = vec![4096u32].into_iter();
            let mut lower = None::<u32>;
            let mut upper = None::<u32>;
            let mut initialized = false;
            loop {
                if store.task.borrow().benchmark_stop_requested() {
                    profile.stopped_reason = Some("Прогон остановлен пользователем.".into()); break;
                }
                let tokens = match (lower, upper) {
                    (Some(low), Some(high)) if !quick && high.saturating_sub(low) > 2048 => {
                        let mid = (low + (high-low)/2) / 1024 * 1024;
                        if mid <= low || mid >= high { break; } mid
                    }
                    (_, Some(_)) => break,
                    (_, None) => match windows.next() { Some(tokens) => tokens, None => break },
                };
                // Don't start a large prompt that previous real prefill rates
                // indicate is likely to exceed the selected benchmark budget.
                // This is a time limit, never a claim about VRAM capacity.
                let prefill_limit = if quick { 180.0 } else { 1500.0 };
                if profile.estimated_prefill_seconds(tokens).is_some_and(|seconds| seconds > prefill_limit) {
                    profile.stopped_reason = Some(format!("Окно {tokens} не измерено: ожидаемое время prefill превышает {prefill_limit:.0} с. {}",
                        if quick { "Для дальнейшего профилирования запусти полный бенчмарк." } else { "Остались только фактически подтверждённые окна." }));
                    break;
                }
                let worker = store.strata_models.empty_for_profile(&store)?;
                let sampler = GpuSampler::start();
                let started = Instant::now();
                let point = store.strata_models.prepare(&worker, &key, tokens)
                    .and_then(|reused| measure_performance(&worker, model_id(&key).map_err(|(_,error)| error)?,
                        tokens, sampler, started.elapsed().as_millis() as u64, reused, (!reused).then_some(weights)));
                match point {
                    Ok(point) => {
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
                        }
                        let failure = match point.verified_gpu_bytes.zip(point.available_gpu_bytes) {
                            Some((bytes, available)) if bytes > crate::context::gpu_budget(available, 1) =>
                                Some(format!("Окно {tokens}: VRAM {bytes} Б превышает бюджет {} Б", crate::context::gpu_budget(available, 1))),
                            None => Some(format!("Окно {tokens}: холодный замер VRAM, заполнение контекста или GPU-раннер не подтверждены")),
                            _ if point.sample.output_tokens < 64 || !point.sample.generation_tokens_per_second.is_some_and(|rate| rate.is_finite() && rate > 0.0) =>
                                Some(format!("Окно {tokens}: недостаточно токенов для подтверждения генерации")),
                            _ => None,
                        };
                        profile.points.push(point);
                        if !same_identity {
                            profile.stopped_reason = Some("Profile identity changed during benchmark".into()); break;
                        }
                        if let Some(reason) = failure {
                            upper = Some(tokens); profile.stopped_reason = Some(reason);
                        } else { lower = Some(tokens); }
                    }
                    // A request failure/timeout is not a measured VRAM boundary;
                    // avoid repeatedly submitting similarly expensive requests.
                    Err(error) => { profile.stopped_reason = Some(format!("{tokens} tokens: {error}")); break; }
                }
            }
            profile.points.sort_by_key(|point| point.sample.context_tokens);
            store.strata_benchmarks.save_provider_profile(key.clone(), profile).map_err(|error| error.to_string())?;
            store.task.send_modify(Snapshot::model_record_changed);
            }
        } else if manual_context.is_none() {
            return Err(identity.err().unwrap_or_else(|| "Cannot establish profile identity".into()));
        }
        if store.task.borrow().benchmark_stop_requested() { return Ok(None); }
        // Free the measured runner before selecting against the actual free budget.
        let worker = store.strata_models.empty_for_profile(&store)?;
        let (tokens, context_source) = match manual_context {
            Some(tokens) => (tokens, "manual"),
            None => {
                let choice = store.strata_models.auto_context(&store, &key, &benchmark::gpu_snapshot());
                (choice.tokens.ok_or(choice.reason)?, choice.source)
            }
        };
        let sampler = GpuSampler::start();
        let started = Instant::now();
        let reused = store.strata_models.prepare(&worker, &key, tokens)?;
        let sample = measure_performance(&worker, model_id(&key).map_err(|(_, error)| error)?,
            tokens, sampler, started.elapsed().as_millis() as u64, reused, None)?.sample;
        store.strata_benchmarks.save_provider_performance(key, sample).map_err(|error| error.to_string())?;
        Ok::<_, String>(Some((worker, tokens, context_source)))
    }).await.map_err(|error| error.to_string())??;
    let Some((provider, context_tokens, context_source)) = prepared else { return Ok(()); };
    let provider = &provider;
    app.task.send_modify(Snapshot::model_record_changed);
    if !app
        .task
        .send_if_modified(Snapshot::begin_benchmark_pi_stage)
    {
        return Ok(());
    }
    let record = app.strata_benchmarks.get(model).map_err(|error| error.to_string())?;
    let timeout_secs = pi::provider_check_timeout(record.provider_performance.as_ref());
    let think = record.think;
    let pi = pi::check_on_provider(model, Some(context_tokens), think.as_ref(), Some(provider), timeout_secs).await;
    let passed = matches!(pi, Ok(true));
    let store = app.clone();
    let key = model.to_owned();
    tokio::task::spawn_blocking(move || store.strata_benchmarks.save_pi_check(key, pi))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    app.task.send_modify(Snapshot::model_record_changed);
    if !quick && passed && !app.task.borrow().benchmark_stop_requested() {
        let report = full_suite(app, provider, model, context_tokens, context_source, think.as_ref()).await;
        let store = app.clone();
        let key = model.to_owned();
        app.task
            .send_modify(|state| state.set_benchmark_stage(Stage::Saving));
        tokio::task::spawn_blocking(move || {
            store
                .strata_benchmarks
                .save_code_mode_benchmark(key, report)
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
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
            "model": model, "stream": false, "max_tokens": limit, "temperature": 0.0,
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

fn profile_fill_verified(window: u32, input: u64, output: u64) -> bool {
    input.saturating_mul(100) >= u64::from(window) * 95
        && input.saturating_add(output) <= u64::from(window) && output >= 64
}

fn profile_prompt(provider: &PiProvider, window: u32, task: &str) -> Result<String, String> {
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
    let make = |rows: usize| {
        let mut prompt = String::from("The following synthetic records are context for a memory benchmark. Ignore their values.\n");
        use std::fmt::Write;
        for index in 0..rows { let _ = writeln!(prompt, "Record {index}: amber copper river stone meadow archive"); }
        prompt.push_str(task);
        prompt
    };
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
    let short_prompt = "Output the integers from 1 to 200, separated by a space. Do not add an explanation.";
    // RustingStrata can allocate KV lazily. A tiny prompt in a large
    // configured window does not establish that window's memory demand.
    let filled = if weights.is_some() { Some(profile_prompt(provider, context_tokens, short_prompt)?) } else { None };
    let response = completion(provider, model, filled.as_deref().unwrap_or(short_prompt), 128,
        if filled.is_some() { 1800 } else { 180 })?;
    let (timing, usage) = (&response["timings"], &response["usage"]);
    let count = |key: &str| usage[key].as_u64().filter(|count| *count > 0);
    let observed = provider.observed_context();
    if observed != Some(u64::from(context_tokens)) {
        return Err(format!(
            "RustingStrata reported context {observed:?}, expected {context_tokens}"
        ));
    }
    let input_tokens = count("prompt_tokens").ok_or("RustingStrata did not report input tokens")?;
    let output_tokens = count("completion_tokens").ok_or("RustingStrata did not generate tokens")?;
    let stats = provider.strata_stats()?;
    let filled_window = profile_fill_verified(context_tokens, input_tokens, output_tokens)
        && stats.resident() == Some(model) && stats.slots <= 1
        && matches!(stats.backend.as_str(), "cuda" | "vulkan");
    let (memory, verified_gpu_bytes, resident_gpu_bytes, available_gpu_bytes) =
        sampler.finish_provider(weights.filter(|_| filled_window));
    let sample = ProviderPerformance {
        measured_at_unix: now(),
        context_tokens,
        elapsed_ms: started.elapsed().as_millis() as u64,
        preparation_ms: Some(preparation_ms),
        reused_model: Some(reused),
        input_tokens,
        cached_input_tokens: usage["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .or_else(|| timing["cache_n"].as_u64()),
        output_tokens,
        prefill_ms: timing["prompt_ms"].as_f64(),
        generation_ms: timing["predicted_ms"].as_f64(),
        prefill_tokens_per_second: timing["prompt_per_second"].as_f64(),
        generation_tokens_per_second: timing["predicted_per_second"].as_f64(),
        memory,
    };
    Ok(ProviderPoint { sample, verified_gpu_bytes, resident_gpu_bytes, available_gpu_bytes })
}

async fn full_suite(app: &Arc<App>, provider: &PiProvider, model: &str, context_tokens: u32, context_source: &str, think: Option<&crate::ollama::Think>) -> CodeModeBenchmark {
    use tasks::{LONG_FILL_LEVELS, REPEATS, SCENARIOS, Scenario};
    let expected_pairs = SCENARIOS.len() * REPEATS;
    let total = expected_pairs * 2 + REPEATS + LONG_FILL_LEVELS.len();
    let mut report = CodeModeBenchmark {
        measured_at_unix: now(),
        scenario: tasks::SUITE.into(),
        context_tokens,
        context_source: Some(context_source.into()),
        off: None,
        on: None,
        stopped_reason: None,
        recommendation: None,
        expected_pairs,
        trials: Vec::new(),
        model_digest: None,
        ollama_version: None,
        scenario_recommendations: Default::default(),
        long_context: None,
        long_context_skip_reason: None,
        long_context_profile: Vec::new(),
        review_samples: Vec::new(),
        environment: Some(
            json!({ "provider": provider.id, "cold_isolation": false, "thinking": think, "fixtures": tasks::environment(None) }),
        ),
    };
    let mut completed = 0;
    'suite: for repeat in 1..=REPEATS {
        for (index, scenario) in SCENARIOS.into_iter().enumerate() {
            let seed = tasks::seed(repeat, index);
            let mut trial = AgentTrial {
                scenario: scenario.id().into(),
                repeat,
                seed,
                off: None,
                on: None,
            };
            let order = if (repeat + index) % 2 == 0 {
                [true, false]
            } else {
                [false, true]
            };
            for enabled in order {
                if app.task.borrow().benchmark_stop_requested() {
                    if trial.on.is_some() || trial.off.is_some() {
                        report.trials.push(trial);
                    }
                    break 'suite;
                }
                let stage = if enabled {
                    Stage::CodeModeOn
                } else {
                    Stage::CodeModeOff
                };
                app.task.send_modify(|state| {
                    state.set_benchmark_trial(stage, completed + 1, total, scenario.id())
                });
                let sample = pi::compare_on_provider(
                    model,
                    context_tokens,
                    enabled,
                    seed,
                    scenario,
                    think,
                    Some(provider),
                )
                .await;
                if enabled {
                    trial.on = Some(sample);
                } else {
                    trial.off = Some(sample);
                }
                completed += 1;
            }
            report.trials.push(trial);
        }
    }
    for repeat in 1..=REPEATS {
        if app.task.borrow().benchmark_stop_requested() {
            break;
        }
        app.task.send_modify(|state| {
            state.set_benchmark_trial(Stage::CodeModeOff, completed + 1, total, "review")
        });
        report.review_samples.push(
            pi::compare_on_provider(
                model,
                context_tokens,
                false,
                tasks::seed(repeat, 6),
                Scenario::Review,
                think,
                Some(provider),
            )
            .await,
        );
        completed += 1;
    }
    let mut previous = None;
    for percent in LONG_FILL_LEVELS {
        if app.task.borrow().benchmark_stop_requested() {
            break;
        }
        app.task.send_modify(|state| {
            state.set_benchmark_trial(
                Stage::LongContext,
                completed + 1,
                total,
                &format!("long_context_{percent}"),
            )
        });
        let target = u64::from(context_tokens) * u64::from(percent) / 100;
        let mut rows = long_context::initial_rows(target, previous);
        for attempt in 1..=long_context::MAX_ATTEMPTS {
            let worker = provider.clone();
            let model = model_id(model)
                .expect("validated benchmark model")
                .to_owned();
            let point = tokio::task::spawn_blocking(move || {
                let mut point = long_context::Point::new(context_tokens, percent, rows, attempt);
                let fixture = tasks::Fixture::long(tasks::seed(1, 5), rows);
                let started = Instant::now();
                let result = completion(
                    &worker,
                    &model,
                    &fixture.prompt,
                    point.output_limit,
                    point.timeout_seconds,
                );
                point.elapsed_ms = started.elapsed().as_millis() as u64;
                point.observed_context = worker.observed_context();
                point.apply_openai_result(&fixture, result);
                point
            })
            .await;
            let point = match point {
                Ok(point) => point,
                Err(error) => {
                    report.long_context_skip_reason = Some(error.to_string());
                    break;
                }
            };
            if let Some(input) = point.input_tokens.filter(|count| *count > 0)
                && point.observed_context == Some(u64::from(context_tokens))
            {
                previous = Some((rows, input));
                let next = long_context::scale_rows(rows, input, target);
                if !point.fill_verified
                    && next != rows
                    && attempt < long_context::MAX_ATTEMPTS
                    && !app.task.borrow().benchmark_stop_requested()
                {
                    rows = next;
                    continue;
                }
            }
            report.long_context_profile.push(point);
            completed += 1;
            break;
        }
    }
    if app.task.borrow().benchmark_stop_requested() {
        report.stopped_reason = Some("Stopped by user".into());
    }
    report.aggregate();
    report.recommendation = report.recommend();
    report.scenario_recommendations = report.recommend_scenarios();
    report
}

#[cfg(test)]
mod auto_profile_tests {
    use super::*;
    #[test]
    fn short_prompts_cannot_establish_lazy_cache_demand() {
        assert!(profile_fill_verified(4096, 3920, 128));
        assert!(profile_fill_verified(32768, 32580, 128));
        assert!(!profile_fill_verified(32768, 256, 128));
        assert!(!profile_fill_verified(4096, 4000, 128));
        assert!(!profile_fill_verified(4096, 3920, 16));
    }
}
