use std::{sync::LazyLock,time::Duration};

use serde::Deserialize;
use serde_json::{Value, json};

use super::App;
use crate::{benchmark, context, ollama, run::Snapshot};
use super::rustingstrata::ThinkingCapability;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Provider {
    Ollama,
    RustingStrata,
}

#[derive(Clone, Copy)]
pub(super) struct ModelRef<'a> {
    pub provider: Provider,
    pub id: &'a str,
}

impl<'a> ModelRef<'a> {
    pub(super) fn parse(value: &'a str) -> Result<Self, String> {
        if let Some((provider, id)) = value.split_once("::") {
            let provider = match provider {
                "rustingstrata" => Provider::RustingStrata,
                _ => return Err(format!("Unknown model provider: {provider}")),
            };
            // Pi may run through a Windows CMD shim. Use plain model IDs in its arguments.
            if id.len() > 225
                || !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-._+~ :".contains(&byte))
            {
                return Err(format!("Invalid model identifier: {value}"));
            }
            return Ok(Self { provider, id });
        }
        crate::model_name(value)?;
        Ok(Self {
            provider: Provider::Ollama,
            id: value,
        })
    }
    // The logical model ID stays the settings/benchmark key. Only the
    // transport identifier can change (Ollama context aliases).
    pub(super) fn backend_id(self, tokens: Option<u32>) -> Result<String, String> {
        match self.provider {
            Provider::Ollama => context::backend_model(self.id, tokens),
            Provider::RustingStrata => Ok(self.id.to_owned()),
        }
    }
}

/// Match only an advertised value. Boolean toggles and exact effort strings
/// share the MCP spelling off/on; never coerce unsupported levels to another.
fn resolve_thinking_mode(mode: &str, options: &[ollama::Think]) -> Option<ollama::Think> {
    options.iter().find(|option| match option {
        ollama::Think::Enabled(value) => mode == if *value { "on" } else { "off" },
        ollama::Think::Level(level) => level == mode,
    }).cloned()
}

#[cfg(test)]
#[test]
fn explicit_thinking_modes_are_not_silently_coerced() {
    use ollama::Think;
    let options = [Think::Enabled(false), Think::Level("low".into()), Think::Level("xhigh".into())];
    assert_eq!(resolve_thinking_mode("off", &options), Some(Think::Enabled(false)));
    assert_eq!(resolve_thinking_mode("xhigh", &options), Some(Think::Level("xhigh".into())));
    assert_eq!(resolve_thinking_mode("on", &options), None);
    assert_eq!(resolve_thinking_mode("medium", &options), None);
}

/// Lightweight capability query; does not load a model or reserve an engine.
pub(super) fn thinking_options(app:&App, model:&str)->Result<Value,String>{
    let engine=ModelRef::parse(model)?.provider;
    if !engine.catalog(app)?.iter().any(|name|name==model){return Err("Select an exact installed model".into());}
    match engine {
        Provider::Ollama=>{
            let estimate=context::estimate(model).ok_or("Model thinking metadata unavailable")?;
            Ok(json!({"options":estimate.thinking_options,"default":estimate.thinking["default"]}))
        }
        Provider::RustingStrata=>{
            let worker=engine.pi(Some(app))?;
            let capability=engine.thinking_capability(app,&worker,model);
            Ok(json!({"options":capability.options(),"default":capability.default_value(),"capability":capability,"residual_reasoning":capability.residual_reasoning()}))
        }
    }
}

pub(super) fn resolve_model(installed: &[String], name: &str) -> Result<String, String> {
    let requested = ModelRef::parse(name)?;
    installed.iter().find(|model| model.as_str() == name)
        .or_else(|| installed.iter().find(|model| requested.provider == Provider::Ollama
            && !model.contains("::") && ollama::same_model(model, name)))
        .cloned().ok_or_else(|| format!("Model is not installed: {name}"))
}

// RS may advertise the logical name of a split GGUF in /v1/models,
// while /api/models identifies the first shard. Only recognize the standard
// five-digit first-shard suffix; never select a later shard or a prefix match.
pub(super) fn strata_stem_matches(stem: &str, model: &str) -> bool {
    if stem == model { return true; }
    let Some((prefix, count)) = stem.rsplit_once("-of-") else { return false; };
    let Some(base) = prefix.strip_suffix("-00001") else { return false; };
    !base.is_empty() && base == model
        && count.len() == 5 && count.bytes().all(|b| b.is_ascii_digit())
        && count.parse::<u32>().is_ok_and(|count| count >= 2)
}

