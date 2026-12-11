mod engine;
mod benchmarks;
mod gguf;
pub(super) mod watchdog;

pub(super) use gguf::ThinkingCapability;

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use lyra_protocol::generation::Failure;

use super::{App, context_policy::AutoChoice, providers::{ModelRef, PiProvider, Provider, StrataStats, strata_inventory_entry, strata_stem_matches}};
use crate::{benchmark, context, ollama::ModelAction, telemetry};

const LINK_PREFIX: &str = "lyra-ollama--";
const WEIGHTS_LAYER: &str = "application/vnd.ollama.image.model";
pub(super) const CONTEXT_TOKENS: u32 = 8192;
type HttpError = (StatusCode, String);

#[derive(Debug, Serialize)]
pub(super) struct Residency {
    model: Option<String>,
    context_tokens: Option<u32>,
    pinned: bool,
    loading: bool,
    busy: usize,
    slots: usize,
    device_vram: Option<(u64, u64)>,
    supports_unload: bool,
    backend: Option<String>,
    calibrated: Option<bool>,
    calibration_chunk: Option<u64>,
    calibration_mtp: Option<u64>,
}

impl Residency {
    // Unknown/busy is not equivalent to an idle runner with no matching model.
    pub(super) fn idle_windows(&self, model: &str) -> Option<Vec<u64>> {
        if self.loading || self.busy != 0 { return None; }
        if self.model.as_deref() == Some(model) {
            Some(vec![u64::from(self.context_tokens?)])
        } else { Some(Vec::new()) }
    }
}

type ReleaseError=(Failure,String);

/// An empty (including natively unloaded) idle engine needs no restart.
/// Only an explicitly absent native route may trigger a legacy restart.
fn needs_legacy_generation_restart(stats:&StrataStats,unload:impl FnOnce()->Result<bool,String>,verify:impl FnOnce()->Result<(),String>)->Result<bool,ReleaseError>{
    if stats.loading||stats.busy!=0{return Err((Failure::StrataBusy,"RustingStrata is loading or generating".into()))}
    if stats.resident().is_none(){return Ok(false)}
    if !unload().map_err(|e|(Failure::StrataUnload,e))?{return Ok(true)}
    verify().map_err(|e|(Failure::StrataVerify,e))?;
    Ok(false)
}

fn pin_allows(pin: Option<&(String, u32)>, model: &str, tokens: u32) -> bool {
    pin.is_none_or(|(name, context)| name == model && *context == tokens)
}

// Modern inventory IDs are relative to the engine's model directory.
// Absolute IDs are allowed only if they resolve to the very same file.
// Bare legacy IDs are already constrained by uniqueness and weight size.
fn profile_admin_path_matches(admin_id: &str, model: &str, relative: &Path, directory: &Path, canonical: &Path) -> bool {
    if admin_id == model { return true; }
    let normalized = admin_id.replace('\\', "/");
    let path = Path::new(&normalized);
    if path.is_absolute() {
        return fs::canonicalize(path).is_ok_and(|actual| actual == canonical);
    }
    let expected = relative.to_string_lossy().replace('\\', "/");
    normalized == expected
        && fs::canonicalize(directory.join(path)).is_ok_and(|actual| actual == canonical)
}

// Keep the fingerprint serialization identical to existing profile schema 3.
type Fingerprint = (PathBuf, u64, u128);

fn file_fingerprint(path: &Path) -> Result<Fingerprint, String> {
    let path = fs::canonicalize(path).map_err(|error| error.to_string())?;
    let meta = fs::metadata(&path).map_err(|error| error.to_string())?;
    let stamp = meta.modified().map_err(|error| error.to_string())?
        .duration_since(std::time::UNIX_EPOCH).map_err(|error| error.to_string())?.as_nanos();
    Ok((path, meta.len(), stamp))
}

struct LocalGguf {
    relative: PathBuf,
    path: PathBuf,
    bytes: u64,
}

fn local_gguf(model: &str, directory: &Path, models: &[Model]) -> Result<LocalGguf, String> {
    let target = ModelRef::parse(model)?;
    if target.provider != Provider::RustingStrata { return Err("Wrong provider for local GGUF".into()); }
    let mut candidates = models.iter().filter(|entry| strata_stem_matches(&entry.name, target.id));
    let entry = candidates.next().ok_or("Unique local GGUF identity unavailable")?;
    if candidates.next().is_some() { return Err("Unique local GGUF identity unavailable".into()); }
    let path = fs::canonicalize(directory.join(&entry.file)).map_err(|error| error.to_string())?;
    let bytes = fs::metadata(&path).map_err(|error| error.to_string())?.len();
    Ok(LocalGguf { relative: entry.file.clone(), path, bytes })
}

fn verify_gguf(inventory: &serde_json::Value, model: &str, directory: &Path, file: &LocalGguf) -> Result<(), String> {
    verify_gguf_bytes(inventory, model, directory, file, file.bytes)
}

// RustingStrata lists a complete split GGUF once, under its first shard's
// name, with the combined file size. Only the first shard carries the chat
// template. Resolve the other shards by their exact sibling paths, not by
// model-name heuristics. This check is for metadata inspection only: the
// existing benchmark fingerprint does not yet cover all shard contents.
fn thinking_gguf_bytes(directory: &Path, file: &LocalGguf) -> Result<u64, String> {
    let path = directory.join(&file.relative);
    let name = path.file_name().and_then(|name| name.to_str()).ok_or("Invalid GGUF filename")?;
    let Some(stem) = name.strip_suffix(".gguf") else { return Ok(file.bytes); };
    let Some((prefix, count)) = stem.rsplit_once("-of-") else { return Ok(file.bytes); };
    let Some((base, index)) = prefix.rsplit_once('-') else { return Ok(file.bytes); };
    if index.len() != 5 || count.len() != 5
        || !index.bytes().all(|b| b.is_ascii_digit())
        || !count.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(file.bytes);
    }
    let count = count.parse::<u32>().map_err(|_| "Invalid GGUF shard count")?;
    if index != "00001" || !(2..=1024).contains(&count) {
        return Err("Invalid or unsupported GGUF shard sequence".into());
    }
    let mut total = file.bytes;
    let mut seen = std::collections::BTreeSet::from([file.path.clone()]);
    for index in 2..=count {
        let sibling = path.with_file_name(format!("{base}-{index:05}-of-{count:05}.gguf"));
        let canonical = fs::canonicalize(&sibling).map_err(|error| error.to_string())?;
        let meta = fs::metadata(&canonical).map_err(|error| error.to_string())?;
        if !meta.is_file() || meta.len() == 0 || !seen.insert(canonical) {
            return Err("Invalid or duplicate GGUF shard".into());
        }
        total = total.checked_add(meta.len()).ok_or("GGUF size overflow")?;
    }
    Ok(total)
}

fn verify_gguf_bytes(inventory: &serde_json::Value, model: &str, directory: &Path, file: &LocalGguf, expected_bytes: u64) -> Result<(), String> {
    let target = ModelRef::parse(model)?;
    let known = strata_inventory_entry(inventory, target.id)?;
    let admin_id = known["id"].as_str().ok_or("Invalid RustingStrata admin model ID")?;
    if !profile_admin_path_matches(admin_id, target.id, &file.relative, directory, &file.path) {
        return Err(format!("Engine model '{admin_id}' does not identify the local GGUF '{}'", file.relative.display()));
    }
    if known["bytes"].as_u64() != Some(expected_bytes) || file.bytes == 0 {
        return Err(format!("Engine and local weight size disagree for '{admin_id}': engine {}, local {}", known["bytes"], expected_bytes));
    }
    Ok(())
}

