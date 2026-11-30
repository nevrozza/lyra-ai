//! Fixed-context cross-engine measurement, independent of adaptive Auto.
use std::{io::{BufRead, BufReader}, sync::Arc, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use serde_json::{Value, json};
use super::{App, models, providers::{ModelRef, PiProvider, Provider}};
use crate::{benchmark::{self, GpuSampler, Stage}, context, ollama};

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
        if let Err(error) = models::isolate_benchmark(app, Vec::new()).await {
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
                report["samples"].as_array_mut().expect("samples").push(value);
                let summary = summarize(report["samples"].as_array().expect("samples"));
                report["summary"] = summary;
            }
            Err(error) => { report["error"] = json!(error); report["status"] = json!("partial"); }
        }
        save(app, model, &report)?;
        if let Err(error) = models::isolate_benchmark(app, vec![model.to_owned()]).await {
            report["status"] = json!("partial");
            report["error"] = json!(format!("Cannot verify cleanup: {error}"));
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
    let backend = if engine == Provider::Ollama { context::backend_model(model, Some(CONTEXT))? }
        else { reference.id.to_owned() };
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
    if engine == Provider::Ollama {
        if !ollama::running_models().is_some_and(|entries| entries.is_empty()) {
            return Err("Ollama is not empty before fixed comparison".into());
        }
        ollama::change_model(&backend, ollama::ModelAction::Load, None)?;
        verify_ollama(&backend)?;
    } else if app.strata_models.prepare(&provider, model, CONTEXT)? {
        return Err("RustingStrata unexpectedly reused a runner".into());
    }
    let load_ms = elapsed(started);
    let loaded = benchmark::gpu_snapshot();
    let resident_gpu = physical_delta(&baseline, &loaded);
    let cold = generate(&provider, engine, &backend, false)?;
    let warm = generate(&provider, engine, &backend, true)?;
    if engine == Provider::Ollama { verify_ollama(&backend)?; }
    else if provider.observed_context() != Some(u64::from(CONTEXT)) {
        return Err("RustingStrata did not retain the fixed context".into());
    }
    let cold_ttft_ms = cold["ttft_ms"].as_f64().map(|value| load_ms + value);
    let memory = sampler.finish_comparison();
    Ok(json!({"repeat":repeat,"load_ready_ms":load_ms,"cold_pipeline_ttft_ms":cold_ttft_ms,
        "warm_ttft_ms":warm["ttft_ms"],"cold":cold,"warm":warm,"identity":identity,
        "resident_gpu_delta_bytes":resident_gpu,"memory":memory,"gpu_baseline":baseline,"gpu_after_load":loaded}))
}

fn verify_ollama(backend: &str) -> Result<(), String> {
    let loaded = ollama::running_models().ok_or("Cannot verify Ollama runner")?;
    if loaded.len() != 1 || !ollama::same_model(&loaded[0].name, backend)
        || loaded[0].context_length != Some(u64::from(CONTEXT)) {
        return Err("Ollama did not confirm the requested model and fixed 4096 context".into());
    }
    Ok(())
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
}
impl Stream {
    fn observe(&mut self, data: &Value, engine: Provider, at: f64) -> Result<(), String> {
        if !data["error"].is_null() { return Err(format!("Benchmark stream: {}", data["error"])); }
        let (visible, thinking) = if engine == Provider::Ollama {
            if data["done"] == true {
                self.done = true;
                self.input_tokens = data["prompt_eval_count"].as_u64();
                self.output_tokens = data["eval_count"].as_u64();
                self.cached_tokens = data["prompt_eval_cached_count"].as_u64();
                self.native = json!({"load_duration_ns":data["load_duration"],"prompt_eval_duration_ns":data["prompt_eval_duration"],"eval_duration_ns":data["eval_duration"],"total_duration_ns":data["total_duration"]});
            }
            (&data["message"]["content"], &data["message"]["thinking"])
        } else {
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
        if !self.done || self.first.is_none() { return Err("Incomplete stream or no generated token".into()); }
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
            "input_tokens":self.input_tokens,"cached_tokens":self.cached_tokens,"output_tokens":self.output_tokens,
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