// /v1/models uses a file stem, whereas the admin inventory uses
// relative filenames (including .gguf), cache paths or absolute paths.
// Resolve exactly one entry; never rely on upstream's first-match fallback.
pub(super) fn strata_inventory_entry<'a>(inventory: &'a Value, model: &str) -> Result<&'a Value, String> {
    let entries = inventory["models"].as_array().ok_or("RustingStrata admin model inventory unavailable")?;
    let mut matches = entries.iter().filter(|entry| {
        let Some(id) = entry["id"].as_str() else { return false; };
        if id == model { return true; } // legacy admin API
        let filename = id.rsplit(['/', '\\']).next().unwrap_or(id);
        filename.strip_suffix(".gguf").is_some_and(|stem| strata_stem_matches(stem, model))
    });
    let entry = matches.next().ok_or_else(|| format!(
        "RustingStrata model '{model}' is absent from the admin inventory ({} entries)", entries.len()))?;
    if matches.next().is_some() {
        return Err(format!("RustingStrata model '{model}' matches multiple GGUF files; rename or remove duplicate filenames before loading"));
    }
    Ok(entry)
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct StrataStats {
    pub model: Option<String>,
    pub loading: bool,
    pub unloaded: bool,
    pub ctx: u32,
    pub busy: usize,
    #[serde(default)]
    pub backend: String,
    pub vram: Option<(u64, u64)>,
    pub slots: usize,
}

impl StrataStats {
    pub(super) fn resident(&self) -> Option<&str> {
        if self.loading || self.unloaded { None } else { self.model.as_deref() }
    }
}

#[derive(Clone)]
pub(super) struct PiProvider {
    pub id: &'static str,
    pub base_url: String,
    pub api_key: &'static str,
    pub token_limit: &'static str,
    pub compatibility: Option<Value>,
}

// Reuse loopback HTTP connections across successive metadata queries and
// Work rounds. Keep per-request deadlines, current credentials, no proxy
// and no redirects. Response bodies are still read live; no state is cached.
static PROVIDER_HTTP: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::AgentBuilder::new()
        .try_proxy_from_env(false)
        .redirects(0)
        .build()
});

// RS 1.5.2 exposes vram_margin as a string (it can also represent a
// per-device list). The model-level API takes a single integer.
fn strata_load_option_matches(actual: &Value, key: &str, expected: &Value) -> bool {
    if key == "vram_margin" {
        return actual.as_u64().or_else(|| actual.as_str().and_then(|s| s.parse().ok())) == expected.as_u64();
    }
    actual == expected
}

impl PiProvider {
    pub(super) fn request(&self, method: &str, url: &str, timeout: Duration) -> ureq::Request {
        let key = std::env::var(self.api_key).unwrap_or_else(|_| self.api_key.into());
        PROVIDER_HTTP.request(method, url)
            .timeout(timeout)
            .set("Authorization", &format!("Bearer {key}"))
    }

    pub(super) fn strata_stats(&self) -> Result<StrataStats, String> {
        let root = self.base_url.strip_suffix("/v1").ok_or("Invalid provider URL")?;
        self.request("GET", &format!("{root}/api/stats"), Duration::from_secs(3))
            .call().map_err(|error| format!("RustingStrata stats unavailable: {error}"))?
            .into_json().map_err(|error| format!("Invalid RustingStrata stats: {error}"))
    }

    // Only call under an exclusive model action reservation after checking the
    // selected resident and idle state. RS does not check the model in the body.
    // False means the route is absent on older releases, not an unload failure.
    pub(super) fn strata_unload(&self) -> Result<bool, String> {
        let root = self.base_url.strip_suffix("/v1").ok_or("Invalid provider URL")?;
        let response = match self.request("POST", &format!("{root}/api/unload"), Duration::from_secs(60))
            .send_json(json!({})) {
            Ok(response) => response,
            Err(ureq::Error::Status(404 | 405, _)) => return Ok(false),
            Err(error) => return Err(format!("RustingStrata unload failed: {error}")),
        };
        let body: Value = response.into_json()
            .map_err(|error| format!("Invalid RustingStrata unload response: {error}"))?;
        if body["status"].as_str() != Some("ok") || body["success"].as_bool() != Some(true)
            || body["unloaded"].as_bool() != Some(true) {
            return Err("RustingStrata did not confirm unload".into());
        }
        Ok(true)
    }

    pub(super) fn ensure_strata_idle(&self, stats: &StrataStats) -> Result<(), String> {
        self.confirm_strata_idle(stats).map(|_| ())
    }

