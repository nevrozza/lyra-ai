//! Context admission, memory forecasts and runner reuse. Shared by dashboard,
//! model operations and project queue; independent of MCP transport.
use std::{collections::BTreeSet, sync::Arc};
use serde_json::{Value, json};
use crate::{benchmark, context, ollama, telemetry};
use super::{App, models::model_settings, providers::{ModelRef, Provider}};

// A context recommendation is a conservative memory estimate, not a promise
// from Ollama; runtime admission verifies the unload before it budgets VRAM.
#[derive(Clone, Copy)]
pub(super) struct AutoChoice {
    pub(super) tokens: Option<u32>,
    pub(super) source: &'static str,
    pub(super) reason: &'static str,
}

impl AutoChoice {
    pub(super) fn manual(tokens: Option<u32>) -> Self {
        Self { tokens, source: "manual", reason: "explicit or saved context setting" }
    }

    pub(super) fn unavailable(reason: &'static str) -> Self {
        Self { tokens: None, source: "unavailable", reason }
    }

    pub(super) fn chosen(tokens: u32, source: &'static str, reason: &'static str) -> Self {
        Self { tokens: Some(tokens), source, reason }
    }
}

// Keep runtime corrections identical in admission and dashboard forecasts.
pub(super) fn adjust_measured(
    app: &App, model: &str, identity: &str, record: &benchmark::Record,
    limits: context::ResourceLimits, tokens: u32, budget: (u64, u64), demand: (u64, u64),
) -> (u64, u64) {
    if !limits.apply_runtime { return demand; }
    app.runtime_profiles.adjust(model, identity, tokens, record.think.as_ref(),
        record.code_mode, budget.0, budget.1, demand.0, demand.1)
}

fn profiled_resident_bytes(
    metrics: &telemetry::Metrics, entry: &ollama::Model, record: &benchmark::Record,
) -> Option<u64> {
    measured_profile(metrics, &entry.name, record)?
        .resident_gpu_bytes(entry.context_length?, model_weights(metrics, &entry.name)?)
}

pub(super) fn preview_reclaimable(
    app: &App, metrics: &telemetry::Metrics, model: &str, record: &benchmark::Record,
) -> u64 {
    metrics.models.as_deref().unwrap_or_default().iter()
        .filter(|entry| entry.context_profile && !entry.is_pinned())
        .map(|entry| {
            let measured = if ollama::same_model(&entry.name, model) {
                profiled_resident_bytes(metrics, entry, record)
            } else {
                app.benchmarks.get(&entry.name).ok()
                    .and_then(|record| profiled_resident_bytes(metrics, entry, &record))
            };
            measured.or(entry.size_vram).unwrap_or(0)
        }).fold(0u64, u64::saturating_add)
}

fn model_weights(metrics: &telemetry::Metrics, model: &str) -> Option<u64> {
    metrics.model_sizes.as_ref()?.get(model).copied()
}

fn measured_profile<'a>(
    metrics: &telemetry::Metrics, model: &str, record: &'a benchmark::Record,
) -> Option<&'a benchmark::MemoryProfile> {
    record.memory_profile.as_ref().filter(|profile| profile.matches(metrics, model))
}

fn gpu_available(metrics: &telemetry::Metrics, reclaimable: u64, limits: context::ResourceLimits) -> Option<u64> {
    let mut gpus = metrics.gpus.iter().filter_map(|gpu| gpu.vram.as_ref());
    let first = gpus.next()?;
    // Per-runner bytes are aggregate; never credit them to one of several GPUs.
    Some(match gpus.next() {
        None => limits.vram_available(first.total, first.used, reclaimable),
        Some(second) => [first, second].into_iter().chain(gpus)
            .map(|gpu| limits.vram_available(gpu.total, gpu.used, 0)).max().unwrap_or(0),
    })
}