fn profile_identity_for(model: &str, gpus: &[crate::telemetry::Gpu], directory: &Path, models: &[Model],
    inventory: &serde_json::Value, executable: &Fingerprint, baseline: &serde_json::Value,
    tuning: &serde_json::Value, load_options: &BTreeMap<String, serde_json::Value>) -> Result<(String, u64), String> {
    let [gpu] = gpus else { return Err("Auto requires one measurable NVIDIA GPU".into()); };
    let vram = gpu.vram.as_ref().ok_or("GPU telemetry unavailable")?;
    if gpu.uuid.is_empty() || gpu.driver_version.is_empty() { return Err("GPU identity unavailable".into()); }
    let local = local_gguf(model, directory, models)?;
    verify_gguf(inventory, model, directory, &local)?;
    let file = file_fingerprint(&local.path)?;
    if file.0 != local.path || file.1 != local.bytes { return Err("GGUF changed during inspection".into()); }
    if inventory["options"]["gpu"].as_bool() != Some(true) { return Err("Engine GPU mode unavailable".into()); }
    let options = baseline;
    let mut value = serde_json::json!({
        "schema": 3, "profile_protocol": "hybrid_v1", "model": model, "file": file, "executable": executable,
        "gpu": [&gpu.uuid, &gpu.driver_version], "vram": vram.total,
        "kv": options["kv"], "cache_ram": options["cache_ram"], "vram_margin": options["vram_margin"],
    });
    if !load_options.is_empty() || tuning != &serde_json::json!([null, null, []]) {
        value["schema"] = serde_json::json!(4);
        value["server_tuning"] = tuning.clone();
        value["load_options"] = serde_json::json!(load_options);
    }
    Ok((crate::benchmark::stable_revision(&serde_json::to_vec(&value).map_err(|error| error.to_string())?), file.1))
}

// Verified profile and budgets for a single observation.
pub(super) struct ContextBudget {
    gpu: u64,
    ram: u64,
    limits: context::ResourceLimits,
}

impl ContextBudget {
    fn adjust(&self, app: &App, model: &str, record: &benchmark::Record,
        profile: &benchmark::ProviderProfile, tokens: u32, v: u64, r: u64) -> (u64, u64) {
        super::context_policy::adjust_measured(app, model, &profile.identity, record,
            self.limits, tokens, (self.gpu, self.ram), (v, r))
    }

    pub(super) fn choose(&self, app: &App, model: &str, record: &benchmark::Record) -> AutoChoice {
        let Some(profile) = record.provider_profile.as_ref() else {
            return AutoChoice::unavailable("benchmark unavailable");
        };
        match profile.fit_resources(self.gpu, self.ram, self.limits.hybrid, |tokens, v, r|
            self.adjust(app, model, record, profile, tokens, v, r)) {
            Some(tokens) => AutoChoice::chosen(tokens, "measured", "largest speed-approved measured context fitting RAM and VRAM"),
            None => AutoChoice::unavailable("no speed-approved measured context fits RAM and VRAM budgets"),
        }
    }

    pub(super) fn preview(&self, app: &App, model: &str, record: &benchmark::Record,
        point: &benchmark::ProviderPoint) -> serde_json::Value {
        let Some(profile) = record.provider_profile.as_ref() else { return serde_json::Value::Null; };
        let measured = point.resource_bytes(self.limits.hybrid);
        let tokens = point.sample.context_tokens;
        let adjusted = measured.map(|(v, r)| self.adjust(app, model, record, profile, tokens, v, r));
        let rejected = adjusted.is_some_and(|(v,r)| v == u64::MAX || r == u64::MAX);
        let demand = adjusted.filter(|(v,r)| *v != u64::MAX && *r != u64::MAX);
        serde_json::json!({
            "source": "measured", "context_tokens": tokens,
            "total_bytes_excluding_unknown_kv": demand.map(|(v,_)| v),
            "required_vram_bytes": demand.map(|(v,_)| v),
            "required_ram_bytes": demand.map(|(_,r)| r),
            "ram_available_bytes": self.ram, "best_gpu_vram_available_bytes": self.gpu,
            "kv_included": measured.is_some(),
            "runtime_adjusted": demand != measured && demand.is_some(), "runtime_rejected": rejected,
            "speed_approved": profile.speed_approved(point),
            "vram_shortfall_bytes": demand.map(|(v,_)| v.saturating_sub(self.gpu)),
            "ram_shortfall_bytes": demand.map(|(_,r)| r.saturating_sub(self.ram)),
            "resource_limits": self.limits
        })
    }
}

pub(super) struct Models {
    data: PathBuf,
    state: Mutex<engine::State>,
    capabilities: Mutex<gguf::CapabilityCache>,
    performance: Mutex<watchdog::Watchdog>,
}

impl Models {
    pub(super) fn new(data: PathBuf) -> Self {
        Self {
            data,
            state: Mutex::default(),
            capabilities: Mutex::default(),
            performance: Mutex::default(),
        }
    }

    // Only locally configured executables are used in compute mode.
    pub(super) fn start_configured(&self) -> io::Result<()> {
        self.start_configured_if(|| true)
    }

    /// Check the epoch while holding the same provider lock used by host
    /// shutdown. A late blocking worker must not restart a stopped host.
    pub(super) fn start_configured_if(&self, allowed: impl FnOnce() -> bool) -> io::Result<()> {
        let settings = engine::Settings::load(&self.data)?;
        let mut state = self.state.lock().map_err(|error| io::Error::other(error.to_string()))?;
        if !allowed() { return Err(io::Error::other("Engine start no longer authorized")); }
        state.confirmed_stopped().map_err(io::Error::other)?;
        state.start(&settings, &self.data).map_err(|(_, message)| io::Error::other(message))
    }

    pub(super) fn stop_managed(&self) -> io::Result<()> {
        self.state.lock().map_err(|error| io::Error::other(error.to_string()))?.stop_managed()
    }