    fn confirm_strata_idle(&self, stats: &StrataStats) -> Result<StrataStats, String> {
        if stats.loading || stats.busy != 0 { return Err("RustingStrata is loading or generating".into()); }
        if stats.resident().is_some() || stats.unloaded {
            let root = self.base_url.strip_suffix("/v1").ok_or("Invalid provider URL")?;
            // The final response can arrive before the upstream queue releases
            // its slot. Give that transient state time to settle, without
            // cancelling requests or treating unknown health as idle.
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                let health: Value = self.request("GET", &format!("{root}/health"), Duration::from_secs(3))
                    .call().map_err(|error| format!("RustingStrata health unavailable: {error}"))?
                    .into_json().map_err(|error| format!("Invalid RustingStrata health: {error}"))?;
                let waiting = health["waiting"].as_u64()
                    .ok_or("RustingStrata health did not report the pending request count")?;
                let current = self.strata_stats()?;
                if current.model != stats.model || current.ctx != stats.ctx || current.unloaded != stats.unloaded {
                    return Err("RustingStrata runner changed while checking idle state".into());
                }
                if waiting == 0 && !current.loading && current.busy == 0 {
                    return Ok(current);
                }
                if std::time::Instant::now() >= deadline {
                    return Err(format!("RustingStrata is not idle after waiting: {waiting} pending, {} busy, loading={}", current.busy, current.loading));
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        Ok(stats.clone())
    }

    // Must be invoked only with an exclusive Lyra delegation, model action or benchmark
    // reservation. /api/load rejects unknown IDs instead of silently falling
    // back to the previously loaded model as chat/completions can do.
    pub(super) fn prepare_model(&self, model: &str, tokens: u32,
        options: &std::collections::BTreeMap<String, Value>) -> Result<bool, String> {
        self.prepare_strata_model(model, tokens, options, false)
    }

    pub(super) fn calibrate_model(&self, model: &str, tokens: u32,
        options: &std::collections::BTreeMap<String, Value>) -> Result<(), String> {
        self.prepare_strata_model(model, tokens, options, true).map(|_| ())
    }

    fn prepare_strata_model(&self, model: &str, tokens: u32,
        options: &std::collections::BTreeMap<String, Value>, calibrate: bool) -> Result<bool, String> {
        if self.id != "rustingstrata" { return Err("Wrong provider for RustingStrata load".into()); }
        let model = ModelRef::parse(model)?;
        if model.provider != Provider::RustingStrata {
            return Err("Wrong provider for RustingStrata load".into());
        }
        let root = self.base_url.strip_suffix("/v1").ok_or("Invalid provider URL")?;
        let catalog_url = format!("{root}/api/models");
        let catalog = || -> Result<Value, String> {
            self.request("GET", &catalog_url, Duration::from_secs(10)).call()
                .map_err(|error| format!("RustingStrata model inventory unavailable: {error}"))?
                .into_json().map_err(|error| format!("Invalid RustingStrata inventory: {error}"))
        };
        let started = std::time::Instant::now();
        let stats = self.strata_stats()?;
        if stats.loading || stats.busy != 0 { return Err("RustingStrata is loading or generating".into()); }
        let before = catalog()?;
        let entry = strata_inventory_entry(&before, model.id)?;
        let admin_id = entry["id"].as_str().ok_or("Invalid RustingStrata admin model ID")?;
        let matches = |value: &Value| -> bool {
            value["options"]["ctx"].as_u64() == Some(u64::from(tokens))
                && options.iter().all(|(key, expected)| strata_load_option_matches(&value["options"][key.as_str()], key, expected))
                && strata_inventory_entry(value, model.id).is_ok_and(|entry|
                    entry["id"].as_str() == Some(admin_id) && entry["loaded"].as_bool() == Some(true))
        };
        let reused = !calibrate && matches(&before) && stats.resident() == Some(model.id) && stats.ctx == tokens;
        if !reused {
            // Cold loads must prove the old runner is idle before changing it.
            self.ensure_strata_idle(&stats)?;
            let mut requested = options.clone();
            requested.insert("ctx".into(), json!(tokens));
            let mut body = json!({"model": admin_id, "options": requested});
            if calibrate { body["calibrate"] = json!(true); }
            self.request("POST", &format!("{root}/api/load"), Duration::from_secs(if calibrate { 1800 } else { 600 }))
                .send_json(body)
                .map_err(|error| format!("Could not load RustingStrata model/context: {error}"))?;
        }
        // A warm runner already passed the live inventory check above and
        // no load/mutation occurred. Only cold loads need a new inventory.
        // Both paths still confirm the active alias, context and residency.
        let after_load = if reused { None } else { Some(catalog()?) };
        let after = after_load.as_ref().unwrap_or(&before);
        let props: Value = self.request("GET", &format!("{root}/props"), Duration::from_secs(10))
            .call().map_err(|error| format!("RustingStrata properties unavailable: {error}"))?
            .into_json().map_err(|error| format!("Invalid RustingStrata properties: {error}"))?;
        if !matches(after) || props["model_alias"].as_str() != Some(model.id)
            || props["default_generation_settings"]["n_ctx"].as_u64() != Some(u64::from(tokens)) {
            return Err(format!("RustingStrata did not confirm model {} at {tokens} tokens with the requested load settings", model.id));
        }
        if calibrate && after["options"]["calibrated"].as_bool() != Some(true) {
            return Err("RustingStrata did not confirm calibration".into());
        }
        // A warm runner has not been mutated. Do the live health + identity
        // check last, so its fresh stats also serve as the final residency
        // proof. Cold loads still verify the newly loaded runner separately.
        let stats = if reused {
            self.confirm_strata_idle(&stats)?
        } else {
            self.strata_stats()?
        };
        if stats.resident() != Some(model.id) || stats.ctx != tokens || stats.busy != 0 {
            return Err("RustingStrata did not confirm an idle resident runner".into());
        }
        lyra_protocol::client_connection::connection_log(&format!("compute: strata prepare reused={reused} ctx={tokens} elapsed_ms={}",started.elapsed().as_millis()));
        if calibrate && !matches!(stats.backend.as_str(), "cuda" | "vulkan" | "hip") {
            return Err("RustingStrata did not confirm a GPU backend for calibration".into());
        }
        Ok(reused)
    }

    // Best-effort live status: never infer a calibration from an old record.
    pub(super) fn strata_calibration_options(&self, model: &str) -> Option<Value> {
        let root = self.base_url.strip_suffix("/v1")?;
        let inventory: Value = self.request("GET", &format!("{root}/api/models"), Duration::from_secs(2))
            .call().ok()?.into_json().ok()?;
        if strata_inventory_entry(&inventory, model).ok()?["loaded"].as_bool() != Some(true) { return None; }
        Some(inventory["options"].clone())
    }

    pub(super) fn strata_inventory(&self) -> Result<Value, String> {
        let root = self.base_url.strip_suffix("/v1").ok_or("Invalid provider URL")?;
        self.request("GET", &format!("{root}/api/models"), Duration::from_secs(10))
            .call().map_err(|error| error.to_string())?.into_json().map_err(|error| error.to_string())
    }
    pub(super) fn strata_props(&self) -> Result<Value, String> {
        let root = self.base_url.strip_suffix("/v1").ok_or("Invalid provider URL")?;
        self.request("GET", &format!("{root}/props"), Duration::from_secs(3))
            .call().map_err(|error| error.to_string())?.into_json().map_err(|error| error.to_string())
    }
    pub(super) fn observed_context(&self) -> Option<u64> {
        let root = self.base_url.strip_suffix("/v1")?;
        let props: Value = self
            .request("GET", &format!("{root}/props"), Duration::from_secs(2))
            .call()
            .ok()?
            .into_json()
            .ok()?;
        props["default_generation_settings"]["n_ctx"].as_u64()
    }
}

impl Provider {
    pub(super) const ALL: [Self; 2] = [Self::Ollama, Self::RustingStrata];

    pub(super) fn id(self) -> &'static str {
        match self { Self::Ollama => "ollama", Self::RustingStrata => "rustingstrata" }
    }

    pub(super) fn store(self, app: &App) -> &benchmark::Store {
        match self {
            Self::Ollama => &app.benchmarks,
            Self::RustingStrata => &app.strata_benchmarks,
        }
    }

    pub(super) fn resolve(self, app: &App, requested: &str) -> Result<String, String> {
        if ModelRef::parse(requested)?.provider != self {
            return Err("Wrong provider for model resolution".into());
        }
        resolve_model(&self.catalog(app)?, requested)
    }

    // Only persisted preferences may use cached names. Execution, loading,
    // benchmarking and live capability checks must use the live catalog.
    // Called on a blocking worker, never while holding catalog_cache.
    pub(super) fn preference_catalog(self, app: &App) -> Result<Vec<String>, String> {
        match self.catalog(app) {
            Ok(names) => Ok(names),
            Err(error) => app.catalog_cache.blocking_lock().names(self)
                .map(<[String]>::to_vec).ok_or(error),
        }
    }

    pub(super) fn require_installed(self, app: &App, model: &str) -> Result<(), (axum::http::StatusCode, String)> {
        use axum::http::StatusCode;
        if ModelRef::parse(model).map_err(|error| (StatusCode::BAD_REQUEST, error))?.provider != self {
            return Err((StatusCode::BAD_REQUEST, "Wrong model provider".into()));
        }
        if !self.catalog(app).map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?.iter().any(|name| name == model) {
            return Err((StatusCode::NOT_FOUND, format!("Model is not installed: {model}")));
        }
        Ok(())
    }

    pub(super) fn thinking_capability(self, app: &App, worker: &PiProvider, model: &str) -> ThinkingCapability {
        match self {
            Self::Ollama => ThinkingCapability::Unknown,
            Self::RustingStrata => app.strata_models.thinking_capability(worker, model),
        }
    }

    // Shared dispatch validation: policy stays provider-specific, but saved
    // preferences are read once and the caller receives one execution contract.
    pub(super) fn dispatch_settings(
        self, app: &App, worker: &PiProvider, model: &str, requested: Option<u32>,
        requested_thinking: Option<&str>, text_only: bool, dashboard: bool,
    ) -> Result<(Option<u32>, Option<ollama::Think>, bool), String> {
        let estimate = if self == Self::Ollama { context::estimate(model) } else { None };
        if self == Self::Ollama {
            if text_only && estimate.as_ref().and_then(|info| info.capabilities.as_ref())
                .is_some_and(|capabilities| !capabilities.iter().any(|item| item == "completion")) {
                return Err(format!("Модель {model} не поддерживает текстовые ответы."));
            }
            if !text_only && estimate.as_ref().and_then(|info| info.supports_agent_tools()) == Some(false) {
                return Err(if dashboard {
                    format!("Модель {model} не поддерживает инструменты Pi для режима Work. Выберите другую модель или переключитесь на Chat.")
                } else {
                    format!("{model} lacks Ollama text generation or tool calling support required for agentic Pi tasks. Inspect another model.")
                });
            }
        }
        let record = super::models::model_settings(app, model)?;
        let tokens = self.validate_preferred_context(model, requested.or(record.context_tokens), estimate.as_ref())?;
        let think = if let Some(mode) = requested_thinking {
            let options = match self {
                // With no explicit override, use the provider's default and
                // avoid a needless inventory/GGUF capability query each round.
                Self::RustingStrata => self.thinking_capability(app, worker, model).options(),
                Self::Ollama => estimate.as_ref().ok_or("Model thinking metadata unavailable")?.thinking_options.clone(),
            };
            Some(resolve_thinking_mode(mode, &options)
                .ok_or_else(|| format!("Thinking mode {mode} is not supported by {model}; inspect exact model options"))?)
        } else {
            // No global preference: an omitted choice uses the native provider default.
            None
        };
        // Historical Compute Pi checks are not admission evidence for Client-owned Work.
        Ok((tokens, think, record.code_mode))
    }

    // Re-resolve the endpoint only after the caller has reserved execution.
    // Ollama is loaded on demand through its context alias in Pi.
    pub(super) fn prepare_worker(self, app: &App, model: &str, tokens: u32) -> Result<PiProvider, String> {
        let worker = self.pi(Some(app))?;
        if self == Self::RustingStrata {
            app.strata_models.prepare(app, &worker, model, tokens)?;
        }
        Ok(worker)
    }

    pub(super) fn load_cold(self, app: &App, worker: &PiProvider, model: &str, backend: &str, tokens: u32) -> Result<(), String> {
        match self {
            Self::Ollama => {
                if !ollama::running_models().is_some_and(|entries| entries.is_empty()) {
                    return Err("Ollama is not empty before benchmark load".into());
                }
                ollama::change_model(backend, ollama::ModelAction::Load, None)?;
                self.verify_context(worker, backend, tokens)
            }
            Self::RustingStrata => {
                if app.strata_models.prepare(app, worker, model, tokens)? {
                    return Err("RustingStrata unexpectedly reused a runner before benchmark load".into());
                }
                Ok(())
            }
        }
    }

    pub(super) fn verify_context(self, worker: &PiProvider, backend: &str, tokens: u32) -> Result<(), String> {
        match self {
            Self::Ollama => {
                let loaded = ollama::running_models().ok_or("Cannot verify Ollama runner")?;
                if loaded.len() != 1 || !ollama::same_model(&loaded[0].name, backend)
                    || loaded[0].context_length != Some(u64::from(tokens)) {
                    return Err(format!("Ollama did not confirm model and {tokens} context"));
                }
            }
            Self::RustingStrata => {
                if worker.observed_context() != Some(u64::from(tokens)) {
                    return Err("RustingStrata did not retain the fixed context".into());
                }
            }
        }
        Ok(())
    }

    // Resolve the manual preference once: explicit > saved > Auto.
    // Call on a blocking worker, as Ollama metadata may require HTTP.
    // Missing metadata is not evidence that a window is unsupported.
    pub(super) fn context_preference(self, app: &App, model: &str, requested: Option<u32>) -> Result<Option<u32>, String> {
        let preferred = match requested {
            Some(tokens) => Some(tokens),
            None => super::models::model_context(app, model)?,
        };
        let estimate = if self == Self::Ollama && preferred.is_some() {
            context::estimate(model)
        } else { None };
        self.validate_preferred_context(model, preferred, estimate.as_ref())
    }

    fn validate_preferred_context(self, model: &str, preferred: Option<u32>, estimate: Option<&context::Estimate>) -> Result<Option<u32>, String> {
        match self {
            Self::Ollama => {
                if let Some(tokens) = preferred {
                    if tokens == 0 { return Err("Context window must be positive".into()); }
                    context::validate_window(model, tokens, estimate)?;
                }
                Ok(preferred)
            }
            Self::RustingStrata => Self::select_context(preferred, None),
        }
    }

    fn select_context(requested: Option<u32>, saved: Option<u32>) -> Result<Option<u32>, String> {
        let Some(window) = requested.or(saved) else { return Ok(None); };
        // The upstream /api/load options.ctx accepts 256..=1<<20.
        // Hardware-aware selection (including MoE residency) is intentionally not inferred here.
        if !(256..=(1 << 20)).contains(&window) {
            return Err(format!("Invalid RustingStrata context window: {window}"));
        }
        Ok(Some(window))
    }

    pub(super) fn pi(self, app: Option<&App>) -> Result<PiProvider, String> {
        match self {
            Self::Ollama => Ok(PiProvider {
                id: self.id(),
                base_url: "http://127.0.0.1:11434/v1".into(),
                api_key: "ollama",
                token_limit: "minus-one",
                compatibility: None,
            }),
            Self::RustingStrata => {
                let url = app
                    .and_then(|app| app.strata_models.endpoint())
                    .ok_or("RustingStrata is not running. Start it in Lyra's Models panel.")?;
                Ok(PiProvider {
                    id: self.id(),
                    base_url: format!("{url}/v1"),
                    api_key: if std::env::var_os("STRATA_API_KEY")
                        .is_some_and(|key| !key.is_empty())
                    {
                        "STRATA_API_KEY"
                    } else {
                        "rustingstrata"
                    },
                    token_limit: "omit",
                    compatibility: Some(
                        json!({ "supportsDeveloperRole": false, "supportsStore": false }),
                    ),
                })
            }
        }
    }

    pub(super) fn ready(self, app: &App) -> bool {
        self.pi(Some(app)).is_ok()
    }

    pub(super) fn catalog(self, app: &App) -> Result<Vec<String>, String> {
        if self == Self::Ollama {
            return ollama::installed_models().ok_or_else(|| "Ollama unavailable".into());
        }
        let provider = self.pi(Some(app))?;
        #[derive(Deserialize)]
        struct List {
            data: Vec<Entry>,
        }
        #[derive(Deserialize)]
        struct Entry {
            id: String,
        }
        let list = provider
            .request(
                "GET",
                &format!("{}/models", provider.base_url),
                Duration::from_millis(800),
            )
            .call()
            .map_err(|error| format!("RustingStrata catalog unavailable: {error}"))?
            .into_json::<List>()
            .map_err(|error| format!("Invalid RustingStrata catalog: {error}"))?;
        let mut models = list
            .data
            .into_iter()
            .map(|entry| format!("{}::{}", provider.id, entry.id))
            .filter(|model| ModelRef::parse(model).is_ok())
            .collect::<Vec<_>>();
        models.sort();
        models.dedup();
        Ok(models)
    }

    pub(super) fn permits(self, snapshot: &Snapshot) -> bool {
        let active = snapshot.active_context_profiles();
        match self {
            Self::Ollama => active
                .iter()
                .all(|(name, _)| ModelRef::parse(name).is_ok_and(|model| model.provider == self)),
            Self::RustingStrata => active.is_empty(),
        }
    }
}

pub(super) fn additional_models(app: &App) -> Vec<String> {
    Provider::ALL
        .into_iter()
        .filter(|provider| *provider != Provider::Ollama)
        .filter_map(|provider| provider.catalog(app).ok())
        .flatten()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_strata_unload_only_falls_back_for_missing_route() {
        use std::{io::{BufRead, BufReader, Read, Write}, net::TcpListener};
        for (status, body, expected) in [
            ("200 OK", r#"{"status":"ok","success":true,"unloaded":true,"model":"qwen"}"#, Some(true)),
            ("200 OK", r#"{"status":"ok","success":true,"unloaded":true,"model":null}"#, Some(true)),
            ("404 Not Found", "{}", Some(false)),
            ("405 Method Not Allowed", "{}", Some(false)),
            ("401 Unauthorized", "{}", None),
            ("403 Forbidden", "{}", None),
            ("500 Internal Server Error", "{}", None),
            ("200 OK", r#"{"status":"ok","success":false,"unloaded":true}"#, None),
            ("200 OK", r#"{"status":"ok","success":true,"unloaded":false}"#, None),
            ("200 OK", "not json", None),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line.trim_end(), "POST /api/unload HTTP/1.1");
                let mut length = 0;
                loop {
                    line.clear();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" { break; }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                let mut request = vec![0; length];
                reader.read_exact(&mut request).unwrap();
                assert_eq!(request, b"{}");
                drop(reader);
                write!(socket, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            });
            let provider = PiProvider {
                id: "rustingstrata", base_url: format!("http://{addr}/v1"),
                api_key: "test-key", token_limit: "", compatibility: None,
            };
            let result = provider.strata_unload();
            server.join().unwrap();
            assert_eq!(result.ok(), expected, "{status} {body}");
        }
    }


    #[test]
    fn warm_strata_preparation_checks_live_identity_options_and_queue_without_loading() {
        use std::{io::{BufRead, BufReader, Write}, net::TcpListener};
        for (final_model, expected) in [("qwen", true), ("other", false)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let initial = json!({"model":"qwen","loading":false,"unloaded":false,"ctx":8192,"busy":0,"backend":"cuda","slots":1});
            let mut final_stats = initial.clone();
            final_stats["model"] = json!(final_model);
            let steps = [
                ("/api/stats", initial),
                ("/api/models", json!({"models":[{"id":"qwen.gguf","loaded":true}],"options":{"ctx":8192,"kv":"q4"}})),
                ("/props", json!({"model_alias":"qwen","default_generation_settings":{"n_ctx":8192}})),
                ("/health", json!({"waiting":0})),
                ("/api/stats", final_stats),
            ];
            let server = std::thread::spawn(move || {
                for (path, body) in steps {
                    let deadline = std::time::Instant::now() + Duration::from_secs(5);
                    let mut socket = loop {
                        match listener.accept() {
                            Ok((socket, _)) => break socket,
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
                            Err(e) => panic!("missing metadata request {path}: {e}"),
                        }
                    };
                    socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                    let mut reader = BufReader::new(&mut socket);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    assert_eq!(line.trim_end(), format!("GET {path} HTTP/1.1"));
                    loop {
                        line.clear();
                        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                        if line == "\r\n" { break; }
                    }
                    drop(reader);
                    let body = body.to_string();
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                }
            });
            let provider = PiProvider { id:"rustingstrata", base_url:format!("http://{addr}/v1"), api_key:"test-key", token_limit:"", compatibility:None };
            let options = std::collections::BTreeMap::from([("kv".to_owned(), json!("q4"))]);
            let result = provider.prepare_model("rustingstrata::qwen", 8192, &options);
            server.join().unwrap();
            assert_eq!(result.ok(), expected.then_some(true));
        }
    }

    #[test]
    fn model_ids_preserve_provider_and_transport_name() {
        let ollama = ModelRef::parse("qwen3.5:4b").unwrap();
        assert_eq!(ollama.provider, Provider::Ollama);
        assert_eq!(ollama.id, "qwen3.5:4b");
        let compatible = ModelRef::parse("rustingstrata::lyra-ollama--user+qwen~4b").unwrap();
        assert_eq!(compatible.provider, Provider::RustingStrata);
        assert_eq!(compatible.id, "lyra-ollama--user+qwen~4b");
        assert!(ModelRef::parse("unknown::qwen").is_err());
        assert!(ModelRef::parse("rustingstrata::qwen&command").is_err());
    }

    #[test]
    fn catalog_resolution_never_confuses_provider_ids() {
        let installed = vec!["qwen:latest".to_owned(), "rustingstrata::qwen".to_owned()];
        assert_eq!(resolve_model(&installed, "qwen").unwrap(), "qwen:latest");
        assert_eq!(resolve_model(&installed, "rustingstrata::qwen").unwrap(), "rustingstrata::qwen");
        assert!(resolve_model(&installed[1..], "qwen").is_err());
        assert!(resolve_model(&installed[..1], "rustingstrata::qwen").is_err());
        assert_eq!(ModelRef::parse("rustingstrata::qwen").unwrap().backend_id(Some(8192)).unwrap(), "qwen");
    }

    #[test]
    fn strata_admin_inventory_resolves_transport_stem_without_ambiguity() {
        let inventory = json!({"models": [
            {"id":"nested/lyra-qwen.gguf","bytes":42,"loaded":false},
            {"id":"other.gguf","bytes":17}
        ]});
        assert_eq!(strata_inventory_entry(&inventory, "lyra-qwen").unwrap()["id"], "nested/lyra-qwen.gguf");
        assert!(strata_inventory_entry(&inventory, "qwen").is_err());
        let windows = json!({"models":[{"id":r"nested\qwen.gguf"}]});
        assert!(strata_inventory_entry(&windows, "qwen").is_ok());
        let legacy = json!({"models":[{"id":"qwen"}]});
        assert!(strata_inventory_entry(&legacy, "qwen").is_ok());
        let duplicate = json!({"models":[{"id":"qwen.gguf"},{"id":"hf/repo/qwen.gguf"}]});
        assert!(strata_inventory_entry(&duplicate, "qwen").is_err());
        let mixed = json!({"models":[{"id":"qwen"},{"id":"other/qwen.gguf"}]});
        assert!(strata_inventory_entry(&mixed, "qwen").is_err());
    }

    #[test]
    fn strata_admin_inventory_resolves_split_gguf_logical_alias() {
        let inventory = json!({"models":[
            {"id":r"nested\example-IQ3-00002-of-00002.gguf"},
            {"id":"nested/example-IQ3-00001-of-00002.gguf","loaded":true},
            {"id":"nested/example-IQ2-00001-of-00002.gguf"}
        ]});
        let entry = strata_inventory_entry(&inventory, "example-IQ3").unwrap();
        assert_eq!(entry["id"], "nested/example-IQ3-00001-of-00002.gguf");
        assert_eq!(entry["loaded"], true);
        assert!(strata_inventory_entry(&inventory, "example-IQ3-00001-of-00002").is_ok());
        assert!(strata_inventory_entry(&inventory, "example").is_err());
        let windows = json!({"models":[{"id":r"D:\models\example-00001-of-00003.gguf"}]});
        assert!(strata_inventory_entry(&windows, "example").is_ok());
        for id in ["example-00002-of-00002.gguf", "example-00001-of-00001.gguf",
            "example-00001-of-00000.gguf", "example-00001-of-2.gguf",
            "example-00001-of-0000x.gguf", "example-00001-of-00002-extra.gguf"] {
            assert!(strata_inventory_entry(&json!({"models":[{"id":id}]}), "example").is_err(), "{id}");
        }
        let duplicates = json!({"models":[
            {"id":"one/example-00001-of-00002.gguf"},
            {"id":"two/example-00001-of-00003.gguf"}
        ]});
        assert!(strata_inventory_entry(&duplicates, "example").is_err());
        let mixed = json!({"models":[
            {"id":"example.gguf"},
            {"id":"nested/example-00001-of-00002.gguf"}
        ]});
        assert!(strata_inventory_entry(&mixed, "example").is_err());
    }

    #[test]
    fn provider_context_precedence_and_upstream_limits() {
        assert_eq!(Provider::select_context(None, None).unwrap(), None);
        assert_eq!(Provider::select_context(None, Some(32768)).unwrap(), Some(32768));
        assert_eq!(Provider::select_context(Some(16384), Some(32768)).unwrap(), Some(16384));
        assert_eq!(Provider::select_context(Some(65536), None).unwrap(), Some(65536));
        assert!(Provider::select_context(Some(255), None).is_err());
        assert!(Provider::select_context(Some((1 << 20) + 1), None).is_err());
    }
}

#[cfg(test)]
#[test]
fn strata_load_options_match_live_types() {
    assert!(strata_load_option_matches(&json!("512"), "vram_margin", &json!(512)));
    assert!(!strata_load_option_matches(&json!("512,256"), "vram_margin", &json!(512)));
    assert!(strata_load_option_matches(&json!("q8"), "kv", &json!("q8")));
    assert!(!strata_load_option_matches(&json!(1), "parallel", &json!(2)));
}