pub(super) fn auto_context_estimate(
    app: &App, metrics: &telemetry::Metrics, model: &str, record: &benchmark::Record,
    estimate: &context::Estimate, slots: usize, model_slots: usize, reclaimable: u64,
) -> AutoChoice {
    let Some(maximum) = estimate.max_context_tokens else {
        return AutoChoice::unavailable("model context ceiling unknown");
    };
    let matches = |entry: &&ollama::Model| ollama::same_model(&entry.name, model);
    let loaded = metrics.models.as_deref().unwrap_or_default();
    if let Some(window) = loaded.iter().filter(matches)
        .filter(|entry| entry.is_pinned() && entry.context_profile)
        .filter_map(|entry| entry.context_length)
        .filter(|&window| window > 0 && window <= maximum)
        .max().and_then(|window| u32::try_from(window).ok())
    {
        return AutoChoice::chosen(window, "pinned", "reuse pinned context profile");
    }
    let Some(weights) = model_weights(metrics, model) else {
        return AutoChoice::unavailable("model weights unavailable in catalog");
    };
    let limits = app.resources.limits();
    let Some(available) = gpu_available(metrics, reclaimable, limits) else {
        return AutoChoice::unavailable("GPU memory telemetry unavailable");
    };
    let Some(ram)=metrics.ram.as_ref().map(|ram|limits.ram_budget(ram.total,ram.used)/model_slots.max(1) as u64) else {
        return AutoChoice::unavailable("RAM telemetry unavailable");
    };
    let daemon_slots = context::daemon_slots();
    if let Some(profile) = measured_profile(metrics, model, record)
        && slots <= daemon_slots
    {
        let gpu=context::gpu_budget(available,model_slots);
        let identity=profile.runtime_identity();
        if let Some(tokens) = profile.fit_resources(gpu,ram,weights,maximum,limits.hybrid,|tokens,v,r|{
            adjust_measured(app, model, &identity, record, limits, tokens, (gpu, ram), (v, r))
        }) {
            return AutoChoice::chosen(tokens, "measured", "largest speed-approved measured context fitting both RAM and VRAM budgets");
        }
        return AutoChoice::unavailable("no speed-approved measured context fits both resource budgets; check RAM, VRAM and hybrid policy");
    }
    if ram < 512 << 20 {return AutoChoice::unavailable("insufficient RAM headroom for an unmeasured runner");}
    let Some(per_token) = estimate.auto_kv_bytes_per_token.or(estimate.bytes_per_token_f16) else {
        return AutoChoice::unavailable("no compatible measured profile and KV-cache metadata unknown");
    };
    let fixed_cache = estimate.auto_fixed_cache_bytes.unwrap_or(0);
    match context::fit_window(available, weights, per_token, fixed_cache, maximum,
        slots.max(daemon_slots), model_slots) {
        Some(tokens) => AutoChoice::chosen(tokens, "estimated", if record.memory_profile.is_some() {
            "profile identity/settings or parallel slots differ; weights + cache + workspace reserve"
        } else { "no measured profile; weights + cache + workspace reserve" }),
        None => AutoChoice::unavailable("estimated weights and cache do not fit available VRAM"),
    }
}

pub(super) async fn fresh_metrics(app: &App) -> telemetry::Metrics {
    super::runtime::sample_metrics(app, true).await
}

// Call only while holding admission with no active delegations, or while
// holding an exclusive model operation. Recheck raw names and pins in Ollama.
pub(super) async fn release_idle_profiles(
    model: &str, keep_tokens: Option<u32>, keep_all_target_profiles: bool,
) -> Result<bool, String> {
    let base = context::alias(model);
    let exact = keep_tokens.map(|tokens| context::profile(model, tokens));
    tokio::task::spawn_blocking(move || {
        let loaded = ollama::running_models().ok_or("Не удалось проверить загруженные модели Ollama.")?;
        ollama::unload_idle_profiles(&loaded, |entry| {
            (keep_all_target_profiles && context::profile_base(&entry.name) == Some(base.as_str()))
                || exact.as_ref().is_some_and(|name| entry.name == *name
                    || entry.name == base && entry.context_length == keep_tokens.map(u64::from))
        })
    }).await.map_err(|error| error.to_string())?
}

pub(super) async fn select_idle_auto(
    app: &App, model: &str, slots: usize, model_slots: usize,
) -> Result<AutoChoice, String> {
    let record = model_settings(app, model)?;
    release_idle_profiles(model, None, true).await?;
    let mut metrics = fresh_metrics(app).await;
    let source = model.to_owned();
    let estimate = tokio::task::spawn_blocking(move || context::estimate_auto(&source))
        .await.ok().flatten().unwrap_or_default();

    let reclaimed = preview_reclaimable(app, &metrics, model, &record);
    let preview = auto_context_estimate(&app, &metrics, model, &record, &estimate, slots, model_slots, reclaimed);
    let keep = preview.tokens.filter(|&tokens| {
        preview.source == "pinned" || metrics.models.as_deref().unwrap_or_default().iter().any(|entry|
                entry.context_profile && ollama::same_model(&entry.name, model)
                && entry.context_length == Some(u64::from(tokens)))
    });
    if release_idle_profiles(model, keep, false).await? {
        metrics = fresh_metrics(app).await;
    }
    let reusable = keep.map_or(0, |_| preview_reclaimable(app, &metrics, model, &record));
    let actual = auto_context_estimate(&app, &metrics, model, &record, &estimate, slots, model_slots, reusable);
    if keep.is_some() && keep != actual.tokens {
        release_idle_profiles(model, None, false).await?;
        metrics = fresh_metrics(app).await;
        return Ok(auto_context_estimate(&app, &metrics, model, &record, &estimate, slots, model_slots, 0));
    }
    Ok(actual)
}

