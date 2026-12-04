//! Fixed-context cross-engine measurement, independent of adaptive Auto.
use std::{io::{BufRead, BufReader}, sync::Arc, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use serde_json::{Value, json};
use super::{App, models, pi, providers::{ModelRef, PiProvider, Provider}};
use crate::{benchmark::{self, AgentTrial, CodeModeBenchmark, CodeModeSample, GpuSampler, Stage, long_context, tasks::{self, Scenario}}, ollama};

const CONTEXT: u32 = 4096;
const REPEATS: usize = 3;
const PROTOCOL: &str = "benchmark_v5_fixed_4k";

pub(super) async fn run(app: &Arc<App>, model: &str, order: &[String], index: usize, quick: bool) -> Result<(), String> {
    let provider = ModelRef::parse(model)?.provider;
    let mut report = json!({
        "protocol":PROTOCOL,"context_tokens":CONTEXT,"expected_repeats":REPEATS,
        "queue_order":order,"queue_index":index + 1,"quick":quick,
        "measured_at_unix":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
        "seed":benchmark::SEED,"temperature":0.0,"output_limit":benchmark::TOKEN_LIMIT,
        "thinking_requested":false,"cold_prompt":prompt(false),"warm_prompt":prompt(true),
        "status":"running","samples":[],"summary":null,"error":null,
        "scope":"fixed context, explicit load before first generation, fresh second prompt; OS filesystem cache not flushed"
    });
    save(app, model, &report)?;
    for repeat in 1..=REPEATS {
        if app.task.borrow().benchmark_stop_requested() { break; }
        if let Err(error) = super::benchmark_runner::isolate_benchmark(app, Vec::new()).await {
            report["status"] = json!("partial");
            report["error"] = json!(error);
            save(app, model, &report)?;
            return Err(error);
        }
        app.task.send_modify(|state| state.set_benchmark_stage(Stage::LoadingAndPrefill));
        let store = app.clone();
        let name = model.to_owned();
        let sample = tokio::task::spawn_blocking(move || measure(&store, &name, provider, repeat))
            .await.map_err(|error| error.to_string()).and_then(|result| result);
        match sample {
            Ok(value) => {
                let same_identity = report["samples"].as_array().expect("samples").first()
                    .is_none_or(|first| first["identity"] == value["identity"]);
                if same_identity {
                    report["samples"].as_array_mut().expect("samples").push(value);
                    let summary = summarize(report["samples"].as_array().expect("samples"));
                    report["summary"] = summary;
                } else {
                    report["status"] = json!("partial");
                    report["error"] = json!("Model or engine identity changed during fixed comparison");
                }
            }
            Err(error) => { report["error"] = json!(error); report["status"] = json!("partial"); }
        }
        save(app, model, &report)?;
        if let Err(error) = super::benchmark_runner::isolate_benchmark(app, vec![model.to_owned()]).await {
            report["status"] = json!("partial");
            let original = report["error"].as_str().map(|message| format!("{message}; ")).unwrap_or_default();
            report["error"] = json!(format!("{original}Cannot verify cleanup: {error}"));
            save(app, model, &report)?;
            return Err(error);
        }
        if report["status"] == "partial" { break; }
    }
    report["status"] = json!(if app.task.borrow().benchmark_stop_requested() { "stopped" }
        else if report["samples"].as_array().expect("samples").len() == REPEATS { "complete" }
        else { "partial" });
    save(app, model, &report)?;
    // Fixed-window failure does not invalidate the independent adaptive profile.
    Ok(())
}

fn save(app: &App, model: &str, report: &Value) -> Result<(), String> {
    models::model_store(app, model)?.save_fixed_comparison(model.into(), report.clone()).map_err(|error| error.to_string())?;
    app.task.send_modify(crate::run::Snapshot::model_record_changed);
    Ok(())
}

fn prompt(warm: bool) -> String {
    format!("{}\n{}", if warm { "Exercise B." } else { "Exercise A." }, benchmark::PROMPT)
}
fn elapsed(started: Instant) -> f64 { started.elapsed().as_secs_f64() * 1000.0 }

fn measure(app: &App, model: &str, engine: Provider, repeat: usize) -> Result<Value, String> {
    let provider = engine.pi(Some(app))?;
    let reference = ModelRef::parse(model)?;
    // Alias creation and RS process restart are outside the model-load timer.
    let backend = reference.backend_id(Some(CONTEXT))?;
    let baseline = benchmark::gpu_snapshot();
    let identity = if engine == Provider::Ollama {
        let digest = ollama::model_catalog_details().and_then(|mut entries| entries.remove(model));
        json!({"provider":"ollama","version":ollama::server_version(),"catalog_identity":digest,
            "weights":super::rustingstrata::ollama_comparison_weights(model)})
    } else {
        json!({"provider":"rustingstrata","profile_identity":app.strata_models.profile_identity(&provider, model, &baseline).ok(),
            "weights":app.strata_models.comparison_weights(model)})
    };
    let sampler = GpuSampler::start();
    let started = Instant::now();
    engine.load_cold(app, &provider, model, &backend, CONTEXT)?;
    let load_ms = elapsed(started);
    let loaded = benchmark::gpu_snapshot();
    let resident_gpu = physical_delta(&baseline, &loaded);
    let cold = generate(&provider, engine, &backend, false)?;
    let warm = generate(&provider, engine, &backend, true)?;
    engine.verify_context(&provider, &backend, CONTEXT)?;
    let cold_ttft_ms = cold["ttft_ms"].as_f64().map(|value| load_ms + value);
    let memory = sampler.finish_comparison();
    Ok(json!({"repeat":repeat,"load_ready_ms":load_ms,"cold_pipeline_ttft_ms":cold_ttft_ms,
        "warm_ttft_ms":warm["ttft_ms"],"cold":cold,"warm":warm,"identity":identity,
        "resident_gpu_delta_bytes":resident_gpu,"memory":memory,"gpu_baseline":baseline,"gpu_after_load":loaded}))
}

fn physical_delta(before: &[crate::telemetry::Gpu], after: &[crate::telemetry::Gpu]) -> Option<u64> {
    if before.is_empty() || before.len() != after.len() { return None; }
    before.iter().try_fold(0u64, |sum, gpu| {
        let current = after.iter().find(|other| other.uuid == gpu.uuid)?;
        let initial = gpu.vram.as_ref()?;
        let current = current.vram.as_ref()?;
        if initial.total != current.total { return None; }
        Some(sum.saturating_add(current.used.saturating_sub(initial.used)))
    })
}

#[derive(Default)]
struct Stream {
    first: Option<f64>, first_visible: Option<f64>, last: Option<f64>,
    reasoning_seen: bool, done: bool, input_tokens: Option<u64>,
    output_tokens: Option<u64>, cached_tokens: Option<u64>, native: Value,
    finish_reason: Option<String>,
}
impl Stream {
    fn observe(&mut self, data: &Value, engine: Provider, at: f64) -> Result<(), String> {
        if !data["error"].is_null() { return Err(format!("Benchmark stream: {}", data["error"])); }
        let (visible, thinking) = if engine == Provider::Ollama {
            if let Some(reason) = data["done_reason"].as_str() { self.finish_reason = Some(reason.to_owned()); }
            if data["done"] == true {
                self.done = true;
                self.input_tokens = data["prompt_eval_count"].as_u64();
                self.output_tokens = data["eval_count"].as_u64();
                self.cached_tokens = data["prompt_eval_cached_count"].as_u64();
                self.native = json!({"load_duration_ns":data["load_duration"],"prompt_eval_duration_ns":data["prompt_eval_duration"],"eval_duration_ns":data["eval_duration"],"total_duration_ns":data["total_duration"]});
            }
            (&data["message"]["content"], &data["message"]["thinking"])
        } else {
            if let Some(reason) = data["choices"][0]["finish_reason"].as_str() { self.finish_reason = Some(reason.to_owned()); }
            let usage = &data["usage"];
            if let Some(count) = usage["prompt_tokens"].as_u64() { self.input_tokens = Some(count); }
            if let Some(count) = usage["completion_tokens"].as_u64() { self.output_tokens = Some(count); }
            if let Some(count) = usage["prompt_tokens_details"]["cached_tokens"].as_u64().or_else(|| data["timings"]["cache_n"].as_u64()) { self.cached_tokens = Some(count); }
            if !data["timings"].is_null() { self.native = data["timings"].clone(); }
            let delta = &data["choices"][0]["delta"];
            let thinking = if delta["reasoning_content"].is_null() { &delta["reasoning"] } else { &delta["reasoning_content"] };
            (&delta["content"], thinking)
        };
        let has_visible = visible.as_str().is_some_and(|text| !text.is_empty());
        let has_thinking = thinking.as_str().is_some_and(|text| !text.is_empty());
        if has_visible || has_thinking {
            self.first.get_or_insert(at);
            self.last = Some(at);
            self.reasoning_seen |= has_thinking;
            if has_visible { self.first_visible.get_or_insert(at); }
        }
        Ok(())
    }

    fn result(self, elapsed_ms: f64, engine: Provider) -> Result<Value, String> {
        if !self.done || self.first.is_none() {
            return Err(format!("{}: terminal marker={}, finish_reason={}, output_tokens={:?}",
                if self.done { "No generated token" } else { "Incomplete stream" }, self.done,
                self.finish_reason.as_deref().unwrap_or("unknown"), self.output_tokens));
        }
        let decode_rate = self.output_tokens.zip(self.first.zip(self.last)).and_then(|(count,(first,last))|
            (count > 1 && last > first && !self.reasoning_seen).then(|| (count-1) as f64 * 1000.0 / (last-first)));
        let (prefill_ms, decode_ms) = if engine == Provider::Ollama {
            (self.native["prompt_eval_duration_ns"].as_f64().map(|x|x/1e6), self.native["eval_duration_ns"].as_f64().map(|x|x/1e6))
        } else { (self.native["prompt_ms"].as_f64(), self.native["predicted_ms"].as_f64()) };
        let prefill_rate = self.input_tokens.zip(self.cached_tokens).zip(prefill_ms)
            .and_then(|((total,cached),ms)| (total > cached && ms > 0.0).then(|| (total-cached) as f64*1000.0/ms));
        let native_decode_rate = self.output_tokens.zip(decode_ms).and_then(|(count,ms)|
            (count > 0 && ms > 0.0).then(|| count as f64*1000.0/ms));
        Ok(json!({"ttft_ms":self.first,"first_visible_ms":self.first_visible,"elapsed_ms":elapsed_ms,
            "input_tokens":self.input_tokens,"cached_tokens":self.cached_tokens,"output_tokens":self.output_tokens,"finish_reason":self.finish_reason,
            "observed_decode_tokens_per_second":decode_rate,"native_prefill_tokens_per_second":prefill_rate,
            "native_decode_tokens_per_second":native_decode_rate,"reasoning_seen":self.reasoning_seen,"native_timings":self.native}))
    }
}

fn generate(provider: &PiProvider, engine: Provider, backend: &str, warm: bool) -> Result<Value, String> {
    let messages = json!([{"role":"user","content":prompt(warm)}]);
    let started = Instant::now();
    let response = if engine == Provider::Ollama {
        ollama::agent(Duration::from_secs(300)).post("http://127.0.0.1:11434/api/chat")
            .send_json(json!({"model":backend,"messages":messages,"stream":true,"think":false,"keep_alive":"5m",
                "options":{"num_ctx":CONTEXT,"num_predict":benchmark::TOKEN_LIMIT,"seed":benchmark::SEED,"temperature":0.0}}))
    } else {
        provider.request("POST",&format!("{}/chat/completions",provider.base_url),Duration::from_secs(300))
            .send_json(json!({"model":backend,"messages":messages,"stream":true,"stream_options":{"include_usage":true},
                "max_tokens":benchmark::TOKEN_LIMIT,"seed":benchmark::SEED,"temperature":0.0,
                "chat_template_kwargs":{"enable_thinking":false},"cache_prompt":false}))
    }.map_err(|error| format!("Fixed comparison request failed: {error}"))?;
    let mut stream = Stream::default();
    for line in BufReader::new(response.into_reader()).lines() {
        let line = line.map_err(|error| error.to_string())?;
        let data = if engine == Provider::Ollama { line.trim() }
            else if let Some(data) = line.strip_prefix("data:") { data.trim() } else { continue; };
        if data.is_empty() { continue; }
        if data == "[DONE]" { stream.done = true; break; }
        let value: Value = serde_json::from_str(data).map_err(|error| format!("Invalid benchmark stream: {error}"))?;
        if value["model"].as_str().is_some_and(|name| if engine == Provider::Ollama { !ollama::same_model(name, backend) } else { name != backend }) {
            return Err("Benchmark stream returned a different model".into());
        }
        stream.observe(&value, engine, elapsed(started))?;
        if engine == Provider::Ollama && stream.done { break; }
    }
    stream.result(elapsed(started), engine)
}

fn stats(mut values: Vec<f64>) -> Value {
    values.retain(|value| value.is_finite() && *value >= 0.0);
    if values.is_empty() { return Value::Null; }
    values.sort_by(f64::total_cmp);
    let count = values.len();
    let median = if count % 2 == 0 { (values[count/2-1] + values[count/2])/2.0 } else { values[count/2] };
    json!({"samples":count,"mean":values.iter().sum::<f64>()/count as f64,"median":median,"min":values[0],"max":values[count-1]})
}
fn summarize(samples: &[Value]) -> Value {
    let metric = |key: &str| stats(samples.iter().filter_map(|sample| sample[key].as_f64()).collect());
    let warm_metric = |key: &str| stats(samples.iter().filter_map(|sample| sample["warm"][key].as_f64()).collect());
    json!({"load_ready_ms":metric("load_ready_ms"),"cold_pipeline_ttft_ms":metric("cold_pipeline_ttft_ms"),
        "warm_ttft_ms":metric("warm_ttft_ms"),"resident_gpu_delta_bytes":metric("resident_gpu_delta_bytes"),
        "warm_observed_decode_tokens_per_second":warm_metric("observed_decode_tokens_per_second"),
        "warm_native_prefill_tokens_per_second":warm_metric("native_prefill_tokens_per_second"),
        "gpu_peak_delta_bytes":stats(samples.iter().filter_map(|sample|sample["memory"]["gpu_peak_delta_bytes"].as_f64()).collect()),
        "ram_peak_delta_bytes":stats(samples.iter().filter_map(|sample|sample["memory"]["ram_peak_delta_bytes"].as_f64()).collect())})
}

pub(super) fn agent_environment(think: Option<&ollama::Think>) -> Value {
    let mut environment = tasks::environment(think);
    environment["benchmark_protocol"] = json!("agent_v5_fresh_preloaded");
    environment["cold_isolation"] = json!(true);
    environment["load_in_elapsed"] = json!(false);
    environment["long_context_thinking"] = json!(false);
    environment
}

pub(super) fn new_agent_report(tokens: u32, context_source: &str, think: Option<&ollama::Think>,
    model_digest: Option<String>, ollama_version: Option<String>) -> CodeModeBenchmark {
    CodeModeBenchmark {
        measured_at_unix: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
        scenario: tasks::SUITE.into(), context_tokens: tokens, context_source: Some(context_source.into()),
        off: None, on: None, stopped_reason: None, recommendation: None,
        expected_pairs: tasks::SCENARIOS.len()*tasks::REPEATS, trials: Vec::new(),
        model_digest, ollama_version, scenario_recommendations: Default::default(), long_context: None,
        long_context_skip_reason: None, long_context_profile: Vec::new(),
        environment: Some(agent_environment(think)), review_samples: Vec::new(),
    }
}

struct Prepared {
    provider: PiProvider,
    engine: Provider,
    backend: String,
    sampler: GpuSampler,
    load_ms: f64,
}

// Every arm gets an empty engine, a verified resident model with the same
// requested context, and a fresh Pi process. Model load is measured separately;
// the task's elapsed_ms excludes it on both engines.
async fn prepare_trial(app: &Arc<App>, model: &str, tokens: u32) -> Result<Prepared, String> {
    super::benchmark_runner::isolate_benchmark(app, vec![model.to_owned()]).await?;
    if app.task.borrow().benchmark_stop_requested() { return Err("Stopped by user".into()); }
    let store = app.clone();
    let name = model.to_owned();
    tokio::task::spawn_blocking(move || {
        let reference = ModelRef::parse(&name)?;
        let engine = reference.provider;
        let provider = engine.pi(Some(&store))?;
        let backend = reference.backend_id(Some(tokens))?;
        let sampler = GpuSampler::start();
        let started = Instant::now();
        engine.load_cold(&store, &provider, &name, &backend, tokens)?;
        Ok(Prepared {provider, engine, backend, sampler, load_ms:elapsed(started)})
    }).await.map_err(|error|error.to_string())?
}

// The adaptive hardware probe is provider-specific. All subsequent Pi
// checks and agent scenarios share one selected window and one report path.
pub(super) async fn benchmark_context(app: &Arc<App>, model: &str) -> Result<(u32, &'static str), String> {
    super::benchmark_runner::isolate_benchmark(app, vec![model.to_owned()]).await?;
    let engine = ModelRef::parse(model)?.provider;
    let record = engine.store(app).get(model).map_err(|error| error.to_string())?;
    if let Some(saved) = record.context_tokens {
        let store = app.clone();
        let name = model.to_owned();
        let manual = tokio::task::spawn_blocking(move || engine.context_preference(&store, &name, Some(saved)))
            .await.map_err(|error| error.to_string())??;
        if let Some(window) = tasks::solo_window(manual, None) { return Ok(window); }
    }
    let metrics = super::context_policy::fresh_metrics(app).await;
    let store = app.clone();
    let name = model.to_owned();
    let choice = tokio::task::spawn_blocking(move || {
        if engine == Provider::Ollama {
            let estimate = crate::context::estimate_auto(&name).unwrap_or_default();
            super::context_policy::auto_context_estimate(&store, &metrics, &name, &record, &estimate, 1, 1, 0)
        } else {
            store.strata_models.auto_context(&store, &name, &metrics.gpus)
        }
    }).await.map_err(|error| error.to_string())?;
    let (tokens, solo_source) = tasks::solo_window(None, choice.tokens).ok_or_else(|| {
        let detail = engine.store(app).get(model).ok().and_then(|record| {
            if engine == Provider::RustingStrata {
                record.provider_profile.and_then(|profile| profile.stopped_reason)
            } else {
                record.memory_profile.as_ref().and_then(|profile| profile.stopped_reason()).map(str::to_owned)
            }
        });
        match detail {
            Some(reason) => format!("Auto context unavailable: {}; context profiling stopped: {reason}", choice.reason),
            None => format!("Auto context unavailable: {}", choice.reason),
        }
    })?;
    Ok((tokens, if engine == Provider::Ollama { solo_source } else { choice.source }))
}

async fn effective_think(app: &Arc<App>, model: &str) -> Result<Option<ollama::Think>, String> {
    let store = app.clone();
    let name = model.to_owned();
    tokio::task::spawn_blocking(move || {
        let engine = ModelRef::parse(&name)?.provider;
        let record = engine.store(&store).get(&name).map_err(|error| error.to_string())?;
        let provider = engine.pi(Some(&store))?;
        Ok(engine.thinking_capability(&store, &provider, &name).effective(record.think))
    }).await.map_err(|error| error.to_string())?
}

/// Full Compute benchmarks extend hardware measurements with native
/// long-prompt retrieval. Pi compatibility and agent trials are separate
/// client concerns; never write a native result into their evidence fields.
pub(super) async fn run_native_long_context(app: &Arc<App>, model: &str, tokens: u32, source: &str) -> Result<(), String> {
    let mut profile = long_context::Profile {
        protocol: "native_long_context_v1".into(),
        measured_at_unix: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
        context_tokens: tokens,
        context_source: source.into(),
        points: Vec::new(),
        stopped_reason: None,
    };
    let mut previous = None;
    'profile: for (index, percent) in tasks::LONG_FILL_LEVELS.into_iter().enumerate() {
        let target = u64::from(tokens) * u64::from(percent) / 100;
        let mut rows = long_context::initial_rows(target, previous);
        for attempt in 1..=long_context::MAX_ATTEMPTS {
            if app.task.borrow().benchmark_stop_requested() {
                profile.stopped_reason = Some("Stopped by user".into());
                break 'profile;
            }
            app.task.send_modify(|s| s.set_benchmark_trial(Stage::LongContext, index + 1, tasks::LONG_FILL_LEVELS.len(), &format!("long_context_{percent}")));
            let point = match long_context_sample(app, model, tokens, percent, rows, attempt).await {
                Ok(point) => point,
                Err(error) => { profile.stopped_reason = Some(error); break 'profile; }
            };
            if let Some(actual) = point.input_tokens.filter(|&n| n > 0) {
                if point.cold_isolated && point.observed_context == Some(u64::from(tokens)) {
                    previous = Some((rows, actual));
                }
            }
            let next = if point.needs_calibration() {
                long_context::scale_rows(rows, point.input_tokens.unwrap(), target)
            } else { rows };
            if attempt < long_context::MAX_ATTEMPTS && next != rows && !app.task.borrow().benchmark_stop_requested() {
                rows = next;
                continue;
            }
            profile.points.push(point);
            // Preserve a partial result on interruption without replacing an
            // earlier report before the first completed point.
            let mut partial = profile.clone();
            partial.stopped_reason = Some("Benchmark in progress; results may be incomplete".into());
            models::model_store(app, model)?.save_native_long_context(model.into(), partial)
                .map_err(|error| error.to_string())?;
            app.task.send_modify(crate::run::Snapshot::model_record_changed);
            break;
        }
    }
    if app.task.borrow().benchmark_stop_requested() {
        profile.stopped_reason = Some("Stopped by user".into());
    }
    let cleanup = super::benchmark_runner::isolate_benchmark(app, vec![model.to_owned()]).await;
    if let Err(error) = &cleanup {
        profile.stopped_reason = Some(match profile.stopped_reason.take() {
            Some(original) => format!("{original}; cleanup: {error}"),
            None => format!("Cleanup: {error}"),
        });
    }
    let failure = profile.stopped_reason.clone();
    if !profile.points.is_empty() {
        app.task.send_modify(|s| s.set_benchmark_stage(Stage::Saving));
        models::model_store(app, model)?.save_native_long_context(model.into(), profile)
            .map_err(|error| error.to_string())?;
        app.task.send_modify(crate::run::Snapshot::model_record_changed);
    }
    cleanup?;
    if !app.task.borrow().benchmark_stop_requested() {
        if let Some(error) = failure { return Err(error); }
    }
    Ok(())
}

pub(super) async fn run_agent_only(app: &Arc<App>, model: &str, selected: Option<Vec<Scenario>>) -> Result<(), String> {
    let (tokens, source) = benchmark_context(app, model).await?;
    if app.task.borrow().benchmark_stop_requested() { return Ok(()); }
    let think = effective_think(app, model).await?;
    run_agent_report(app, model, tokens, source, think.as_ref(), selected).await
}

async fn run_agent_report(app: &Arc<App>, model: &str, tokens: u32, source: &str, think: Option<&ollama::Think>,
    selected: Option<Vec<Scenario>>) -> Result<(), String> {
    let engine = ModelRef::parse(model)?.provider;
    let store = app.clone();
    let name = model.to_owned();
    let (digest, version, rs_identity) = tokio::task::spawn_blocking(move || {
        if engine == Provider::Ollama {
            let digest = ollama::model_catalog_details().and_then(|mut entries| entries.remove(&name)).and_then(|(_, digest)| digest);
            (digest, ollama::server_version(), None)
        } else {
            let identity = engine.pi(Some(&store)).ok().and_then(|p|
                store.strata_models.profile_identity(&p, &name, &benchmark::gpu_snapshot()).ok().map(|(id,_)|id));
            (None, None, identity)
        }
    }).await.map_err(|error| error.to_string())?;
    let mut report = new_agent_report(tokens, source, think, digest, version);
    if engine == Provider::RustingStrata {
        if let Some(environment) = report.environment.as_mut() { environment["rustingstrata_identity"] = json!(rs_identity); }
    }
    if selected.is_some() {
        let record = engine.store(app).get(model).map_err(|error| error.to_string())?;
        let mut old = record.code_mode_benchmark.ok_or("Run the full V5 benchmark first")?;
        let identity_matches = if engine == Provider::Ollama {
            old.identity_matches(report.model_digest.as_ref(), report.ollama_version.as_ref()) == Some(true)
        } else {
            rs_identity.as_deref().is_some_and(|id| old.environment.as_ref().and_then(|v| v["rustingstrata_identity"].as_str()) == Some(id))
        };
        if !identity_matches || old.scenario != tasks::SUITE || old.context_tokens != tokens
            || old.context_source != report.context_source || old.environment != report.environment {
            return Err("Benchmark configuration changed: run the full V5 benchmark first".into());
        }
        old.measured_at_unix = report.measured_at_unix;
        old.stopped_reason = None;
        report = old;
    }
    run_agent_suite(app, model, tokens, think, selected, report).await
}

async fn agent_sample(app: &Arc<App>, model: &str, tokens: u32, enabled: bool, seed: u64,
    scenario: Scenario, think: Option<&ollama::Think>) -> Result<CodeModeSample, String> {
    let prepared = prepare_trial(app, model, tokens).await?;
    let mut sample = pi::compare_on_provider(model,tokens,enabled,seed,scenario,think,&prepared.provider).await;
    sample.memory = tokio::task::spawn_blocking(move || prepared.sampler.finish_agent()).await.ok();
    Ok(sample)
}

fn checkpoint(app: &App, model: &str, report: &CodeModeBenchmark, running: bool) -> Result<(), String> {
    let mut saved = report.clone();
    if running && saved.stopped_reason.is_none() {
        saved.stopped_reason = Some("Benchmark in progress; results may be incomplete".into());
        saved.recommendation = None;
        saved.scenario_recommendations.clear();
    }
    saved.aggregate();
    models::model_store(app, model)?.save_code_mode_benchmark(model.into(), saved)
        .map_err(|error| error.to_string())?;
    app.task.send_modify(crate::run::Snapshot::model_record_changed);
    Ok(())
}

pub(super) async fn run_agent_suite(app: &Arc<App>, model: &str, tokens: u32, think: Option<&ollama::Think>,
    selected: Option<Vec<Scenario>>, mut report: CodeModeBenchmark) -> Result<(), String> {
    use tasks::{SCENARIOS, REPEATS, LONG_FILL_LEVELS};
    let wants = |scenario: Scenario| selected.as_ref().is_none_or(|items|items.contains(&scenario));
    let total = SCENARIOS.into_iter().filter(|s|wants(*s)).count()*REPEATS*2
        + if wants(Scenario::Review){REPEATS}else{0}
        + if wants(Scenario::LongContext){LONG_FILL_LEVELS.len()}else{0};
    let mut completed = 0;
    // Do not replace a previous report until a new trial has produced
    // evidence. A stop or setup failure can arrive before the first sample.
    'suite: for repeat in 1..=REPEATS {
        for (index, scenario) in SCENARIOS.into_iter().enumerate() {
            if !wants(scenario) { continue; }
            let seed = tasks::seed(repeat,index);
            let mut trial = AgentTrial { scenario:scenario.id().into(),repeat,seed,off:None,on:None };
            let order = if (repeat+index)%2==0 {[true,false]} else {[false,true]};
            for enabled in order {
                if app.task.borrow().benchmark_stop_requested() {
                    report.stopped_reason=Some("Stopped by user".into()); break 'suite;
                }
                app.task.send_modify(|s|s.set_benchmark_trial(if enabled {Stage::CodeModeOn} else {Stage::CodeModeOff},completed+1,total,scenario.id()));
                let sample = match agent_sample(app,model,tokens,enabled,seed,scenario,think).await {
                    Ok(sample) => sample,
                    Err(error) => { report.stopped_reason=Some(error); break 'suite; }
                };
                if enabled {trial.on=Some(sample);} else {trial.off=Some(sample);}
                // Replace a previous pair only when both new arms finished.
                if trial.on.is_some() && trial.off.is_some() {
                    report.trials.retain(|old|old.scenario!=trial.scenario || old.repeat!=repeat);
                    report.trials.push(trial.clone());
                } else if !report.trials.iter().any(|old|old.scenario==trial.scenario&&old.repeat==repeat) {
                    report.trials.push(trial.clone());
                }
                checkpoint(app,model,&report,true)?;
                completed+=1;
            }
        }
    }
    if wants(Scenario::Review) {
        let mut reviews = Vec::new();
        for repeat in 1..=REPEATS {
            if report.stopped_reason.is_some()||app.task.borrow().benchmark_stop_requested(){break;}
            app.task.send_modify(|s|s.set_benchmark_trial(Stage::CodeModeOff,completed+1,total,"review"));
            match agent_sample(app,model,tokens,false,tasks::seed(repeat,6),Scenario::Review,think).await {
                Ok(sample) => reviews.push(sample),
                Err(error) => { report.stopped_reason=Some(error); break; }
            }
            completed+=1;
            if report.review_samples.len()!=REPEATS || reviews.len()==REPEATS {
                report.review_samples=reviews.clone();
                checkpoint(app,model,&report,true)?;
            }
        }
    }
    let mut previous = None;
    if wants(Scenario::LongContext) { report.long_context_skip_reason=None; }
    'long: for percent in LONG_FILL_LEVELS {
        if !wants(Scenario::LongContext){break;}
        let target=u64::from(tokens)*u64::from(percent)/100;
        let mut rows=long_context::initial_rows(target,previous);
        for attempt in 1..=long_context::MAX_ATTEMPTS {
            if report.stopped_reason.is_some()||app.task.borrow().benchmark_stop_requested(){
                report.long_context_skip_reason=Some("Stopped before completing long-context profile".into());break 'long;
            }
            app.task.send_modify(|s|s.set_benchmark_trial(Stage::LongContext,completed+1,total,&format!("long_context_{percent}")));
            let point = match long_context_sample(app,model,tokens,percent,rows,attempt).await {
                Ok(point) => point,
                Err(error) => { report.long_context_skip_reason=Some(error); break 'long; }
            };
            if let Some(actual)=point.input_tokens.filter(|&n|n>0) {
                if point.cold_isolated&&point.observed_context==Some(u64::from(tokens)){previous=Some((rows,actual));}
            }
            let next=if point.needs_calibration(){
                long_context::scale_rows(rows,point.input_tokens.unwrap(),target)
            }else{rows};
            if attempt<long_context::MAX_ATTEMPTS&&next!=rows&&!app.task.borrow().benchmark_stop_requested(){rows=next;continue;}
            report.long_context_profile.retain(|p|p.target_percent!=percent);
            report.long_context_profile.push(point);
            report.long_context_profile.sort_by_key(|p|p.target_percent);
            completed+=1;
            checkpoint(app,model,&report,true)?;
            break;
        }
    }
    let cleanup=super::benchmark_runner::isolate_benchmark(app,vec![model.to_owned()]).await;
    if let Err(error)=&cleanup {
        report.stopped_reason = Some(match report.stopped_reason.take() {
            Some(original) => format!("{original}; cleanup: {error}"),
            None => format!("Cleanup: {error}"),
        });
    } else if app.task.borrow().benchmark_stop_requested() {
        report.stopped_reason=Some("Stopped by user".into());
    }
    if completed == 0 {
        cleanup?;
        if app.task.borrow().benchmark_stop_requested() { return Ok(()); }
        return Err(report.stopped_reason.or(report.long_context_skip_reason)
            .unwrap_or_else(|| "No agent benchmark trials completed".into()));
    }
    report.trials.sort_by(|a,b|a.repeat.cmp(&b.repeat).then_with(||a.scenario.cmp(&b.scenario)));
    report.aggregate();
    report.recommendation=report.recommend();
    report.scenario_recommendations=report.recommend_scenarios();
    app.task.send_modify(|s|s.set_benchmark_stage(Stage::Saving));
    checkpoint(app,model,&report,false)?;
    cleanup?;
    if let Some(error)=report.stopped_reason.filter(|_|!app.task.borrow().benchmark_stop_requested()) {
        return Err(error);
    }
    Ok(())
}

async fn long_context_sample(app: &Arc<App>, model: &str, tokens: u32, percent:u32, rows:u32, attempt:usize)
    -> Result<long_context::Point,String> {
    let mut point=long_context::Point::new(tokens,percent,rows,attempt);
    point.thinking=Some(ollama::Think::Enabled(false));
    if point.output_limit<32 {
        point.failure_kind=Some("insufficient_headroom".into());
        point.error=Some("The window leaves fewer than 32 output tokens".into());
        return Ok(point);
    }
    let prepared=prepare_trial(app,model,tokens).await?;
    tokio::task::spawn_blocking(move||{
        let fixture=tasks::Fixture::long(tasks::seed(1,5),rows);
        let started=Instant::now();
        let response=long_response(&prepared,&fixture.prompt,tokens,point.output_limit,point.timeout_seconds);
        point.elapsed_ms=started.elapsed().as_millis() as u64;
        point.load_ms=Some(prepared.load_ms);
        point.observed_context=if prepared.engine==Provider::Ollama {
            prepared.engine.verify_context(&prepared.provider, &prepared.backend, tokens).ok().map(|()|u64::from(tokens))
        }else{prepared.provider.observed_context()};
        point.cold_isolated=point.observed_context==Some(u64::from(tokens));
        point.memory=Some(prepared.sampler.finish_agent());
        point.apply_openai_result(&fixture,response);
        point.prefill_tokens_per_second=point.input_tokens.zip(point.cached_input_tokens).zip(point.prefill_ms)
            .and_then(|((input,cached),ms)|(input>cached&&ms>0.0).then(||(input-cached) as f64*1000.0/ms));
        point
    }).await.map_err(|error|error.to_string())
}

fn long_response(prepared:&Prepared,prompt:&str,tokens:u32,limit:u32,timeout:u64)->Result<Value,String>{
    let messages=json!([{"role":"user","content":prompt}]);
    if prepared.engine==Provider::RustingStrata {
        let response:Value=prepared.provider.request("POST",&format!("{}/chat/completions",prepared.provider.base_url),Duration::from_secs(timeout))
            .send_json(json!({"model":prepared.backend,"messages":messages,"stream":false,"max_tokens":limit,
                "temperature":0.0,"seed":benchmark::SEED,"chat_template_kwargs":{"enable_thinking":false},"cache_prompt":false}))
            .map_err(|e|e.to_string())?.into_json().map_err(|e|e.to_string())?;
        if response["model"].as_str()!=Some(prepared.backend.as_str()){return Err("RustingStrata returned a different model".into());}
        return Ok(response);
    }
    let response:Value=ollama::agent(Duration::from_secs(timeout)).post("http://127.0.0.1:11434/api/chat")
        .send_json(json!({"model":prepared.backend,"messages":messages,"stream":false,"think":false,"keep_alive":"5m",
            "options":{"num_ctx":tokens,"num_predict":limit,"temperature":0.0,"seed":benchmark::SEED}}))
        .map_err(|e|e.to_string())?.into_json().map_err(|e|e.to_string())?;
    if response["done"]!=true{return Err("Incomplete Ollama long-context response".into());}
    let ms=|key:&str|response[key].as_f64().map(|value|value/1e6);
    let generation=ms("eval_duration");
    let output=response["eval_count"].as_u64();
    let rate=output.zip(generation).and_then(|(count,ms)|(count>0&&ms>0.0).then(||count as f64*1000.0/ms));
    Ok(json!({
        "usage":{"prompt_tokens":response["prompt_eval_count"],"completion_tokens":output,"prompt_tokens_details":{"cached_tokens":response["prompt_eval_cached_count"]}},
        "timings":{"prompt_ms":ms("prompt_eval_duration"),"predicted_ms":generation,"predicted_per_second":rate},
        "choices":[{"finish_reason":response["done_reason"],"message":{"content":response["message"]["content"],"reasoning_content":response["message"]["thinking"]}}]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn statistics_use_only_observed_samples() {
        assert!(stats(Vec::new()).is_null());
        let value = stats(vec![300.0,100.0,200.0]);
        assert_eq!(value["mean"],200.0);
        assert_eq!(value["median"],200.0);
        assert_eq!(value["min"],100.0);
        assert_eq!(value["max"],300.0);
    }
    #[test]
    fn empty_stream_preserves_terminal_diagnostics() {
        let mut rs = Stream::default();
        rs.observe(&json!({"choices":[{"finish_reason":"stop","delta":{}}],"usage":{"completion_tokens":0}}),Provider::RustingStrata,5.0).unwrap();
        rs.done = true;
        let error = rs.result(6.0,Provider::RustingStrata).unwrap_err();
        assert!(error.contains("No generated token"));
        assert!(error.contains("finish_reason=stop"));
        assert!(error.contains("output_tokens=Some(0)"));
    }
    #[test]
    fn streams_preserve_unknown_usage_and_observe_first_content() {
        let mut rs = Stream::default();
        rs.observe(&json!({"choices":[{"delta":{"role":"assistant"}}]}),Provider::RustingStrata,5.0).unwrap();
        rs.observe(&json!({"choices":[{"delta":{"content":"Hello"}}]}),Provider::RustingStrata,20.0).unwrap();
        rs.done = true;
        let result = rs.result(30.0,Provider::RustingStrata).unwrap();
        assert_eq!(result["ttft_ms"],20.0);
        assert!(result["cached_tokens"].is_null());
        assert!(result["observed_decode_tokens_per_second"].is_null());
        let mut ollama = Stream::default();
        ollama.observe(&json!({"message":{"content":"a"}}),Provider::Ollama,20.0).unwrap();
        ollama.observe(&json!({"message":{"content":"b"}}),Provider::Ollama,30.0).unwrap();
        ollama.observe(&json!({"done":true,"eval_count":2}),Provider::Ollama,32.0).unwrap();
        assert_eq!(ollama.result(32.0,Provider::Ollama).unwrap()["observed_decode_tokens_per_second"],100.0);
    }
}
