//! MCP configuration storage only. Credentials are never part of a worker manifest.
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
    sync::Arc,
    hash::{Hash, Hasher},
};

use http::{StatusCode, Uri, HeaderMap, header::{HeaderName, self}};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Config {
    pub mcp_servers: BTreeMap<String, Server>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Server {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub transport: Option<Transport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u32>,
    #[serde(default)]
    pub access: AccessMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_calls: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_args_kib: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_result_kib: Option<usize>,
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub exposure: Exposure,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tool_exposure: BTreeMap<String, Exposure>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Transport {
    Stdio,
    Http,
    StreamableHttp,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Exposure {
    #[default]
    Direct,
    Hidden,
}

/// Independent, owner-selected policy. External MCP is not a filesystem sandbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    Disabled,
    #[default]
    AskUser,
    AskOrchestrator,
    Allowed,
}
pub const DEFAULT_TIMEOUT_SECS: u32 = 120;
pub const MAX_TIMEOUT_SECS: u32 = 600;
pub const MAX_ARGS_KIB: usize = 16;
pub const MAX_RESULT_KIB: usize = 48*1024;
impl Server {
    pub fn timeout_secs(&self) -> u32 { self.timeout.unwrap_or(DEFAULT_TIMEOUT_SECS).clamp(1, MAX_TIMEOUT_SECS) }
    pub fn args_limit(&self) -> usize { self.max_args_kib.unwrap_or(8).clamp(1, MAX_ARGS_KIB) * 1024 }
    pub fn result_limit(&self) -> usize { self.max_result_kib.unwrap_or(8192).clamp(1, MAX_RESULT_KIB) * 1024 }
    pub fn calls_limit(&self) -> usize { self.max_calls.unwrap_or(64).clamp(1, 512) }
}
fn enabled() -> bool {
    true
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        let mut names = BTreeSet::new();
        for (name, server) in &self.mcp_servers {
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                || !names.insert(name.replace('-', "_").to_ascii_lowercase())
            {
                return Err(format!(
                    "Недопустимое или повторяющееся имя MCP-сервера: {name:?}."
                ));
            }
            server
                .validate()
                .map_err(|error| format!("{name}: {error}"))?;
        }
        Ok(())
    }
}

impl Server {
    pub fn validate(&self) -> Result<(), &'static str> {
        match (self.command.as_deref(), self.url.as_deref(), self.transport) {
            (Some(command), None, None | Some(Transport::Stdio)) => {
                if command.trim().is_empty()
                    || command.chars().any(char::is_control)
                    || !self.headers.is_empty()
                    || self.args.iter().any(|argument| argument.contains('\0'))
                    || self
                        .cwd
                        .as_ref()
                        .is_some_and(|cwd| cwd.trim().is_empty() || cwd.contains('\0'))
                    || self
                        .env
                        .keys()
                        .any(|key| key.is_empty() || key.contains(['=', '\0']))
                {
                    return Err("Проверьте command, args, cwd и env для stdio.");
                }
            }
            (None, Some(url), None | Some(Transport::Http | Transport::StreamableHttp)) => {
                let uri = url
                    .parse::<Uri>()
                    .map_err(|_| "Укажите абсолютный HTTP(S) URL.")?;
                if !matches!(uri.scheme_str(), Some("http" | "https"))
                    || uri
                        .authority()
                        .is_none_or(|host| host.as_str().contains('@'))
                    || url.contains('#')
                {
                    return Err("Укажите абсолютный HTTP(S) URL без учётных данных или фрагмента.");
                }
                if self.cwd.is_some()
                    || !self.args.is_empty()
                    || !self.env.is_empty()
                    || self
                        .headers
                        .keys()
                        .any(|key| key.parse::<HeaderName>().is_err())
                {
                    return Err(
                        "Проверьте headers для Streamable HTTP. Поля cwd, args и env относятся к stdio.",
                    );
                }
            }
            _ => return Err("Укажите либо command для stdio, либо url для Streamable HTTP."),
        }
        if self.timeout.is_some_and(|v| v == 0) {
            return Err("Таймаут должен быть больше нуля.");
        }
        // Older configurations allowed arbitrary positive timeouts; retain
        // compatibility and bound their effective deadline in the transport.
        if self.max_calls.is_some_and(|v| !(1..=512).contains(&v))
            || self.max_args_kib.is_some_and(|v| !(1..=MAX_ARGS_KIB).contains(&v))
            || self.max_result_kib.is_some_and(|v| !(1..=MAX_RESULT_KIB).contains(&v)) {
            return Err("Лимиты MCP выходят за допустимые границы.");
        }
        if self
            .env
            .values()
            .chain(self.headers.values())
            .any(|value| value.trim_start().starts_with('!') || value.contains(['\0', '\r', '\n']))
        {
            return Err("В env и headers используйте обычные значения или ${NAME}.");
        }
        Ok(())
    }
}

