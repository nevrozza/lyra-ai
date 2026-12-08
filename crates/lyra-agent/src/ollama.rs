use std::{
    collections::BTreeMap,
    time::{Duration, Instant, SystemTime},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::context;

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Model {
    pub(crate) name: String,
    pub(crate) size: Option<u64>,
    pub(crate) size_vram: Option<u64>,
    #[serde(skip_deserializing)]
    pub(crate) context_profile: bool,
    pub(crate) context_length: Option<u64>,
    pub(crate) expires_at: Option<String>,
}

impl Model {
    pub(crate) fn ram_bytes(&self) -> Option<u64> {
        Some(self.size?.saturating_sub(self.size_vram?))
    }

    pub(crate) fn remaining_keep_alive(&self) -> Option<Value> {
        let remaining = self.remaining_lifetime()?;
        if remaining.num_days() > 36_500 {
            return Some(json!(-1));
        }
        Some(json!(format!("{}ms", remaining.num_milliseconds().max(1))))
    }

    pub(crate) fn is_pinned(&self) -> bool {
        self.remaining_lifetime()
            .is_some_and(|remaining| remaining.num_days() > 36_500)
    }

    fn remaining_lifetime(&self) -> Option<chrono::TimeDelta> {
        let expires = DateTime::parse_from_rfc3339(self.expires_at.as_deref()?).ok()?;
        Some(expires.signed_duration_since(DateTime::<Utc>::from(SystemTime::now())))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(untagged)]
pub(crate) enum Think {
    Enabled(bool),
    Level(String),
}

#[derive(Deserialize)]
struct OllamaPs {
    models: Vec<Model>,
}

pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .try_proxy_from_env(false)
        .redirects(0)
        .timeout(timeout)
        .build()
}

pub(crate) fn running_models() -> Option<Vec<Model>> {
    running_models_checked(Duration::from_millis(800)).ok()
}

/// Resource admission must distinguish a failed API from an empty runner.
/// Keep the fast best-effort telemetry path, but allow a longer checked probe.
pub(crate) fn running_models_checked(timeout:Duration)->Result<Vec<Model>,String>{
    let response=agent(timeout)
        .get("http://127.0.0.1:11434/api/ps")
        .call().map_err(|error|format!("Ollama /api/ps request failed: {error}"))?;
    response.into_json::<OllamaPs>().map(|body|body.models)
        .map_err(|error|format!("Ollama /api/ps response invalid: {error}"))
}

pub(crate) fn same_model(left: &str, right: &str) -> bool {
    left == right
        || left.strip_suffix(":latest") == Some(right)
        || right.strip_suffix(":latest") == Some(left)
}

fn loaded_backend<'a>(entries: &'a [Model], model: &str, tokens: Option<u32>) -> Option<&'a Model> {
    if let Some(tokens) = tokens {
        let profile = context::profile(model, tokens);
        let legacy = context::alias(model);
        entries
            .iter()
            .find(|entry| entry.name == profile)
            .or_else(|| {
                entries.iter().find(|entry| {
                    entry.name == legacy && entry.context_length == Some(u64::from(tokens))
                })
            })
    } else {
        entries.iter().find(|entry| same_model(&entry.name, model))
    }
}

pub fn installed_models() -> Option<Vec<String>> {
    Some(model_catalog()?.into_keys().collect())
}

#[derive(Deserialize)]
struct CatalogEntry {
    name: Option<String>,
    model: Option<String>,
    remote_host: Option<String>,
    size: Option<u64>,
    digest: Option<String>,
}

pub(crate) fn model_catalog() -> Option<BTreeMap<String, Option<u64>>> {
    Some(model_catalog_details()?.into_iter().map(|(name, (size, _))| (name, size)).collect())
}

pub(crate) fn server_version() -> Option<String> {
    let response: Value = agent(Duration::from_millis(800))
        .get("http://127.0.0.1:11434/api/version").call().ok()?.into_json().ok()?;
    response["version"].as_str().map(str::to_owned)
}

pub(crate) fn model_catalog_details() -> Option<BTreeMap<String, (Option<u64>, Option<String>)>> {
    let models = model_tags()?
        .into_iter()
        .filter(|entry| entry.remote_host.as_deref().unwrap_or_default().is_empty())
        .filter_map(|entry| {
            Some((
                entry.name.or(entry.model)?,
                (entry.size.filter(|&size| size > 0), entry.digest),
            ))
        })
        .filter(|(name, _)| {
            !context::is_alias(name)
                && !name.to_ascii_lowercase().ends_with(":cloud")
                && crate::model_name(name).is_ok()
        })
        .collect();
    Some(models)
}

pub(crate) fn model_tag_names() -> Option<Vec<String>> {
    model_tags()?
        .into_iter()
        .map(|entry| entry.name.or(entry.model).filter(|name| !name.is_empty()))
        .collect()
}