// The caller serializes plan + reservation through context_admission.
// None = defer new automatic runner while other work is active.
// An unavailable choice carries an explicit diagnostic; Pi never silently uses 4K.
pub(super) async fn plan_auto_context(
    app: &App, model: &str, slots: usize, model_slots: usize,
) -> Result<Option<AutoChoice>, String> {
    let (active, existing) = {
        let state = app.task.borrow();
        (state.active_context_profiles(), state.active_context_for_model(model))
    };
    if let Some(existing) = existing {
        // A shared active runner must keep exactly the same context profile.
        return Ok(Some(existing.map_or_else(|| AutoChoice::unavailable("active runner context unknown"),
            |tokens| AutoChoice::chosen(tokens, "active", "reuse existing active runner context"))));
    }
    if active.is_empty() {
        let choice = select_idle_auto(app, model, slots, model_slots).await?;
        // Try the full budget if a shared start cannot fit. Later automatic
        // runners still wait for real, sufficient headroom.
        if choice.tokens.is_none() && (slots > 1 || model_slots > 1) {
            return select_idle_auto(app, model, 1, 1).await.map(Some);
        }
        return Ok(Some(choice));
    }
    let metrics = fresh_metrics(app).await;
    // Don't spend free memory that another reserved runner hasn't allocated yet.
    let Some(loaded) = metrics.models.as_deref() else { return Ok(None); };
    if !active.iter().all(|(name, tokens)| loaded.iter().any(|entry|
        ollama::same_model(&entry.name, name)
        && tokens.is_none_or(|tokens| entry.context_profile && entry.context_length == Some(u64::from(tokens)))))
    {
        return Ok(None);
    }
    let occupied = active.iter().collect::<BTreeSet<_>>().len();
    let source = model.to_owned();
    let store = model_settings(app, model)?;
    let estimate = tokio::task::spawn_blocking(move || context::estimate_auto(&source))
        .await.ok().flatten().unwrap_or_default();
    let selected = auto_context_estimate(&app, &metrics, model, &store, &estimate, slots,
        model_slots.saturating_sub(occupied).max(1), 0);
    Ok(selected.tokens.map(|_| selected))
}

// Shared context admission after the saved/explicit preference was resolved.
// The caller holds context_admission until the resulting reservation is made.
pub(super) async fn plan_context(
    app: &Arc<App>, provider: Provider, model: &str, manual: Option<u32>,
    slots: usize, models: usize,
) -> Result<Option<AutoChoice>, String> {
    if let Some(tokens) = manual {
        if provider == Provider::Ollama && app.task.borrow().active_delegation_count() == 0 {
            release_idle_profiles(model, Some(tokens), false).await?;
        }
        return Ok(Some(AutoChoice::manual(Some(tokens))));
    }
    match provider {
        Provider::Ollama => plan_auto_context(app, model, slots, models).await,
        Provider::RustingStrata => {
            let metrics = fresh_metrics(app).await;
            let store = app.clone();
            let model = model.to_owned();
            tokio::task::spawn_blocking(move || {
                let record = model_settings(&store, &model)?;
                let choice = match store.strata_models.context_budget(&store, &model, &metrics.gpus, metrics.ram.as_ref(), &record) {
                    Ok(budget) => budget.choose(&store, &model, &record),
                    Err(choice) => choice,
                };
                Ok(Some(choice))
            }).await.map_err(|error| error.to_string())?
        }
    }
}

pub(super) async fn plan_model_context(
    app: &Arc<App>, model: &str, requested: Option<u32>, slots: usize, models: usize,
) -> Result<Option<AutoChoice>, String> {
    let provider = ModelRef::parse(model)?.provider;
    let store = app.clone();
    let name = model.to_owned();
    let manual = tokio::task::spawn_blocking(move || provider.context_preference(&store, &name, requested))
        .await.map_err(|error| error.to_string())??;
    plan_context(app, provider, model, manual, slots, models).await
}

