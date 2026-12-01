//! Read-only routing evidence, shared by MCP and automatic fix selection.
use std::{num::NonZeroU32, sync::Arc};
use serde::Deserialize;
use serde_json::{Value, json};
use crate::{benchmark, context, ollama, telemetry};
use super::{
    App, ai_settings::AI_SETTINGS,
    context_policy::{self, AutoChoice},
    providers::{self, ModelRef, Provider, resolve_model},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Inspect {
    model: Option<String>,
    context_tokens: Option<NonZeroU32>,
    expected_input_tokens: Option<NonZeroU32>,
    expected_output_tokens: Option<NonZeroU32>,
    #[serde(default)]
    system: bool,
    #[serde(default)]
    details: bool,
}

pub(super) async fn inspect(app: Arc<App>, request: Inspect) -> Result<String, String> {
    let workload = request.expected_input_tokens.zip(request.expected_output_tokens)
        .map(|(input, output)| (input.get(), output.get()));
    if request.expected_input_tokens.is_some() != request.expected_output_tokens.is_some()
        || (workload.is_some() && request.model.is_none()) {
        return Err("Both expected token counts and model are required for a routing estimate".into());
    }
    if request.context_tokens.is_some() && request.model.is_none() {
        return Err("context_tokens requires model".into());
    }
    let compute = app.compute.is_some();
    // Model routing evidence is allowed in Compute-only; raw local
    // benchmark logs, skill metadata and process inventories are not.
    let engine = request.model.as_deref().map(ModelRef::parse).transpose()?.map(|m| m.provider);
    let metrics = if engine == Some(Provider::RustingStrata) {
        context_policy::fresh_metrics(&app).await
    } else {
        super::runtime::sample_metrics(&app, false).await
    };
    let mut result = if let Some(model) = request.model {
        let store = app.clone();
        let metrics = metrics.clone();
        let requested = request.context_tokens.map(NonZeroU32::get);
        let details = request.details && !compute;
        tokio::task::spawn_blocking(move || exact_model(&store, &metrics, &model, requested, workload, details))
            .await.map_err(|error| error.to_string())??
    } else {
        let (mode, roles) = app.project_models.snapshot().await;
        let store = app.clone();
        let snapshot = metrics.clone();
        let details = request.details && !compute;
        let system = request.system && !request.details;
        let (names, models, skills) = tokio::task::spawn_blocking(move || {
            let mut names = snapshot.installed_models().unwrap_or_default().to_vec();
            if mode.allows(Provider::RustingStrata) { names.extend(providers::additional_models(&store)); }
            names.retain(|name| mode.allows_model(name));
            let models = if system && !details { Value::Null } else { catalog_evidence(&store, &snapshot, &names, details) };
            let skills = if compute { Vec::new() } else { store.skills.list().map_err(|error| error.to_string())? };
            Ok::<_, String>((names, models, skills))
        }).await.map_err(|error| error.to_string())??;
        let mut quality = app.delegation_quality.export(None, None, false);
        if let Some(models) = quality["models"].as_object_mut() { models.retain(|name, _| names.contains(name)); }
        if let Some(rows) = quality["by_category"].as_array_mut() {
            rows.retain(|row| row["model"].as_str().is_some_and(|name| names.iter().any(|model| model == name)));
        }
        json!({
            "inference_models": names, "models": models, "skills": skills, "model_intelligence": roles,
            "routing_profile": mode, "delegation_quality": quality,
            "parallel_project_tasks": if compute { 1 } else { AI_SETTINGS.parallel_project_tasks },
            "parallel_project_models": if compute { 1 } else { AI_SETTINGS.parallel_project_models },
        })
    };
    result["busy"] = json!(app.task.borrow().busy());
    if !compute { result["benchmark_batch"] = json!(app.task.borrow().benchmark_batch()); }
    if request.system && !compute {
        let ram = app.ram.lock().await.sample().await;
        result["system"] = json!({"cpu_percent": metrics.cpu_percent, "ram": metrics.ram, "gpus": metrics.gpus, "ram_breakdown": ram});
    } else if engine.is_none() || request.system {
        result["system"] = json!({"cpu_percent": metrics.cpu_percent, "ram": metrics.ram, "gpus": metrics.gpus});
    }
    if compute {
        // routing_settings includes free-form Pi startup errors, which may
        // mention private local paths. Preserve compact capability evidence.
        let redact = |value: &mut Value| {
            if let Some(fields) = value.get_mut("benchmark_and_settings").and_then(Value::as_object_mut) {
                fields.remove("pi_check_error");
            }
        };
        redact(&mut result);
        if let Some(models) = result.get_mut("models").and_then(Value::as_object_mut) {
            for value in models.values_mut() { redact(value); }
        }
        result["inspection_scope"] = json!("Compute-only: compact model routing and aggregate hardware evidence; local skills, raw logs and process names omitted");
    }
    Ok(result.to_string())
}

fn settings(record: &benchmark::Record, details: bool) -> Value {
    if details { json!(record) } else { record.routing_settings() }
}

fn scorecard(record: &benchmark::Record, identity: Option<bool>, details: bool) -> Value {
    let Some(report) = &record.code_mode_benchmark else { return Value::Null; };
    let mut value = report.scorecard_with_identity(identity);
    if !details {
        if let Some(fields) = value.as_object_mut() {
            // Keep actual per-scenario counts, evidence identity and context.
            // Raw timing/usage samples and verbose environment are opt-in.
            for key in ["environment", "review", "off", "on", "long_context", "long_context_profile", "passed_by_scenario_off_on"] {
                fields.remove(key);
            }
        }
    }
    value
}

fn ollama_score_identity(record: &benchmark::Record, metrics: &telemetry::Metrics, model: &str) -> Option<bool> {
    record.code_mode_benchmark.as_ref()?.identity_matches(
        metrics.model_digests.as_ref().and_then(|d| d.get(model)), metrics.ollama_version.as_ref())
}

fn strata_score_identity(record: &benchmark::Record, current: Option<&str>) -> Option<bool> {
    let recorded = record.code_mode_benchmark.as_ref()?.environment.as_ref()?["rustingstrata_identity"].as_str()?;
    Some(recorded == current?)
}

fn tool_status(record: &benchmark::Record, advertised: Option<bool>) -> &'static str {
    if record.tools_unsupported() || advertised == Some(false) { "unsupported" }
    else if record.pi_check == Some(true) { "verified" }
    else if record.pi_check == Some(false) { "failed" }
    else if advertised == Some(true) { "advertised" }
    else { "unknown" }
}