    pub(super) fn shutdown(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.stop();
        }
    }

    pub(super) fn endpoint(&self) -> Option<String> {
        self.state.lock().ok()?.endpoint()
    }

    // All mutating callers hold a reservation in Lyra's task snapshot or
    // context_admission. The upstream server is one runner, not a model pool.
    pub(super) fn prepare(&self, app: &App, provider: &PiProvider, model: &str, tokens: u32) -> Result<bool, String> {
        let options = app.strata_benchmarks.get(model).map_err(|error| error.to_string())?.strata_load_options;
        let settings = engine::Settings::load(&self.data).map_err(|error| error.to_string())?;
        {
            let mut state = self.state.lock().map_err(|error| error.to_string())?;
            if !pin_allows(state.pinned.as_ref(), model, tokens) {
                return Err("Unpin the current RustingStrata model before replacing it or changing its context".into());
            }
            state.configure_load_options(&settings, &self.data, provider, &options, || app.task.borrow().closed())?;
        }
        // Open the log after configure_load_options: it can restart the
        // engine and truncate the previous process's log.
        let backend = ModelRef::parse(model)?.backend_id(Some(tokens))?;
        let probe = self.performance_probe(&backend);
        let result = provider.prepare_model(model, tokens, &engine::api_load_options(&options));
        let failure = probe.and_then(watchdog::Probe::warmup_error);
        if failure.is_some() || result.is_ok() {
            let mut state = self.state.lock().map_err(|error| error.to_string())?;
            if let Some(error) = state.note_warmup_result(model, tokens, result.as_ref().is_ok_and(|reused| *reused), failure) {
                return Err(error);
            }
        }
        result
    }

    // Watchdog identity includes the exact model/context, server endpoint,
    // manual options and calibration revision. No threshold is model-specific.
    pub(super) fn performance_plan(&self, app: &App, provider: &PiProvider, model: &str, tokens: u32, reused: bool)
        -> Option<(String,Option<watchdog::Incident>)> {
        let settings=engine::Settings::load(&self.data).ok()?;
        if !settings.performance_recovery() { return None; }
        let record=app.strata_benchmarks.get(model).ok()?;
        let key=serde_json::json!([model,tokens,provider.base_url,settings.tuning_identity(),record.strata_profile_options()]).to_string();
        let incident=self.performance.lock().ok()?.take(&key,reused,self.pinned(),std::time::Instant::now());
        Some((key,incident))
    }

    pub(super) fn performance_probe(&self, backend: &str) -> Option<watchdog::Probe> {
        watchdog::Probe::open(&self.data.join("logs/rustingstrata.log"),backend)
    }

    pub(super) fn performance_observe(&self,key:&str,probe:watchdog::Probe)->Option<watchdog::Observation>{
        let sample=probe.finish()?;
        self.performance.lock().ok()?.observe(key,sample,std::time::Instant::now())
    }

    pub(super) fn performance_reloaded(&self,key:&str,incident:watchdog::Incident){
        if let Ok(mut watchdog)=self.performance.lock(){watchdog.reloaded(key,incident,std::time::Instant::now());}
    }

    // Only the paired inference reservation may call this, before submitting
    // a new round. Never stop the process, unpin, cancel a live request or
    // change the selected model/context/options.
    pub(super) fn recover_performance(&self, app:&App, provider:&PiProvider, model:&str, tokens:u32,
        allowed:impl Fn()->bool)->Result<bool,String>{
        let target=ModelRef::parse(model)?;
        {
            let mut state=self.state.lock().map_err(|e|e.to_string())?;
            if state.pinned.is_some()||!allowed()||app.task.borrow().closed(){return Ok(false);}
            let endpoint=state.endpoint().ok_or("RustingStrata is not running")?;
            if provider.base_url!=format!("{endpoint}/v1"){return Ok(false);}
            let stats=provider.strata_stats()?;
            if stats.resident()!=Some(target.id)||stats.ctx!=tokens||stats.slots!=1{return Ok(false);}
            provider.ensure_strata_idle(&stats)?;
            if !allowed()||app.task.borrow().closed(){return Ok(false);}
            if !provider.strata_unload()?{return Ok(false);}
            let actual=provider.strata_stats()?;
            if actual.loading||actual.busy!=0||actual.resident().is_some(){
                return Err("RustingStrata did not confirm an unloaded runner".into());
            }
            provider.ensure_strata_idle(&actual)?;
        }
        if !allowed()||app.task.borrow().closed(){return Ok(false);}
        self.prepare(app,provider,model,tokens)?;
        Ok(true)
    }

    // The operation holds the same exclusive reservation as model loads and
    // benchmark isolation. Manual MTP/chunk values are dropped only on success.
    fn calibrate(&self, app: &App, provider: &PiProvider, model: &str, tokens: u32) -> Result<bool, String> {
        let record = app.strata_benchmarks.get(model).map_err(|e| e.to_string())?;
        let settings = engine::Settings::load(&self.data).map_err(|e| e.to_string())?;
        settings.check_calibration_args()?;
        let mut options = record.strata_load_options;
        if options.contains_key("draft_model") || options.get("parallel").and_then(serde_json::Value::as_u64).unwrap_or(1) > 1 {
            return Err("Calibration requires a single slot and the built-in draft head; remove the external draft model first.".into());
        }
        options.remove("chunk");
        options.remove("mtp");
        {
            let mut state = self.state.lock().map_err(|e| e.to_string())?;
            if state.pinned.is_some() { return Err("Unpin RustingStrata before calibration".into()); }
            state.configure_load_options(&settings, &self.data, provider, &options, || app.task.borrow().closed())?;
            // Native calibration may mutate chunk/MTP even on an error. Force
            // the next preparation to rebuild the baseline rather than leak it.
            state.mark_calibration_options();
        }
        // Invalidate prior Auto profile identity before invoking a mutating
        // upstream operation. Keep historical benchmark measurements intact.
        app.strata_benchmarks.note_strata_calibration_attempt(model.to_owned()).map_err(|e| e.to_string())?;
        if let Err(error) = provider.calibrate_model(model, tokens, &engine::api_load_options(&options)) {
            // HTTP cancellation/timeout is not cancellation of RS calibration.
            // Terminate only our managed process, under the reservation.
            let mut state = self.state.lock().map_err(|e| format!("{error}; cleanup: {e}"))?;
            return match state.stop_managed() {
                Ok(()) => Err(error),
                Err(cleanup) => Err(format!("{error}; calibration cleanup failed: {cleanup}")),
            };
        }
        app.strata_benchmarks.set_strata_settings(model.to_owned(), record.context_tokens, options).map_err(|e| e.to_string())?;
        Ok(true)
    }

    // Only the managed RS process is used by Lyra. A starting or
    // unresponsive process is not proof of an empty GPU.
    pub(super) fn confirmed_stopped(&self) -> Result<bool, String> {
        self.state.lock().map_err(|error| error.to_string())?.confirmed_stopped()
    }

    pub(super) fn benchmark_resident(&self, app: &App) -> Result<Option<String>, String> {
        if self.confirmed_stopped()? {
            return Ok(None);
        }
        let provider = Provider::RustingStrata.pi(Some(app))?;
        let stats = provider.strata_stats()?;
        provider.ensure_strata_idle(&stats)?;
        // An idle, unloaded runner has freed its model memory even though RS
        // remembers its identity. RS cold profiles still use empty_for_profile
        // to reset server options and discard that identity.
        Ok(stats.resident().map(|name| format!("rustingstrata::{name}")))
    }

    pub(super) fn pinned(&self) -> bool {
        self.state.lock().map(|mut state| {
            let _ = state.endpoint();
            state.pinned.is_some()
        }).unwrap_or(true)
    }

    pub(super) fn residency(&self, provider: &PiProvider) -> Result<Residency, String> {
        let stats = provider.strata_stats()?;
        let state = self.state.lock().map_err(|error| error.to_string())?;
        let model = stats.resident().map(|id| format!("rustingstrata::{id}"));
        let pinned = model.as_ref().is_some_and(|name| state.pinned.as_ref()
            .is_some_and(|(target, tokens)| target == name && *tokens == stats.ctx));
        drop(state);
        let calibration = if !stats.loading && stats.busy == 0 {
            stats.resident().and_then(|id| provider.strata_calibration_options(id))
        } else { None };
        Ok(Residency {
            context_tokens: model.as_ref().map(|_| stats.ctx),
            model, pinned, loading: stats.loading, busy: stats.busy,
            slots: stats.slots, device_vram: stats.vram,
            supports_unload: true,
            backend: stats.resident().filter(|_| !stats.backend.is_empty()).map(|_| stats.backend.clone()),
            calibrated: calibration.as_ref().and_then(|v| v["calibrated"].as_bool()),
            calibration_chunk: calibration.as_ref().and_then(|v| v["chunk"].as_u64()),
            calibration_mtp: calibration.as_ref().and_then(|v| v["mtp"].as_u64()),
        })
    }

    pub(super) fn change_model(&self, app: &App, model: &str, action: ModelAction, tokens: Option<u32>) -> Result<bool, String> {
        let target = ModelRef::parse(model)?;
        if target.provider != Provider::RustingStrata { return Err("Wrong provider".into()); }
        let provider = Provider::RustingStrata.pi(Some(app))?;
        let stats = provider.strata_stats()?;
        provider.ensure_strata_idle(&stats)?;
        if matches!(action, ModelAction::Calibrate) {
            return self.calibrate(app, &provider, model, tokens.ok_or("Choose a context for calibration")?);
        }
        if matches!(action, ModelAction::Unload) {
            if stats.resident() != Some(target.id) {
                return Err("The selected RustingStrata model is no longer resident".into());
            }
            {
                let mut state = self.state.lock().map_err(|error| error.to_string())?;
                // Recheck the live engine and selected runner before unloading.
                // Lyra reservations prevent concurrent Lyra work; direct external clients
                // are not coordinated with this reservation.
                let endpoint = state.endpoint().ok_or("RustingStrata is not running")?;
                if provider.base_url != format!("{endpoint}/v1") {
                    return Err("RustingStrata endpoint changed before unload".into());
                }
                let current = provider.strata_stats()?;
                if current.resident() != Some(target.id) {
                    return Err("The selected RustingStrata model is no longer resident".into());
                }
                provider.ensure_strata_idle(&current)?;
                if app.task.borrow().closed() { return Err("Lyra is shutting down".into()); }
                if provider.strata_unload()? {
                    let actual = provider.strata_stats()?;
                    if actual.loading || actual.busy != 0 || actual.resident().is_some() {
                        return Err("RustingStrata did not confirm an unloaded runner".into());
                    }
                    provider.ensure_strata_idle(&actual)?;
                    state.pinned = None;
                    // Keep the process, its endpoint and tracked load overrides.
                    return Ok(true);
                }
                // Only an explicitly unsupported route permits the legacy
                // restart. Recheck after the request before terminating.
                let current = provider.strata_stats()?;
                if current.resident() != Some(target.id) {
                    return Err("The selected RustingStrata model is no longer resident".into());
                }
                provider.ensure_strata_idle(&current)?;
                if app.task.borrow().closed() { return Err("Lyra is shutting down".into()); }
                let settings = engine::Settings::load(&self.data).map_err(|error| error.to_string())?;
                state.restart_empty(&settings, &self.data, || app.task.borrow().closed())?;
            }
            let replacement = Provider::RustingStrata.pi(Some(app))?;
            let actual = replacement.strata_stats()?;
            if actual.loading || actual.busy != 0 || actual.resident().is_some() {
                return Err("RustingStrata restarted but did not confirm an empty runner".into());
            }
            return Ok(true);
        }
        if action.uses_context() {
            let tokens = tokens.ok_or("RustingStrata requires a selected context for load/pin")?;
            if matches!(action, ModelAction::Pin) && app.strata_benchmarks.get(model)
                .map_err(|error| error.to_string())?.strata_load_options.get("auto_unload")
                .and_then(serde_json::Value::as_u64).unwrap_or(0) > 0 {
                return Err("Disable RustingStrata auto-unload before pinning this model".into());
            }
            self.prepare(app, &provider, model, tokens)?;
            let mut state = self.state.lock().map_err(|error| error.to_string())?;
            if matches!(action, ModelAction::Pin) { state.pinned = Some((model.to_owned(), tokens)); }
            return Ok(true);
        }
        // Unpin only the requested model, even if an external client has
        // changed the resident model. Unpinning never stops the engine.
        let mut state = self.state.lock().map_err(|error| error.to_string())?;
        if state.pinned.as_ref().is_some_and(|(name, _)| name == model) {
            state.pinned = None;
            return Ok(true);
        }
        Ok(stats.resident() == Some(target.id))
    }

    // Profiles are valid only for the same local GGUF, engine executable,
    // GPU/driver and stable upstream load options. Unknown external files
    // remain usable with manual windows, not automatic memory admission.
    // Only inspect a uniquely identified local file matching the live inventory.
    // External/unresolved files and unreadable metadata are unknown, not unsupported.
    // One resolver for all local GGUF metadata. Keep it scoped to the current
    // operation: file links and engine options may change outside Lyra.
    fn local_catalog(&self) -> Result<(engine::Settings, PathBuf, Vec<Model>), String> {
        let settings = engine::Settings::load(&self.data).map_err(|error| error.to_string())?;
        let directory = settings.models_directory();
        let files = ModelFiles { directory: directory.clone(), sources: BTreeMap::new() };
        let mut models = Vec::new();
        files.read_models(&directory, 0, &mut models).map_err(|error| error.to_string())?;
        Ok((settings, directory, models))
    }

    pub(super) fn thinking_capability(&self, provider: &PiProvider, model: &str) -> ThinkingCapability {
        let find = || -> Result<PathBuf, String> {
            let (_, directory, models) = self.local_catalog()?;
            let file = local_gguf(model, &directory, &models)?;
            let inventory = provider.strata_inventory()?;
            let bytes = thinking_gguf_bytes(&directory, &file)?;
            verify_gguf_bytes(&inventory, model, &directory, &file, bytes)?;
            Ok(file.path)
        };
        let Ok(path) = find() else { return ThinkingCapability::Unknown; };
        self.capabilities.lock().map(|mut cache| cache.thinking(&path)).unwrap_or_default()
    }

    pub(super) fn comparison_weights(&self, model: &str) -> serde_json::Value {
        let lookup = || -> Result<_, String> {
            let (_, directory, models) = self.local_catalog()?;
            let file = local_gguf(model, &directory, &models)?;
            let digest = file.path.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_prefix("sha256-"))
                .filter(|value| is_digest(value)).map(str::to_owned);
            Ok((digest, thinking_gguf_bytes(&directory, &file)?))
        };
        match lookup() {
            Ok((digest, bytes)) => serde_json::json!({"blob_sha256":digest,"bytes":bytes,"digest_source":"ollama_blob_filename_if_linked"}),
            Err(_) => serde_json::Value::Null,
        }
    }

    pub(super) fn profile_identity(&self, app: &App, provider: &PiProvider, model: &str, gpus: &[crate::telemetry::Gpu]) -> Result<(String, u64), String> {
        let (settings, directory, models) = self.local_catalog()?;
        let inventory = provider.strata_inventory()?;
        let executable = file_fingerprint(&settings.executable_path().ok_or("Engine executable unavailable")?)?;
        let baseline = self.state.lock().map_err(|error| error.to_string())?.baseline_options()
            .unwrap_or_else(|| inventory["options"].clone());
        let options = app.strata_benchmarks.get(model).map_err(|error| error.to_string())?.strata_profile_options();
        profile_identity_for(model, gpus, &directory, &models, &inventory, &executable, &baseline, &settings.tuning_identity(), &options)
    }

    // Global inspect compares many models. Discover the directory, executable
    // and live inventory once, not once per candidate. Dispatch still rechecks.
    pub(super) fn profile_identities(&self, app: &App, provider: &PiProvider, names: &[String], gpus: &[crate::telemetry::Gpu]) -> BTreeMap<String, String> {
        let read = || -> Result<BTreeMap<String, String>, String> {
            let (settings, directory, models) = self.local_catalog()?;
            let inventory = provider.strata_inventory()?;
            let executable = file_fingerprint(&settings.executable_path().ok_or("Engine executable unavailable")?)?;
            let baseline = self.state.lock().map_err(|error| error.to_string())?.baseline_options()
                .unwrap_or_else(|| inventory["options"].clone());
            let tuning = settings.tuning_identity();
            Ok(names.iter().filter_map(|name| {
                let options = app.strata_benchmarks.get(name).ok()?.strata_profile_options();
                profile_identity_for(name, gpus, &directory, &models, &inventory, &executable, &baseline, &tuning, &options)
                    .ok().map(|(identity, _)| (name.clone(), identity))
            }).collect())
        };
        read().unwrap_or_default()
    }

    // Read-only assessment shared by admission and previews. Only credit
    // resident memory when its measurement matches the current profile identity.
    pub(super) fn context_budget(&self, app: &App, model: &str, gpus: &[telemetry::Gpu],
        ram: Option<&telemetry::Memory>, record: &benchmark::Record,
    ) -> Result<ContextBudget, AutoChoice> {
        let unavailable = |reason| AutoChoice::unavailable(reason);
        let provider = Provider::RustingStrata.pi(Some(app)).map_err(|_| unavailable("RustingStrata is offline"))?;
        let stats = provider.strata_stats().map_err(|_| unavailable("RustingStrata residency unavailable"))?;
        if stats.loading || stats.busy != 0 { return Err(unavailable("RustingStrata is busy")); }
        if stats.resident().is_some() && !matches!(stats.backend.as_str(), "cuda" | "vulkan") {
            return Err(unavailable("GPU backend not confirmed; use a manual window"));
        }
        if self.pinned() {
            return Err(if stats.resident().is_some_and(|id| model == format!("rustingstrata::{id}")) {
                AutoChoice::chosen(stats.ctx, "pinned", "reuse pinned context")
            } else { unavailable("unpin the current RustingStrata model") });
        }
        let profile = record.provider_profile.as_ref().ok_or_else(|| unavailable("run the quick or full benchmark to measure context windows"))?;
        if !profile.points.iter().any(|point| point.comparable_generation_rate().is_some()) {
            return Err(unavailable("No comparable short speed probes recorded; inspect the context profile stop reason"));
        }
        // One operation-scoped live catalog/inventory snapshot is sufficient
        // to validate the requested and currently resident profiles together.
        // Never reuse this snapshot across admissions or engine restarts.
        let resident_name=stats.resident().map(|id|format!("rustingstrata::{id}"));
        let mut names=vec![model.to_owned()];
        if let Some(resident)=resident_name.as_ref().filter(|name|name.as_str()!=model){
            names.push(resident.clone());
        }
        let identities=self.profile_identities(app,&provider,&names,gpus);
        let identity=identities.get(model).ok_or_else(||unavailable("model or GPU identity unavailable"))?;
        if identity != &profile.identity { return Err(unavailable("profile identity changed; rerun benchmark")); }
        let [gpu] = gpus else { return Err(unavailable("single GPU telemetry required")); };
        let vram = gpu.vram.as_ref().ok_or_else(|| unavailable("GPU memory telemetry unavailable"))?;
        let reclaim = stats.resident().and_then(|id| {
            let resident = format!("rustingstrata::{id}");
            if resident == model {
                return profile.points.iter().find(|p| p.sample.context_tokens == stats.ctx)
                    .and_then(|p| p.resident_gpu_bytes);
            }
            let saved = app.strata_benchmarks.get(&resident).ok()?.provider_profile?;
            let identity = identities.get(&resident)?;
            if &saved.identity != identity { return None; }
            saved.points.iter().find(|p| p.sample.context_tokens == stats.ctx)
                .and_then(|p| p.resident_gpu_bytes)
        }).unwrap_or(0);
        let limits = app.resources.limits();
        let ram = ram.map(|ram| limits.ram_budget(ram.total, ram.used))
            .ok_or_else(|| unavailable("RAM telemetry unavailable"))?;
        let gpu = context::gpu_budget(limits.vram_available(vram.total, vram.used, reclaim), 1);
        Ok(ContextBudget { gpu, ram, limits })
    }

    pub(super) fn auto_context(&self, app: &App, model: &str, gpus: &[telemetry::Gpu]) -> AutoChoice {
        let Ok(record) = app.strata_benchmarks.get(model) else { return AutoChoice::unavailable("benchmark unavailable"); };
        let ram = telemetry::system_memory();
        match self.context_budget(app, model, gpus, ram.as_ref(), &record) {
            Ok(budget) => budget.choose(app, model, &record),
            Err(choice) => choice,
        }
    }

    /// Called only under the physical generation reservation. Unlike cold
    /// benchmarking, generation needs free model memory, not a reset server
    /// identity or a baseline option set. Preserve the running engine and
    /// its endpoint on versions with native unload.
    pub(super) fn release_for_generation(&self,app:&App)->Result<(),ReleaseError>{
        let state_error=|e:String|(Failure::StrataState,e);
        let busy_error=|e:String|(Failure::StrataBusy,e);
        if self.confirmed_stopped().map_err(state_error)?{return Ok(())}
        let provider=Provider::RustingStrata.pi(Some(app)).map_err(state_error)?;
        let mut state=self.state.lock().map_err(|e|state_error(e.to_string()))?;
        if state.confirmed_stopped().map_err(state_error)?{return Ok(())}
        if state.pinned.is_some(){return Err((Failure::PinnedStrata,"Unpin RustingStrata before generation".into()))}
        let endpoint=state.endpoint().ok_or_else(||state_error("RustingStrata is not ready".into()))?;
        if provider.base_url!=format!("{endpoint}/v1"){return Err(state_error("RustingStrata endpoint changed".into()))}
        // A completed Lyra inference can still be releasing an upstream slot.
        // Wait briefly rather than failing on a transient loading/busy count.
        let deadline=std::time::Instant::now()+std::time::Duration::from_secs(10);
        let stats=loop{
            if app.task.borrow().closed(){return Err((Failure::Admission,"Compute is stopping".into()))}
            let stats=provider.strata_stats().map_err(state_error)?;
            if !stats.loading&&stats.busy==0{break stats}
            if std::time::Instant::now()>=deadline{return Err(busy_error("RustingStrata is still loading or generating".into()))}
            std::thread::sleep(std::time::Duration::from_millis(250));
        };
        provider.ensure_strata_idle(&stats).map_err(busy_error)?;
        if app.task.borrow().closed(){return Err((Failure::Admission,"Compute is stopping".into()))}
        let legacy=needs_legacy_generation_restart(&stats,||provider.strata_unload(),||{
            let actual=provider.strata_stats()?;
            if actual.loading||actual.busy!=0||actual.resident().is_some(){return Err("RustingStrata did not confirm an unloaded runner".into())}
            provider.ensure_strata_idle(&actual)
        })?;
        if !legacy{return Ok(())}
        // Older versions only: verify the same resident and queue again
        // before terminating the managed child. Never kill on an API error.
        let current=provider.strata_stats().map_err(state_error)?;
        if current.model!=stats.model||current.ctx!=stats.ctx||current.unloaded!=stats.unloaded{
            return Err(busy_error("RustingStrata runner changed before legacy restart".into()))
        }
        provider.ensure_strata_idle(&current).map_err(busy_error)?;
        if app.task.borrow().closed(){return Err((Failure::Admission,"Compute is stopping".into()))}
        let settings=engine::Settings::load(&self.data).map_err(|e|(Failure::StrataRestart,e.to_string()))?;
        state.restart_empty(&settings,&self.data,||app.task.borrow().closed()).map_err(|e|(Failure::StrataRestart,e))?;
        drop(state);
        let actual=self.benchmark_resident(app).map_err(|e|(Failure::StrataVerify,e))?;
        if actual.is_some(){return Err((Failure::StrataVerify,"Legacy RustingStrata restart did not release its model".into()))}
        Ok(())
    }

    pub(super) fn empty_for_profile(&self, app: &App) -> Result<PiProvider, String> {
        let provider = Provider::RustingStrata.pi(Some(app))?;
        let stats = provider.strata_stats()?;
        provider.ensure_strata_idle(&stats)?;
        let mut state = self.state.lock().map_err(|error| error.to_string())?;
        if state.pinned.is_some() { return Err("Unpin RustingStrata before profiling".into()); }
        if stats.resident().is_some() || stats.unloaded {
            let settings = engine::Settings::load(&self.data).map_err(|error| error.to_string())?;
            state.restart_empty(&settings, &self.data, || app.task.borrow().closed())?;
        }
        drop(state);
        let replacement = Provider::RustingStrata.pi(Some(app))?;
        let actual = replacement.strata_stats()?;
        if actual.loading || actual.busy != 0 || actual.resident().is_some() || actual.unloaded {
            return Err("Cannot confirm an empty RustingStrata engine".into());
        }
        Ok(replacement)
    }

    pub(super) fn imported_model_labels(&self) -> io::Result<BTreeMap<String, String>> {
        let _access = self.state.lock().map_err(|error| io::Error::other(error.to_string()))?;
        let files = ModelFiles {
            directory: engine::Settings::load(&self.data)?.models_directory(),
            sources: BTreeMap::new(),
        };
        let mut models = Vec::new();
        files.read_models(&files.directory, 0, &mut models)?;
        Ok(models.into_iter().filter_map(|model| {
            Some((format!("rustingstrata::{}", model.name), model.ollama_model?))
        }).collect())
    }
}