pub struct Store(PathBuf, pub Arc<Mutex<()>>);

impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self(path, Arc::new(Mutex::new(())))
    }

    fn decode(bytes: io::Result<Vec<u8>>) -> io::Result<Config> {
        match bytes {
            Ok(bytes) => {
                let config: Config = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                config.validate().map_err(io::Error::other)?;
                Ok(config)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
            Err(error) => Err(error),
        }
    }

    pub async fn load(&self) -> io::Result<Config> {
        Self::decode(tokio::fs::read(&self.0).await)
    }

    // Work's guarded tools are synchronous callbacks on a blocking worker
    // inside the Pi reactor. Never re-enter Tokio to read this atomic file.
    pub fn load_blocking(&self) -> io::Result<Config> {
        Self::decode(std::fs::read(&self.0))
    }

    pub async fn save(&self, config: Config, guard: tokio::sync::OwnedMutexGuard<()>) -> io::Result<Config> {
        let path = self.0.clone();
        tokio::task::spawn_blocking(move || {
            // The writer owns the lock until the atomic replacement returns,
            // including when the caller's future is cancelled.
            let _guard = guard;
            crate::storage::write_json_pretty(&path, &config)?;
            Ok(config)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn enabled_snapshot(&self) -> io::Result<Option<Vec<u8>>> {
        let mut config = self.load().await?;
        config.mcp_servers.retain(|_, server| server.enabled);
        if config.mcp_servers.is_empty() {
            return Ok(None);
        }
        serde_json::to_vec(&config)
            .map(Some)
            .map_err(io::Error::other)
    }

    pub async fn update(&self, operation: impl FnOnce(&mut Config) -> Result<Value, Error>) -> Result<Value, Error> {
        let guard = self.1.clone().lock_owned().await;
        let mut config = self.load().await.map_err(storage_error)?;
        let result = operation(&mut config)?;
        config.validate().map_err(bad_request)?;
        self.save(config, guard).await.map_err(storage_error)?;
        Ok(result)
    }
}

pub type Error = (StatusCode, String);

pub fn bad_request(message: String) -> Error { (StatusCode::BAD_REQUEST, message) }

pub fn revision(config: &Config) -> String {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_vec(config).expect("serializable MCP settings").hash(&mut hash);
    format!("\"{:016x}\"", hash.finish())
}

pub fn storage_error(_: io::Error) -> Error {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Не удалось прочитать или сохранить настройки MCP.".into(),
    )
}


impl Store {
    pub async fn replace(&self, headers: &HeaderMap, config: Config) -> Result<Config, Error> {
        config.validate().map_err(bad_request)?;
        let guard = self.1.clone().lock_owned().await;
        let expected = headers.get(header::IF_MATCH).ok_or_else(|| (
            StatusCode::PRECONDITION_REQUIRED, "Обновите настройки MCP перед сохранением.".into()
        ))?;
        let current = self.load().await.map_err(storage_error)?;
        if expected.to_str().ok() != Some(revision(&current).as_str()) {
            return Err((StatusCode::CONFLICT, "Настройки MCP изменились. Обновите список и повторите изменения.".into()));
        }
        self.save(config, guard).await.map_err(storage_error)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn independent_access_modes_and_bounded_limits(){
        let default:Server=serde_json::from_value(json!({"command":"node"})).unwrap();
        assert_eq!(default.access,AccessMode::AskUser);
        assert_eq!(default.calls_limit(),64);
        assert_eq!(default.args_limit(),8192);
        assert_eq!(default.result_limit(),8192*1024);
        for access in ["disabled","ask_user","ask_orchestrator","allowed"]{
            let s:Server=serde_json::from_value(json!({"command":"node","access":access,"maxCalls":512,"maxArgsKib":16,"maxResultKib":49152})).unwrap();
            assert!(s.validate().is_ok());assert_eq!(s.result_limit(),48*1024*1024);
        }
        let s:Server=serde_json::from_value(json!({"command":"node","maxCalls":513})).unwrap();
        assert!(s.validate().is_err());
    }
    #[tokio::test]
    async fn replace_requires_current_revision() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("mcp-servers.json"));
        let mut headers = HeaderMap::new();
        let next = || serde_json::from_value(json!({"mcpServers":{"local":{"command":"node","enabled":false}}})).unwrap();
        assert_eq!(store.replace(&headers,next()).await.err().unwrap().0,StatusCode::PRECONDITION_REQUIRED);
        headers.insert(header::IF_MATCH,revision(&store.load().await.unwrap()).parse().unwrap());
        store.replace(&headers,next()).await.unwrap();
        assert_eq!(store.replace(&headers,Config::default()).await.err().unwrap().0,StatusCode::CONFLICT);
        assert!(store.enabled_snapshot().await.unwrap().is_none());
    }
}