// Keep the same compact evidence keys and redaction behavior for catalog
// and exact-model inspection. Only the exact view adds workload/context data.
fn model_evidence(engine: Provider, record: &benchmark::Record, tools: &'static str,
    cost: Value, identity: Option<bool>, details: bool) -> Value {
    json!({
        "provider": engine.id(), "benchmark_and_settings": settings(record, details),
        "agent_tools": tools, "agent_benchmark_scorecard": scorecard(record, identity, details),
        "routing_cost": cost,
    })
}

fn catalog_evidence(app: &App, metrics: &telemetry::Metrics, names: &[String], details: bool) -> Value {
    let rs = names.iter().filter(|name| ModelRef::parse(name).is_ok_and(|m| m.provider == Provider::RustingStrata)).cloned().collect::<Vec<_>>();
    let worker = (!rs.is_empty()).then(|| Provider::RustingStrata.pi(Some(app)).ok()).flatten();
    let identities = worker.as_ref().map(|p| app.strata_models.profile_identities(p, &rs, &metrics.gpus)).unwrap_or_default();
    let residency = worker.as_ref().and_then(|p| app.strata_models.residency(p).ok()).and_then(|v| serde_json::to_value(v).ok());
    let mut result = serde_json::Map::new();
    for name in names {
        let Ok(reference) = ModelRef::parse(name) else { continue; };
        let engine = reference.provider;
        let Ok(record) = engine.store(app).get(name) else { continue; };
        let (cost, identity) = if engine == Provider::Ollama {
            (ollama_routing_cost(&record, metrics, name, record.context_tokens.map(u64::from), None),
                ollama_score_identity(&record, metrics, name))
        } else {
            let current = identities.get(name).map(String::as_str);
            let fixed = record.fixed_comparison.as_ref().and_then(|r| fixed_rs_identity(r, current));
            (routing_cost(&record, fixed, rs_resident_windows(name, residency.as_ref()), record.context_tokens.map(u64::from), None),
                strata_score_identity(&record, current))
        };
        result.insert(name.clone(), model_evidence(engine, &record, tool_status(&record, None), cost, identity, details));
    }
    Value::Object(result)
}

fn context_result(solo: AutoChoice, parallel: AutoChoice) -> Value {
    json!({"solo_tokens":solo.tokens,"solo_source":solo.source,"solo_reason":solo.reason,
        "parallel_tokens":parallel.tokens,"parallel_source":parallel.source,"parallel_reason":parallel.reason})
}