pub(super) async fn run_benchmark_model(app: &Arc<App>, model: &str, quick: bool) -> Result<(), String> {
    let store = app.clone();
    let name = model.to_owned();
    let tokens = tokio::task::spawn_blocking(move || Provider::RustingStrata.context_preference(&store, &name, None))
        .await.map_err(|error| error.to_string())??;
    benchmarks::run(app, model, quick, tokens).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionRequest {
    model: String,
    action: ModelAction,
}

async fn model_action(State(app): State<Arc<App>>, headers: HeaderMap, Json(request): Json<ActionRequest>) -> Result<StatusCode, HttpError> {
    local_dashboard(&app, &headers)?;
    if ModelRef::parse(&request.model).map_err(|error| (StatusCode::BAD_REQUEST, error))?.provider != Provider::RustingStrata {
        return Err((StatusCode::BAD_REQUEST, "Выбери модель RustingStrata.".into()));
    }
    let operation = super::models::start_model_action(app, request.model, request.action, None, None).await?;
    if matches!(request.action, ModelAction::Unload) {
        // Report restart failures directly to the dashboard, not just in the snapshot.
        operation.await.map_err(storage_error)?.map_err(|error| (StatusCode::CONFLICT, error))?;
        return Ok(StatusCode::NO_CONTENT);
    }
    Ok(StatusCode::ACCEPTED)
}

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/model/rustingstrata", get(list))
        .route("/model/rustingstrata/action", post(model_action))
        .route("/model/rustingstrata/connect", post(connect))
        .route("/model/rustingstrata/disconnect", post(disconnect))
        .merge(engine::routes())
        .merge(benchmarks::routes())
}