fn model_tags() -> Option<Vec<CatalogEntry>> {
    #[derive(Deserialize)]
    struct Catalog {
        models: Vec<CatalogEntry>,
    }
    Some(
        agent(Duration::from_millis(800))
            .get("http://127.0.0.1:11434/api/tags")
            .call()
            .ok()?
            .into_json::<Catalog>()
            .ok()?
            .models,
    )
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelAction {
    Load,
    Pin,
    Unpin,
    Unload,
    Calibrate,
}

impl ModelAction {
    pub(crate) fn uses_context(self) -> bool {
        matches!(self, Self::Load | Self::Pin | Self::Calibrate)
    }
}

const SESSION_KEEP_ALIVE: &str = "5m";

pub fn change_model(
    model: &str,
    action: ModelAction,
    context_tokens: Option<u32>,
) -> Result<bool, String> {
    if matches!(action, ModelAction::Calibrate) { return Err("Ollama does not support RustingStrata calibration".into()); }
    if action.uses_context() {
        let running = running_models();
        if matches!(action, ModelAction::Load) && running.is_none() {
            return Err("Не удалось проверить загруженные модели Ollama.".into());
        }
        let resident = running
            .as_deref()
            .and_then(|entries| loaded_backend(entries, model, context_tokens));
        let backend = match resident {
            Some(entry) => entry.name.clone(),
            None => context::backend_model(model, context_tokens)?,
        };
        let keep_alive =
            if matches!(action, ModelAction::Pin) || resident.is_some_and(Model::is_pinned) {
                json!(-1)
            } else {
                json!(SESSION_KEEP_ALIVE)
            };
        return set_keep_alive(&backend, keep_alive, Duration::from_secs(180)).map(|()| true);
    }
    let alias = context::alias(model);
    let matches_model = |entry: &Model| {
        same_model(&entry.name, model) || context::profile_base(&entry.name) == Some(alias.as_str())
    };
    let loaded = running_models().ok_or("Ollama недоступна")?;
    let mut targets = loaded
        .iter()
        .filter(|entry| matches_model(entry))
        .peekable();
    if targets.peek().is_none() {
        return Ok(false);
    }
    let unload = matches!(action, ModelAction::Unload);
    let keep_alive = if unload {
        json!(0)
    } else {
        json!(SESSION_KEEP_ALIVE)
    };
    for entry in targets {
        set_keep_alive(&entry.name, keep_alive.clone(), Duration::from_secs(180))?;
    }
    if unload {
        wait_unloaded(matches_model)?;
    }
    Ok(true)
}

pub(crate) fn unload_profile(model: &str) -> Result<(), String> {
    set_keep_alive(model, serde_json::json!(0), Duration::from_secs(4))
}

// Use the raw Ollama names: telemetry maps all context variants to their
// display name, and unloading by that name could evict a pinned variant too.
pub(crate) fn unload_idle_profiles(
    loaded: &[Model], keep: impl Fn(&Model) -> bool,
) -> Result<bool, String> {
    let targets = idle_profile_names(loaded, keep);
    if targets.is_empty() { return Ok(false); }
    for name in &targets {
        unload_profile(name)?;
    }
    wait_unloaded(|entry| targets.iter().any(|name| same_model(name, &entry.name)))?;
    Ok(true)
}

fn idle_profile_names(loaded: &[Model], keep: impl Fn(&Model) -> bool) -> Vec<&str> {
    loaded.iter()
        .filter(|entry| context::is_alias(&entry.name) && !entry.is_pinned() && !keep(entry))
        .map(|entry| entry.name.as_str()).collect()
}

pub(crate) fn wait_unloaded(matches: impl Fn(&Model) -> bool) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = running_models().ok_or("Не удалось подтвердить выгрузку модели.")?;
        if !remaining.iter().any(&matches) { return Ok(()); }
        if Instant::now() >= deadline {
            return Err("Ollama ещё держит модель в памяти после команды выгрузки.".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Renew only an existing idle runner, using a finite lease so disabling
/// the preference or exiting Lyra naturally restores normal eviction.
pub(crate) fn retain_resident(model:&str)->Result<(),String>{
    let alias=context::alias(model);
    let loaded=running_models().ok_or("Ollama недоступна")?;
    for entry in loaded.iter().filter(|entry|same_model(&entry.name,model)||context::profile_base(&entry.name)==Some(alias.as_str())){
        if entry.remaining_lifetime().is_some_and(|remaining|remaining.num_seconds()>0&&remaining.num_seconds()<=120){
            set_keep_alive(&entry.name,json!(SESSION_KEEP_ALIVE),Duration::from_secs(10))?;
        }
    }
    Ok(())
}

fn set_keep_alive(
    model: &str,
    keep_alive: serde_json::Value,
    timeout: Duration,
) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Acknowledgement {
        done: bool,
    }

    let acknowledgement = agent(timeout)
        .post("http://127.0.0.1:11434/api/generate")
        .send_json(serde_json::json!({ "model": model, "prompt": "", "stream": false, "keep_alive": keep_alive }))
        .map_err(|error| format!("Ollama отклонила команду: {error}"))?
        .into_json::<Acknowledgement>()
        .map_err(|error| format!("Не удалось прочитать ответ Ollama: {error}"))?;
    if acknowledgement.done {
        Ok(())
    } else {
        Err("Ollama ещё не завершила команду.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_only_removes_idle_lyra_context_profiles() {
        let keep = context::profile("next", 65_536);
        let pinned = context::profile("next", 32_768);
        let previous = context::profile("previous", 65_536);
        let runner = |name: &str, expires_at: Option<&str>| Model {
            name: name.into(), size: None, size_vram: None, context_profile: false,
            context_length: None, expires_at: expires_at.map(str::to_owned),
        };
        let loaded = [
            runner(&keep, None), runner(&pinned, Some("9999-12-31T23:59:59Z")),
            runner(&previous, None), runner("external", None),
        ];
        let targets = idle_profile_names(&loaded, |entry| entry.name == keep);
        assert_eq!(targets, [previous]);
    }
}