fn exact_model(app: &App, metrics: &telemetry::Metrics, requested: &str, window: Option<u32>,
    workload: Option<(u32,u32)>, details: bool) -> Result<Value, String> {
    let engine = ModelRef::parse(requested)?.provider;
    let model = if engine == Provider::Ollama {
        resolve_model(metrics.installed_models().ok_or("Ollama unavailable")?, requested)?
    } else { engine.resolve(app, requested)? };
    let record = engine.store(app).get(&model).map_err(|error| error.to_string())?;
    let (selection, solo, parallel, memory, ceiling, thinking, tools, cost, identity) = if engine == Provider::Ollama {
        let estimate = context::estimate_auto(&model).unwrap_or_default();
        let reclaimable = if app.task.borrow().busy() { 0 } else { context_policy::preview_reclaimable(app, metrics, &model, &record) };
        let solo = context_policy::auto_context_estimate(app, metrics, &model, &record, &estimate, 1, 1, reclaimable);
        let parallel = context_policy::auto_context_estimate(app, metrics, &model, &record, &estimate,
            AI_SETTINGS.parallel_project_tasks, AI_SETTINGS.parallel_project_models, reclaimable);
        let selection = window.or(record.context_tokens).map(|tokens| AutoChoice::manual(Some(tokens))).unwrap_or(solo);
        let tokens = selection.tokens.map(u64::from);
        let resident = metrics.models.as_deref().unwrap_or_default().iter()
            .find(|entry| ollama::same_model(&entry.name, &model) && entry.context_length == tokens);
        let memory = context_policy::memory_estimate(app, metrics, &model, &record, &estimate, resident, tokens, reclaimable);
        let supported = if !estimate.thinking_options.is_empty() { Some(true) }
            else if estimate.thinking["values"].is_array() || estimate.capabilities.is_some() { Some(false) } else { None };
        (selection, solo, parallel, memory, estimate.max_context_tokens,
            json!({"supported":supported,"controls":estimate.thinking,"effective":record.think}),
            tool_status(&record, estimate.supports_agent_tools()),
            ollama_routing_cost(&record, metrics, &model, tokens, workload), ollama_score_identity(&record, metrics, &model))
    } else {
        let worker = engine.pi(Some(app))?;
        let manual = engine.context_preference(app, &model, window)?;
        // A manual selection is not evidence that Auto can admit it.
        let solo = app.strata_models.auto_context(app, &model, &metrics.gpus);
        let selection = manual.map(|tokens| AutoChoice::manual(Some(tokens))).unwrap_or(solo);
        let parallel = AutoChoice::unavailable("RustingStrata executes one Lyra worker at a time");
        let current = app.strata_models.profile_identity(&worker, &model, &metrics.gpus).ok().map(|(id, _)| id);
        let residency = app.strata_models.residency(&worker).ok().and_then(|v| serde_json::to_value(v).ok());
        let fixed = record.fixed_comparison.as_ref().and_then(|r| fixed_rs_identity(r, current.as_deref()));
        let memory = record.provider_profile.as_ref().filter(|p| Some(p.identity.as_str()) == current.as_deref())
            .and_then(|p| {
                let point = p.points.iter().find(|p| Some(p.sample.context_tokens) == selection.tokens)?;
                let (vram, ram) = point.resource_bytes(app.resources.limits().hybrid)?;
                Some(json!({"source":"measured","context_tokens":selection.tokens,
                    "required_vram_bytes":vram,"required_ram_bytes":ram,"kv_included":true,
                    "speed_approved":p.speed_approved(point)}))
            }).unwrap_or(Value::Null);
        let capability = engine.thinking_capability(app, &worker, &model);
        (selection, solo, parallel, memory, None,
            json!({"capability":capability,"effective":capability.effective(record.think.clone())}),
            tool_status(&record, None),
            routing_cost(&record, fixed, rs_resident_windows(&model, residency.as_ref()), selection.tokens.map(u64::from), workload),
            strata_score_identity(&record, current.as_deref()))
    };
    let mut evidence = model_evidence(engine, &record, tools, cost, identity, details);
    evidence["model"] = json!(model);
    evidence["context_tokens"] = json!(selection.tokens);
    evidence["context_source"] = json!(selection.source);
    evidence["context_reason"] = json!(selection.reason);
    evidence["auto_context"] = context_result(solo, parallel);
    evidence["max_context_tokens"] = json!(ceiling);
    evidence["memory_estimate"] = memory;
    evidence["thinking"] = thinking;
    evidence["delegation_quality"] = app.delegation_quality.export(Some(&model), None, false);
    Ok(evidence)
}

// Resident snapshots are evidence, not a reservation: the queue may evict
// runners or choose another context before the task actually starts.
fn rs_resident_windows(model:&str,residency:Option<&Value>)->Option<Vec<u64>> {
    let r=residency?;
    if r["loading"].as_bool()? || r["busy"].as_u64()?!=0 {return None;}
    if r["model"].as_str()==Some(model) {
        Some(vec![r["context_tokens"].as_u64()?])
    } else if r.get("model").is_some_and(|v|v.is_null()||v.is_string()) {Some(Vec::new())}
    else {None}
}