async fn list(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Catalog>, HttpError> {
    local_dashboard(&app, &headers)?;
    catalog_task(app, false, |_| Ok(())).await
}

#[derive(Deserialize)]
struct Selection {
    model: String,
}

async fn connect(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(selection): Json<Selection>,
) -> Result<Json<Catalog>, HttpError> {
    local_dashboard(&app, &headers)?;
    catalog_task(app, true, move |catalog| catalog.connect(&selection.model)).await
}

async fn disconnect(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(selection): Json<Selection>,
) -> Result<Json<Catalog>, HttpError> {
    local_dashboard(&app, &headers)?;
    catalog_task(app, true, move |catalog| catalog.disconnect(&selection.model)).await
}

fn local_dashboard(app: &App, headers: &HeaderMap) -> Result<(), HttpError> {
    if headers
        .get(header::HOST)
        .is_some_and(|host| host == app.host.as_str())
    {
        return Ok(());
    }
    Err((
        StatusCode::FORBIDDEN,
        "Управление файлами моделей доступно в локальной панели Lyra.".into(),
    ))
}

async fn catalog_task(
    app: Arc<App>,
    mutation: bool,
    action: impl FnOnce(&ModelFiles) -> Result<(), HttpError> + Send + 'static,
) -> Result<Json<Catalog>, HttpError> {
    let _admission = if mutation { Some(app.context_admission.lock().await) } else { None };
    if mutation && app.other_scope_busy() { return Err((StatusCode::CONFLICT, "The other Lyra workspace is busy".into())); }
    let store = app.clone();
    let (before, catalog) = tokio::task::spawn_blocking(move || {
        let models = &store.strata_models;
        let _access = models.state.lock().map_err(storage_error)?;
        let settings = engine::Settings::load(&models.data).map_err(storage_error)?;
        let files = ModelFiles::discover(settings.models_directory()).map_err(storage_error)?;
        let before = if mutation { Some(files.catalog().map_err(storage_error)?) } else { None };
        action(&files)?;
        let catalog = files.catalog().map_err(storage_error)?;
        Ok::<_, HttpError>((before, catalog))
    })
    .await
    .map_err(storage_error)??;
    if let Some(before) = before {
        // Do not acquire catalog_cache while holding the engine state lock:
        // metrics refreshes acquire those locks in the opposite order.
        let names = |catalog: &Catalog| catalog.models.iter()
            .map(|model| format!("rustingstrata::{}", model.name))
            .filter(|name| crate::server::providers::ModelRef::parse(name).is_ok())
            .collect::<Vec<_>>();
        let old = names(&before);
        let new = names(&catalog);
        let labels = catalog.models.iter().filter_map(|model| {
            Some((format!("rustingstrata::{}", model.name), model.ollama_model.clone()?))
        }).collect();
        app.catalog_cache.lock().await.apply_strata_file_change(&old, &new, labels);
    }
    Ok(Json(catalog))
}

fn storage_error(error: impl std::fmt::Display) -> HttpError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Ошибка каталога моделей: {error}"),
    )
}

