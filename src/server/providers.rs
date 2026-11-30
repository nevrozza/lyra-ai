use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::App;
use crate::{ollama, run::Snapshot};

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
}

// Qwen3-Coder-30B-A3B-Instruct has no thinking mode (model card).
// Match the model family, including imported GGUF aliases, not quantization.
pub(super) fn strata_nonthinking_model(model: &str) -> bool {
    model.to_ascii_lowercase().contains("qwen3-coder-30b-a3b-instruct")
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
        filename.strip_suffix(".gguf").is_some_and(|stem| stem == model)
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

impl PiProvider {
    pub(super) fn request(&self, method: &str, url: &str, timeout: Duration) -> ureq::Request {
        let key = std::env::var(self.api_key).unwrap_or_else(|_| self.api_key.into());
        ureq::AgentBuilder::new()
            .try_proxy_from_env(false)
            .redirects(0)
            .timeout(timeout)
            .build()
            .request(method, url)
            .set("Authorization", &format!("Bearer {key}"))
    }

    pub(super) fn strata_stats(&self) -> Result<StrataStats, String> {
        let root = self.base_url.strip_suffix("/v1").ok_or("Invalid provider URL")?;
        self.request("GET", &format!("{root}/api/stats"), Duration::from_secs(3))
            .call().map_err(|error| format!("RustingStrata stats unavailable: {error}"))?
            .into_json().map_err(|error| format!("Invalid RustingStrata stats: {error}"))
    }

    pub(super) fn ensure_strata_idle(&self, stats: &StrataStats) -> Result<(), String> {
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
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    return Err(format!("RustingStrata is not idle after waiting: {waiting} pending, {} busy, loading={}", current.busy, current.loading));
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        Ok(())
    }

    // Must be invoked only with an exclusive Lyra delegation, model action or benchmark
    // reservation. /api/load rejects unknown IDs instead of silently falling
    // back to the previously loaded model as chat/completions can do.
    pub(super) fn prepare_model(&self, model: &str, tokens: u32) -> Result<bool, String> {
        if self.id != "rustingstrata" { return Ok(false); }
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
        let stats = self.strata_stats()?;
        self.ensure_strata_idle(&stats)?;
        let before = catalog()?;
        let entry = strata_inventory_entry(&before, model.id)?;
        let admin_id = entry["id"].as_str().ok_or("Invalid RustingStrata admin model ID")?;
        let matches = |value: &Value| -> bool {
            value["options"]["ctx"].as_u64() == Some(u64::from(tokens))
                && strata_inventory_entry(value, model.id).is_ok_and(|entry|
                    entry["id"].as_str() == Some(admin_id) && entry["loaded"].as_bool() == Some(true))
        };
        let reused = matches(&before) && stats.resident() == Some(model.id) && stats.ctx == tokens;
        if !reused {
            self.request("POST", &format!("{root}/api/load"), Duration::from_secs(600))
                .send_json(json!({"model": admin_id, "options": {"ctx": tokens}}))
                .map_err(|error| format!("Could not load RustingStrata model/context: {error}"))?;
        }
        // Verify both model and requested context, including reuse.
        let after = catalog()?;
        let props: Value = self.request("GET", &format!("{root}/props"), Duration::from_secs(10))
            .call().map_err(|error| format!("RustingStrata properties unavailable: {error}"))?
            .into_json().map_err(|error| format!("Invalid RustingStrata properties: {error}"))?;
        if !matches(&after) || props["model_alias"].as_str() != Some(model.id)
            || props["default_generation_settings"]["n_ctx"].as_u64() != Some(u64::from(tokens)) {
            return Err(format!("RustingStrata did not confirm model {} at {tokens} tokens", model.id));
        }
        let stats = self.strata_stats()?;
        if stats.resident() != Some(model.id) || stats.ctx != tokens {
            return Err("RustingStrata did not confirm a resident runner".into());
        }
        Ok(reused)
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

    pub(super) fn managed_context(self, app: &App, model: &str, requested: Option<u32>) -> Result<Option<u32>, String> {
        if self == Self::Ollama { return Ok(None); }
        let saved = super::models::model_context(app, model)?;
        Self::select_context(requested, saved)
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
                id: "ollama",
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
                    id: "rustingstrata",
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
    fn qwen_coder_instruct_is_nonthinking() {
        assert!(strata_nonthinking_model("rustingstrata::hf.co-unsloth-Qwen3-Coder-30B-A3B-Instruct-GGUF-UD-Q2_K_XL"));
        assert!(strata_nonthinking_model("Qwen3-Coder-30B-A3B-Instruct-Q4_K_M"));
        assert!(!strata_nonthinking_model("Qwen3.6-35B-A3B"));
        assert!(!strata_nonthinking_model("Qwen3-30B-A3B"));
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
    fn provider_context_precedence_and_upstream_limits() {
        assert_eq!(Provider::select_context(None, None).unwrap(), None);
        assert_eq!(Provider::select_context(None, Some(32768)).unwrap(), Some(32768));
        assert_eq!(Provider::select_context(Some(16384), Some(32768)).unwrap(), Some(16384));
        assert_eq!(Provider::select_context(Some(65536), None).unwrap(), Some(65536));
        assert!(Provider::select_context(Some(255), None).is_err());
        assert!(Provider::select_context(Some((1 << 20) + 1), None).is_err());
    }
}