fn fixed_rs_identity(report:&Value,current:Option<&str>)->Option<bool>{
    let recorded=report["samples"][0]["identity"]["profile_identity"][0].as_str()?;
    Some(recorded==current?)
}

pub(super) fn ollama_routing_cost(record:&benchmark::Record,metrics:&telemetry::Metrics,model:&str,context:Option<u64>,workload:Option<(u32,u32)>)->Value{
    let identity=record.fixed_comparison.as_ref().and_then(|r|{
        let recorded=&r["samples"][0]["identity"];
        Some(recorded["catalog_identity"][1].as_str()?==metrics.model_digests.as_ref()?.get(model)?.as_str()
            && recorded["version"].as_str()?==metrics.ollama_version.as_deref()?)
    });
    let residents=metrics.models.as_ref().and_then(|models|models.iter()
        .filter(|entry|entry.context_profile&&ollama::same_model(&entry.name,model))
        .map(|entry|entry.context_length).collect::<Option<Vec<_>>>());

    routing_cost(record,identity,residents,context,workload)
}

pub(super) fn rs_routing_cost(app:&App,record:&benchmark::Record,metrics:&telemetry::Metrics,model:&str,context:Option<u64>)->Value{
    let provider=Provider::RustingStrata.pi(Some(app)).ok();
    let residency=provider.as_ref().and_then(|p|app.strata_models.residency(p).ok()).and_then(|v|serde_json::to_value(v).ok());
    let current=record.fixed_comparison.as_ref().and_then(|_|provider.as_ref())
        .and_then(|p|app.strata_models.profile_identity(p,model,&metrics.gpus).ok()).map(|(id,_)|id);
    let identity=record.fixed_comparison.as_ref().and_then(|r|fixed_rs_identity(r,current.as_deref()));
    routing_cost(record,identity,rs_resident_windows(model,residency.as_ref()),context,None)
}

// A 4K native rate is not a prediction for a 128K Pi task. Only compute
// a single-request reference when the requested window matches and all
// inputs are known; never rank different task classes with invented sizes.
pub(super) fn routing_cost(record:&benchmark::Record,identity:Option<bool>,residents:Option<Vec<u64>>,context:Option<u64>,workload:Option<(u32,u32)>)->Value{
    let fixed=record.fixed_comparison.as_ref().filter(|r|r["protocol"]=="benchmark_v5_fixed_4k"&&r["status"]=="complete");
    let summary=fixed.map(|r|&r["summary"]);
    let metric=|key:&str|summary.and_then(|s|{
        let value=&s[key];
        (value["samples"].as_u64()? >= 3).then_some(value["median"].as_f64()?).filter(|v|v.is_finite()&&*v>=0.0)
    });
    let load=metric("load_ready_ms");
    let prefill=metric("warm_native_prefill_tokens_per_second").filter(|v|*v>0.0);
    let decode=metric("warm_observed_decode_tokens_per_second").filter(|v|*v>0.0);
    let reuse=context.zip(residents.as_ref()).map(|(ctx,windows)|windows.contains(&ctx));
    let estimate=(||{
        if identity!=Some(true)||context!=Some(4096)||fixed.and_then(|r|r["context_tokens"].as_u64())!=Some(4096){return None;}
        let (input,output)=workload?;
        if u64::from(input)+u64::from(output)>4096{return None;}
        let prefill_ms=f64::from(input)*1000.0/prefill?;
        let decode_ms=f64::from(output)*1000.0/decode?;
        let load_ms=load?;
        Some(json!({"warm_reference_ms":prefill_ms+decode_ms,"cold_reference_ms":load_ms+prefill_ms+decode_ms,
            "selected_reference_ms":reuse.map(|reuse|prefill_ms+decode_ms+if reuse{0.0}else{load_ms}),
            "input_tokens":input,"output_tokens":output}))
    })();
    json!({"resident_managed_contexts":residents,"requested_context_tokens":context,"exact_resident_context_observed":reuse,
        "fixed_identity_matches":identity,"fixed_context_tokens":fixed.and_then(|r|r["context_tokens"].as_u64()),
        "saved_context_tokens":record.context_tokens,"saved_code_mode":record.code_mode,"saved_thinking":record.think,"pi_check":record.pi_check,
        "cold_load_median_ms":load,"warm_prefill_tokens_per_second":prefill,"warm_decode_tokens_per_second":decode,
        "fixed_measured_at_unix":fixed.and_then(|r|r["measured_at_unix"].as_u64()),
        "reference_estimate":estimate,
        "scope":"4K single-request reference only; excludes Pi/tool/review/rework, queue wait and RS process restart; no reservation or guarantee. Check current context/memory and role first."})
}