#[derive(Serialize)]
struct Catalog {
    directory: PathBuf,
    models: Vec<Model>,
    available: Vec<Source>,
}

#[derive(Serialize)]
struct Model {
    name: String,
    file: PathBuf,
    ollama_model: Option<String>,
    size_bytes: Option<u64>,
    status: LinkStatus,
    can_reconnect: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum LinkStatus {
    Ready,
    Missing,
    Changed,
    SourceMissing,
}

#[derive(Serialize)]
struct Source {
    name: String,
    size_bytes: u64,
}

struct ModelFiles {
    directory: PathBuf,
    sources: BTreeMap<String, Weights>,
}

impl ModelFiles {
    fn discover(directory: PathBuf) -> io::Result<Self> {
        let home = std::env::home_dir().unwrap_or_else(std::env::temp_dir);
        let ollama = std::env::var_os("OLLAMA_MODELS")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".ollama/models"));
        Ok(Self {
            directory,
            sources: ollama_sources(&std::path::absolute(ollama)?)?,
        })
    }

    fn catalog(&self) -> io::Result<Catalog> {
        let mut models = Vec::new();
        self.read_models(&self.directory, 0, &mut models)?;
        models.sort_by_cached_key(|model| (model.name.to_lowercase(), model.file.clone()));
        let available = self
            .sources
            .iter()
            .filter(|(name, _)| {
                !models
                    .iter()
                    .any(|model| model.ollama_model.as_ref() == Some(name))
            })
            .map(|(name, weights)| Source {
                name: name.clone(),
                size_bytes: weights.size,
            })
            .collect();
        Ok(Catalog {
            directory: self.directory.clone(),
            models,
            available,
        })
    }

    fn read_models(
        &self,
        directory: &Path,
        depth: usize,
        models: &mut Vec<Model>,
    ) -> io::Result<()> {
        for entry in entries(directory)? {
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() && !kind.is_symlink() && depth < 8 {
                self.read_models(&path, depth + 1, models)?;
            }
            let Some(filename) = entry.file_name().into_string().ok() else {
                continue;
            };
            let Some((name, extension)) = filename.rsplit_once('.') else {
                continue;
            };
            if !extension.eq_ignore_ascii_case("gguf") {
                continue;
            }
            let size_bytes = path
                .metadata()
                .ok()
                .filter(|meta| meta.is_file())
                .map(|meta| meta.len());
            let file = path
                .strip_prefix(&self.directory)
                .unwrap_or(&path)
                .to_owned();
            let source = match depth {
                0 => source_name(&filename),
                1 => directory.file_name().and_then(|part| part.to_str())
                    .and_then(|folder| source_name(&format!("{folder}.gguf")))
                    .filter(|model| friendly_filename(model) == filename),
                _ => None,
            };
            if let Some(source) = source
                && let Some(target) = managed_target(&path)
            {
                let current = self.sources.get(&source);
                let status = match current {
                    Some(weights) if target != weights.path => LinkStatus::Changed,
                    _ if size_bytes.is_none() => LinkStatus::Missing,
                    None => LinkStatus::SourceMissing,
                    _ => LinkStatus::Ready,
                };
                models.push(Model {
                    name: name.into(),
                    file,
                    ollama_model: Some(source),
                    size_bytes,
                    can_reconnect: current.is_some() && !matches!(status, LinkStatus::Ready),
                    status,
                });
            } else if size_bytes.is_some() {
                models.push(Model {
                    name: name.into(),
                    file,
                    ollama_model: None,
                    size_bytes,
                    status: LinkStatus::Ready,
                    can_reconnect: false,
                });
            }
        }
        Ok(())
    }

    fn connect(&self, model: &str) -> Result<(), HttpError> {
        let weights = self.sources.get(model).ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                "В хранилище Ollama нет доступного GGUF для этой модели.".into(),
            )
        })?;
        let link = self.link_path(model)?;
        let parent = link.parent().expect("model link parent");
        fs::create_dir_all(parent).map_err(storage_error)?;
        match fs::symlink_metadata(&link) {
            Ok(_) => {
                let old_target = managed_target(&link).ok_or_else(|| {
                    (
                        StatusCode::CONFLICT,
                        "Это имя уже занято файлом в RustingStrata.".into(),
                    )
                })?;
                if old_target == weights.path {
                    return Ok(());
                }
                let staging = tempfile::tempdir_in(&self.directory).map_err(storage_error)?;
                let replacement = staging.path().join("link");
                create_file_link(&weights.path, &replacement).map_err(link_error)?;
                fs::rename(replacement, link).map_err(storage_error)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut models = Vec::new();
                self.read_models(&self.directory, 0, &mut models).map_err(storage_error)?;
                if models.iter().any(|model| link.file_stem().and_then(|part| part.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case(&model.name)))
                {
                    return Err((StatusCode::CONFLICT, "В RustingStrata уже есть модель с таким именем.".into()));
                }
                create_file_link(&weights.path, &link).map_err(link_error)
            }
            Err(error) => Err(storage_error(error)),
        }
    }

    fn disconnect(&self, model: &str) -> Result<(), HttpError> {
        let link = self.link_path(model)?;
        match fs::symlink_metadata(&link) {
            Ok(_) if managed_target(&link).is_some() => {
                fs::remove_file(link).map_err(storage_error)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Ok(_) => Err((
                StatusCode::CONFLICT,
                "Lyra может удалить только созданную ею ссылку.".into(),
            )),
            Err(error) => Err(storage_error(error)),
        }
    }

    fn link_path(&self, model: &str) -> Result<PathBuf, HttpError> {
        if model.len() > 225 || crate::model_name(model).is_err() {
            return Err((
                StatusCode::BAD_REQUEST,
                "Недопустимое имя модели Ollama.".into(),
            ));
        }
        let legacy = self.directory.join(link_name(model));
        match fs::symlink_metadata(&legacy) {
            Ok(_) => return Ok(legacy),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(storage_error(error)),
        }
        let folder = legacy.with_extension("");
        match fs::symlink_metadata(&folder) {
            Ok(meta) if !meta.is_dir() || meta.file_type().is_symlink() => {
                return Err((StatusCode::CONFLICT, "Имя папки импорта уже занято.".into()));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(storage_error(error)),
        }
        Ok(folder.join(friendly_filename(model)))
    }
}

fn friendly_filename(model: &str) -> String {
    format!("{}.gguf", model.replace(['/', ':'], "-"))
}

fn link_name(model: &str) -> String {
    format!(
        "{LINK_PREFIX}{}.gguf",
        model.replace('/', "+").replace(':', "~")
    )
}

fn source_name(filename: &str) -> Option<String> {
    let name = filename
        .strip_prefix(LINK_PREFIX)?
        .strip_suffix(".gguf")?
        .replace('+', "/")
        .replace('~', ":");
    crate::model_name(&name).ok()?;
    (link_name(&name) == filename).then_some(name)
}

fn managed_target(link: &Path) -> Option<PathBuf> {
    let target = fs::read_link(link).ok()?;
    let digest = target.file_name()?.to_str()?.strip_prefix("sha256-")?;
    (target.is_absolute() && is_digest(digest) && target.parent()?.file_name()? == "blobs")
        .then_some(target)
}

#[cfg(windows)]
fn create_file_link(target: &Path, link: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

#[cfg(unix)]
fn create_file_link(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

fn link_error(error: io::Error) -> HttpError {
    if cfg!(windows)
        && (error.raw_os_error() == Some(1314) || error.kind() == io::ErrorKind::PermissionDenied)
    {
        return (
            StatusCode::FORBIDDEN,
            format!(
                "Windows не разрешила создать символическую ссылку. Проверь режим разработчика Windows и права на папку моделей. ({error})"
            ),
        );
    }
    storage_error(error)
}

struct Weights {
    path: PathBuf,
    size: u64,
}

#[derive(Deserialize)]
struct Manifest {
    layers: Vec<Layer>,
}

#[derive(Deserialize)]
struct Layer {
    #[serde(rename = "mediaType")]
    media_type: String,
    digest: String,
}

pub(super) fn ollama_comparison_weights(model: &str) -> serde_json::Value {
    let home = std::env::home_dir().unwrap_or_else(std::env::temp_dir);
    let root = std::env::var_os("OLLAMA_MODELS").filter(|path| !path.is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| home.join(".ollama/models"));
    let Ok(sources) = ollama_sources(&root) else { return serde_json::Value::Null; };
    let Some(weights) = sources.get(model) else { return serde_json::Value::Null; };
    let digest = weights.path.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_prefix("sha256-"))
        .filter(|value| is_digest(value));
    serde_json::json!({"blob_sha256":digest,"bytes":weights.size,"digest_source":"ollama_manifest"})
}

fn ollama_sources(root: &Path) -> io::Result<BTreeMap<String, Weights>> {
    let mut sources = BTreeMap::new();
    let manifests = root.join("manifests");
    collect_sources(root, &manifests, &manifests, 0, &mut sources)?;
    Ok(sources)
}

fn collect_sources(
    root: &Path,
    manifests: &Path,
    directory: &Path,
    depth: usize,
    sources: &mut BTreeMap<String, Weights>,
) -> io::Result<()> {
    for entry in entries(directory)? {
        let path = entry.path();
        let kind = entry.file_type()?;
        if depth < 3 && kind.is_dir() && !kind.is_symlink() {
            collect_sources(root, manifests, &path, depth + 1, sources)?;
        } else if depth == 3
            && kind.is_file()
            && let Some(name) = ollama_name(&path, manifests)
            && let Some(weights) = read_weights(root, &path)
        {
            sources.insert(name, weights);
        }
    }
    Ok(())
}

fn ollama_name(path: &Path, manifests: &Path) -> Option<String> {
    let relative = path.strip_prefix(manifests).ok()?;
    let mut names = relative.iter().map(|part| part.to_str());
    let (registry, namespace, model, tag) = (
        names.next()??,
        names.next()??,
        names.next()??,
        names.next()??,
    );
    let name = if registry == "registry.ollama.ai" && namespace == "library" {
        format!("{model}:{tag}")
    } else if registry == "registry.ollama.ai" {
        format!("{namespace}/{model}:{tag}")
    } else {
        format!("{registry}/{namespace}/{model}:{tag}")
    };
    (name.len() <= 225 && !crate::context::is_alias(&name)).then_some(())?;
    crate::model_name(&name).ok()
}

fn read_weights(root: &Path, path: &Path) -> Option<Weights> {
    let file = fs::File::open(path).ok()?;
    let manifest: Manifest = serde_json::from_reader(file.take(1024 * 1024)).ok()?;
    let mut layers = manifest
        .layers
        .iter()
        .filter(|layer| layer.media_type == WEIGHTS_LAYER);
    let digest = layers.next()?.digest.strip_prefix("sha256:")?;
    if layers.next().is_some() || !is_digest(digest) {
        return None;
    }
    let path = root.join("blobs").join(format!("sha256-{digest}"));
    let mut file = fs::File::open(&path).ok()?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic).ok()?;
    (magic == *b"GGUF").then_some(())?;
    Some(Weights {
        path,
        size: file.metadata().ok()?.len(),
    })
}

fn is_digest(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn entries(directory: &Path) -> io::Result<Vec<fs::DirEntry>> {
    match fs::read_dir(directory) {
        Ok(entries) => entries.collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn generation_release_keeps_empty_or_natively_unloaded_runner_and_only_restarts_for_absent_route(){
        use super::*;
        let stats=|model:Option<&str>,unloaded:bool,loading:bool,busy:usize|->StrataStats{
            serde_json::from_value(serde_json::json!({"model":model,"unloaded":unloaded,"loading":loading,"busy":busy,"ctx":8192,"slots":1,"vram":null})).unwrap()
        };
        for idle in [stats(None,false,false,0),stats(Some("remembered"),true,false,0)]{
            assert!(!needs_legacy_generation_restart(&idle,||panic!("must not unload again"),||panic!("must not verify an unused unload")).unwrap());
        }
        let resident=stats(Some("model"),false,false,0);
        assert!(!needs_legacy_generation_restart(&resident,||Ok(true),||Ok(())).unwrap());
        assert!(needs_legacy_generation_restart(&resident,||Ok(false),||panic!("no native unload occurred")).unwrap());
        assert_eq!(needs_legacy_generation_restart(&resident,||Err("API failed".into()),||panic!("no native unload occurred")).unwrap_err().0,Failure::StrataUnload);
        assert_eq!(needs_legacy_generation_restart(&resident,||Ok(true),||Err("still loaded".into())).unwrap_err().0,Failure::StrataVerify);
        assert_eq!(needs_legacy_generation_restart(&stats(Some("model"),false,false,1),||panic!("active runner"),||Ok(())).unwrap_err().0,Failure::StrataBusy);
    }
    use super::*;

    const MODEL: &str = "qwen3.5:4b-q4_K_M";

    fn fixture(root: &Path, hex: &str) -> PathBuf {
        let tag = root.join("manifests/registry.ollama.ai/library/qwen3.5/4b-q4_K_M");
        fs::create_dir_all(tag.parent().unwrap()).unwrap();
        let path = root.join("blobs").join(format!("sha256-{hex}"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"GGUFfixture").unwrap();
        fs::write(
            tag,
            serde_json::json!({ "layers": [
            {"mediaType": "application/vnd.ollama.image.projector", "digest": "sha256:unused"},
            {"mediaType": WEIGHTS_LAYER, "digest": format!("sha256:{hex}")}
        ] })
            .to_string(),
        )
        .unwrap();
        path
    }

    #[test]
    fn finds_ollama_weights_offline_and_preserves_native_files() {
        let temp = tempfile::tempdir().unwrap();
        let ollama = temp.path().join("ollama");
        let blob = fixture(&ollama, &"a".repeat(64));
        let directory = temp.path().join("models");
        fs::create_dir(&directory).unwrap();
        let native = directory.join(link_name(MODEL));
        fs::write(&native, b"GGUFnative").unwrap();
        let files = ModelFiles {
            directory,
            sources: ollama_sources(&ollama).unwrap(),
        };
        let catalog = files.catalog().unwrap();
        assert_eq!(catalog.available[0].name, MODEL);
        assert!(catalog.models[0].ollama_model.is_none());
        assert_eq!(files.connect(MODEL).unwrap_err().0, StatusCode::CONFLICT);
        assert_eq!(files.disconnect(MODEL).unwrap_err().0, StatusCode::CONFLICT);
        assert_eq!(fs::read(native).unwrap(), b"GGUFnative");
        assert_eq!(fs::read(blob).unwrap(), b"GGUFfixture");
    }

    #[test]
    fn reconnects_to_new_weights_and_disconnects_only_the_link() {
        let temp = tempfile::tempdir().unwrap();
        let ollama = temp.path().join("ollama");
        let original = fixture(&ollama, &"a".repeat(64));
        let mut files = ModelFiles {
            directory: temp.path().join("models"),
            sources: ollama_sources(&ollama).unwrap(),
        };
        match files.connect(MODEL) {
            #[cfg(windows)]
            Err((StatusCode::FORBIDDEN, reason)) => {
                eprintln!("Skipping symlink lifecycle: {reason}");
                return;
            }
            result => result.unwrap(),
        }
        let link = files.link_path(MODEL).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), original);
        assert!(matches!(
            files.catalog().unwrap().models[0].status,
            LinkStatus::Ready
        ));
        assert!(files.catalog().unwrap().available.is_empty());
        files.connect(MODEL).unwrap();

        let updated = fixture(&ollama, &"b".repeat(64));
        files.sources = ollama_sources(&ollama).unwrap();
        assert!(matches!(
            files.catalog().unwrap().models[0].status,
            LinkStatus::Changed
        ));
        files.connect(MODEL).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), updated);
        assert!(original.is_file());

        files.disconnect(MODEL).unwrap();
        files.disconnect(MODEL).unwrap();
        assert!(fs::symlink_metadata(link).is_err());
        assert!(updated.is_file());
    }
}