pub(super) fn memory_estimate(
    app: &App, metrics: &telemetry::Metrics,
    model: &str,
    record: &benchmark::Record,
    estimate: &context::Estimate,
    resident: Option<&ollama::Model>,
    requested_tokens: Option<u64>,
    reclaimable: u64,
) -> Value {
    let tokens = requested_tokens
        .or(record.context_tokens.map(u64::from))
        .or(estimate.configured_context_tokens)
        .or_else(|| {
            resident
                .filter(|entry| !entry.context_profile)
                .and_then(|entry| entry.context_length)
        })
        .or_else(|| {
            record
                .latest
                .as_ref()
                .and_then(|latest| latest.auto_context_tokens())
        });
    let weights = model_weights(metrics, model);
    let kv = estimate
        .bytes_per_token_f16
        .zip(tokens)
        .and_then(|(bytes, tokens)| bytes.checked_mul(tokens));
    let cache = estimate.auto_kv_bytes_per_token.or(estimate.bytes_per_token_f16).zip(tokens)
        .map(|(bytes, tokens)| bytes.saturating_mul(tokens)
            .saturating_add(estimate.auto_fixed_cache_bytes.unwrap_or(0)));
    let limits = app.resources.limits();
    let measured_pair = tokens.zip(weights).and_then(|(tokens, weights)|
        measured_profile(metrics, model, record)?.resources_at(tokens,weights,limits.hybrid));
    let measured = measured_pair.map(|(v,_)|v);
    let estimated = weights.map(|weights| context::estimated_runner_bytes(
        weights, cache.unwrap_or(0), context::daemon_slots()));
    let compute = if measured.is_some() { None } else { estimated.map(|(_, compute)| compute) };
    let required = measured.or(estimated.map(|(required, _)| required));
    let ram = metrics
        .ram
        .as_ref()
        .map(|ram| room(ram, resident.and_then(ollama::Model::ram_bytes)));
    let exact_pinned = resident.filter(|entry| entry.context_profile && entry.is_pinned()
        && entry.context_length == tokens && tokens.is_some())
        .and_then(|entry| profiled_resident_bytes(metrics, entry, record).or(entry.size_vram))
        .unwrap_or(0);
    let free = gpu_available(metrics, reclaimable.saturating_add(exact_pinned), limits);
    let vram = free.map(|bytes| context::gpu_budget(bytes, 1));
    let ram_reserve = context::RAM_HEADROOM_BYTES;
    let ram_budget=metrics.ram.as_ref().map(|ram|limits.ram_budget(ram.total,ram.used));
    let adjusted=measured_pair.map(|(v,r)|{
        if let Some((profile, tokens)) = measured_profile(metrics, model, record).zip(tokens.and_then(|t| u32::try_from(t).ok())) {
            return adjust_measured(app, model, &profile.runtime_identity(), record, limits, tokens,
                (vram.unwrap_or(0), ram_budget.unwrap_or(0)), (v, r));
        }
        (v,r)
    });
    let runtime_rejected=adjusted.is_some_and(|(v,r)|v==u64::MAX||r==u64::MAX);
    let adjusted=adjusted.filter(|(v,r)|*v!=u64::MAX&&*r!=u64::MAX);
    let required = if runtime_rejected { None } else { adjusted.map(|(v,_)|v).or(required) };
    let required_ram=adjusted.map(|(_,r)|r);
    let fallback_ram = required_ram.or_else(||required.map(|bytes| bytes.saturating_sub(vram.unwrap_or(0))));
    json!({
        "context_tokens": tokens, "kv_fp16_bytes_per_token": estimate.bytes_per_token_f16,
        "weights_bytes": weights, "kv_fp16_bytes": kv, "compute_buffer_bytes": compute,
        "total_bytes_excluding_unknown_kv": required, "kv_included": measured.is_some() || cache.is_some(),
        "source": if measured.is_some() { "measured" } else { "estimated" },
        "ram_available_bytes": metrics.ram.as_ref().map(|ram| limits.ram_budget(ram.total,ram.used)), "ram_reserve_bytes": ram_reserve,
        "resource_limits":limits, "physical_ram_free_bytes":ram,
        "required_ram_bytes":required_ram, "runtime_adjusted":adjusted!=measured_pair && adjusted.is_some(),
        "runtime_rejected":runtime_rejected,
        "speed_approved":tokens.and_then(|t|measured_profile(metrics,model,record)?.speed_approved_at(t)),
        "best_gpu_vram_available_bytes": vram, "best_gpu_free_bytes": free,
        "gpu_headroom_bytes": context::GPU_HEADROOM_BYTES,
        "vram_shortfall_bytes": vram.zip(required).map(|(available, needed)| needed.saturating_sub(available)),
        "fallback_ram_bytes": fallback_ram,
        "ram_shortfall_bytes": ram_budget.zip(fallback_ram).map(|(ram, needed)| needed.saturating_sub(ram))
    })
}

fn room(memory: &telemetry::Memory, releasable: Option<u64>) -> u64 {
    memory
        .total
        .saturating_sub(memory.used.saturating_sub(releasable.unwrap_or(0)))
}

