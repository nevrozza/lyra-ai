use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{App, rustingstrata};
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

    pub(super) fn managed_context(self, requested: Option<u32>) -> Result<Option<u32>, String> {
        let ceiling = match self {
            Self::Ollama => return Ok(None),
            Self::RustingStrata => rustingstrata::CONTEXT_TOKENS,
        };
        let window = requested.unwrap_or(ceiling);
        if window > ceiling {
            return Err(format!(
                "Context window {window} exceeds the provider's configured limit of {ceiling} tokens"
            ));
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
    fn provider_context_matches_server_limit_and_accepts_smaller_windows() {
        let provider = Provider::RustingStrata;
        assert_eq!(
            provider.managed_context(None).unwrap(),
            Some(rustingstrata::CONTEXT_TOKENS)
        );
        assert_eq!(provider.managed_context(Some(1024)).unwrap(), Some(1024));
        assert!(
            provider
                .managed_context(Some(rustingstrata::CONTEXT_TOKENS + 1))
                .is_err()
        );
        assert_eq!(Provider::Ollama.managed_context(Some(1024)).unwrap(), None);
    }
}