#[cfg(test)]
mod residency_tests {
    use super::*;
    #[test]
    fn profile_admin_id_matches_local_file_not_another_cache_entry() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path();
        let relative = Path::new("nested/qwen.gguf");
        fs::create_dir_all(directory.join("nested")).unwrap();
        fs::write(directory.join(relative), b"GGUFfixture").unwrap();
        let canonical = fs::canonicalize(directory.join(relative)).unwrap();
        assert!(profile_admin_path_matches("nested/qwen.gguf", "qwen", relative, directory, &canonical));
        assert!(profile_admin_path_matches(r"nested\qwen.gguf", "qwen", relative, directory, &canonical));
        assert!(profile_admin_path_matches("qwen", "qwen", relative, directory, &canonical));
        assert!(!profile_admin_path_matches("hf/repo/qwen.gguf", "qwen", relative, directory, &canonical));
        assert!(!profile_admin_path_matches("qwen.gguf", "qwen", relative, directory, &canonical));
    }
    #[test]
    fn thinking_inspection_verifies_complete_split_model_size() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path();
        let relative = PathBuf::from("qwen/Qwen4-00001-of-00002.gguf");
        let first = directory.join(&relative);
        let second = directory.join("qwen/Qwen4-00002-of-00002.gguf");
        fs::create_dir_all(first.parent().unwrap()).unwrap();
        fs::write(&first, b"GGUFfirst").unwrap();
        fs::write(&second, b"GGUFsecond").unwrap();
        let files = ModelFiles { directory: directory.to_owned(), sources: BTreeMap::new() };
        let mut models = Vec::new();
        files.read_models(directory, 0, &mut models).unwrap();
        let model = "rustingstrata::Qwen4";
        let file = local_gguf(model, directory, &models).unwrap();
        assert_eq!(file.relative, relative);
        assert_eq!(file.path, fs::canonicalize(&first).unwrap());
        assert_eq!(local_gguf("rustingstrata::Qwen4-00001-of-00002", directory, &models).unwrap().path, file.path);
        assert!(local_gguf("rustingstrata::Qwen", directory, &models).is_err());
        let inventory = serde_json::json!({"models":[{"id":"qwen/Qwen4-00001-of-00002.gguf","bytes":19}]});
        let bytes = thinking_gguf_bytes(directory, &file).unwrap();
        assert_eq!(bytes, 19);
        assert!(verify_gguf_bytes(&inventory, model, directory, &file, bytes).is_ok());
        // Benchmark identity remains fail-closed until it fingerprints every shard.
        assert!(verify_gguf(&inventory, model, directory, &file).is_err());
        let other = serde_json::json!({"models":[{"id":"elsewhere/Qwen4-00001-of-00002.gguf","bytes":19}]});
        assert!(verify_gguf_bytes(&other, model, directory, &file, bytes).is_err());
        fs::remove_file(second).unwrap();
        assert!(thinking_gguf_bytes(directory, &file).is_err());
        fs::write(directory.join("Qwen4.gguf"), b"GGUFduplicate").unwrap();
        let mut models = Vec::new();
        files.read_models(directory, 0, &mut models).unwrap();
        assert!(local_gguf(model, directory, &models).is_err());
    }

    #[test]
    fn thinking_inspection_keeps_single_file_size() {
        let temp = tempfile::tempdir().unwrap();
        let relative = PathBuf::from("model.gguf");
        let path = temp.path().join(&relative);
        fs::write(&path, b"GGUF").unwrap();
        let file = LocalGguf { relative, path: fs::canonicalize(path).unwrap(), bytes: 4 };
        assert_eq!(thinking_gguf_bytes(temp.path(), &file).unwrap(), 4);
    }

    #[test]
    fn pin_protects_model_and_context() {
        let pin = ("rustingstrata::qwen".to_owned(), 8192);
        assert!(pin_allows(None, "rustingstrata::other", 4096));
        assert!(pin_allows(Some(&pin), "rustingstrata::qwen", 8192));
        assert!(!pin_allows(Some(&pin), "rustingstrata::qwen", 16384));
        assert!(!pin_allows(Some(&pin), "rustingstrata::other", 8192));
    }
}
