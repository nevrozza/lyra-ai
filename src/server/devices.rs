//! Owner-side setup for the existing SSH/Compute-only transport.
//! This is deliberately not a new remote administration API. These routes
//! are reachable only in the ordinary local dashboard, not Compute-only.
use std::{fs, io::{self, Write}, path::{Path, PathBuf}, sync::Arc};
use axum::{Json, Router, extract::State, http::StatusCode, routing::{get, post}};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{App, compute_worker, node};

type ApiResult<T> = Result<Json<T>, (StatusCode, String)>;

fn bad(error: impl ToString) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, error.to_string())
}
fn failed(error: impl ToString) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub(super) alias: String,
    pub(super) root: String,
    pub(super) pi_runtime: PathBuf,
    pub(super) pi_entry: PathBuf,
    pub(super) start_rustingstrata: bool,
    pub(super) tunnel_alias: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NodeProfile {
    pub(super) root: PathBuf,
    pub(super) native_checks: bool,
    pub(super) output_dirs: Vec<PathBuf>,
}

impl NodeProfile {
    fn validate(mut self) -> io::Result<Self> {
        self.root = node::validate_root(&self.root)?;
        if self.native_checks {
            super::sandbox::Policy::new(&self.root, self.output_dirs.clone())?;
        } else if !self.output_dirs.is_empty() {
            return Err(io::Error::other("Output directories require native checks"));
        }
        Ok(self)
    }
}

fn node_profile_path(data: &Path) -> PathBuf { data.join("node-profile.json") }
fn read_node_profile(data: &Path) -> io::Result<Option<NodeProfile>> {
    match fs::read(node_profile_path(data)) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
pub(super) fn load_node_for_start(data: &Path) -> io::Result<NodeProfile> {
    let profile = read_node_profile(data)?.ok_or_else(|| io::Error::other("Configure the local Node profile in Devices first"))?;
    let original = profile.root.clone();
    let validated = profile.validate()?;
    if validated.root != original { return Err(io::Error::other("Saved Node workspace changed; verify and save it locally again")); }
    Ok(validated)
}

fn profile_path(data: &Path) -> PathBuf { data.join("compute-profile.json") }
pub(super) fn token_path(data: &Path) -> PathBuf { data.join("compute-token.txt") }

fn valid_alias(alias: &str) -> bool {
    alias.len() <= 128 && alias.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && alias.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

impl Profile {
    fn validate(&self) -> io::Result<()> {
        if !valid_alias(&self.alias) || !valid_alias(&self.tunnel_alias) || self.alias == self.tunnel_alias {
            return Err(io::Error::other("Use two distinct configured SSH aliases (Node and reverse tunnel)"));
        }
        if self.root.is_empty() || self.root.len() > 4096 || self.root.chars().any(char::is_control) {
            return Err(io::Error::other("Use the exact workspace reported by the Node probe"));
        }
        compute_worker::Runtime::new(self.pi_runtime.clone(), self.pi_entry.clone())?;
        Ok(())
    }

    fn verify_binding(&self, data: &Path) -> io::Result<()> {
        if let Some(binding) = binding(data)? {
            if binding["alias"].as_str() != Some(self.alias.as_str())
                || binding["root"].as_str() != Some(self.root.as_str()) {
                return Err(io::Error::other("Existing compute catalog is pinned to a different device/root; no automatic migration or reassignment"));
            }
        }
        Ok(())
    }
}

fn binding(data: &Path) -> io::Result<Option<Value>> {
    match fs::read(data.join("compute-projects/binding.json")) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_profile(data: &Path) -> io::Result<Option<Profile>> {
    match fs::read(profile_path(data)) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_token(data: &Path) -> io::Result<Option<String>> {
    let path = token_path(data);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > 1024 {
        return Err(io::Error::other("Invalid compute token file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
            return Err(io::Error::other("Compute token file must be private (chmod 600) and not hardlinked"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("Compute token reparse point refused"));
        }
    }
    let token = fs::read_to_string(path)?.trim().to_owned();
    if !(32..=256).contains(&token.len()) || !token.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)) {
        return Err(io::Error::other("Invalid compute token"));
    }
    Ok(Some(token))
}

fn ensure_token(data: &Path) -> io::Result<()> {
    if read_token(data)?.is_some() { return Ok(()); }
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
    let token: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    fs::create_dir_all(data)?;
    let mut file = tempfile::NamedTempFile::new_in(data)?;
    file.write_all(token.as_bytes())?;
    file.as_file().sync_all()?;
    // Never overwrite an existing credential, including one created by a
    // different owner process in the meantime.
    file.persist_noclobber(token_path(data)).map_err(|error| error.error)?;
    Ok(())
}

pub(super) fn load_for_start(data: &Path) -> io::Result<Profile> {
    let profile = read_profile(data)?.ok_or_else(|| io::Error::other("No saved device profile; configure Devices in the ordinary dashboard first"))?;
    profile.validate()?;
    profile.verify_binding(data)?;
    if read_token(data)?.is_none() { return Err(io::Error::other("Saved compute token is missing; resave the profile locally")); }
    Ok(profile)
}

async fn inspect(alias: &str) -> io::Result<Value> {
    if !valid_alias(alias) { return Err(io::Error::other("Invalid SSH alias")); }
    let mut session = node::Session::connect(alias)?;
    let hello = session.request(json!({"tool":"hello"})).await?;
    if hello["protocol"] != 1 || hello["terminal"] != false
        || hello["workspace"].as_str().is_none_or(str::is_empty)
        || !["read","write","edit","mkdir","ls","instructions","status"].iter().all(|tool|
            hello["capabilities"].as_array().is_some_and(|caps| caps.iter().any(|cap| cap.as_str() == Some(*tool)))) {
        return Err(io::Error::other("Incompatible Node protocol/capabilities"));
    }
    session.close().await?;
    // Only the fields used for display; do not copy arbitrary remote JSON
    // into the persistent profile or interpret it as HTML or commands.
    Ok(json!({
        "root": hello["workspace"],
        "os": hello["os"],
        "arch": hello["arch"],
        "sandbox_backend": hello["sandbox_backend"],
        "output_dirs": hello["sandbox_output_dirs"],
        "capabilities": hello["capabilities"],
    }))
}

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/devices/setup", get(settings).post(save))
        .route("/devices/node", get(node_settings).post(save_node))
        .route("/devices/probe", post(probe))
        .route("/devices/token", post(reveal))
}

fn local_setup(app: &App) -> Result<(), (StatusCode, String)> {
    if app.compute.is_some() {
        return Err((StatusCode::FORBIDDEN, "Device setup is local-owner only".into()));
    }
    Ok(())
}

fn snapshot(data: &Path) -> ApiResult<Value> {
    let profile = read_profile(data).map_err(failed)?;
    let token_ready = read_token(data).map_err(failed)?.is_some();
    let binding = binding(data).map_err(failed)?;
    Ok(Json(json!({"profile":profile,"token_ready":token_ready,"binding":binding})))
}

async fn settings(State(app): State<Arc<App>>) -> ApiResult<Value> {
    local_setup(&app)?;
    let _guard = app.device_setup.lock().await;
    snapshot(&crate::data_directory())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe { alias: String }

async fn probe(State(app): State<Arc<App>>, Json(request): Json<Probe>) -> ApiResult<Value> {
    local_setup(&app)?;
    let _guard = app.device_setup.try_lock().map_err(|_| (StatusCode::CONFLICT, "Device setup is busy".into()))?;
    inspect(&request.alias).await.map(Json).map_err(bad)
}

async fn save(State(app): State<Arc<App>>, Json(profile): Json<Profile>) -> ApiResult<Value> {
    local_setup(&app)?;
    let _guard = app.device_setup.try_lock().map_err(|_| (StatusCode::CONFLICT, "Device setup is busy".into()))?;
    let data = crate::data_directory();
    profile.validate().map_err(bad)?;
    profile.verify_binding(&data).map_err(bad)?;
    let observed = inspect(&profile.alias).await.map_err(bad)?;
    if observed["root"].as_str() != Some(profile.root.as_str()) {
        return Err(bad("Node root changed; probe again and verify the actual remote workspace"));
    }
    ensure_token(&data).map_err(failed)?;
    crate::storage::write_json_pretty(&profile_path(&data), &profile).map_err(failed)?;
    snapshot(&data)
}

async fn reveal(State(app): State<Arc<App>>) -> ApiResult<Value> {
    local_setup(&app)?;
    let _guard = app.device_setup.lock().await;
    let data = crate::data_directory();
    if read_profile(&data).map_err(failed)?.is_none() { return Err(bad("Save a verified device profile first")); }
    let token = read_token(&data).map_err(failed)?.ok_or_else(|| bad("No saved token; resave the profile"))?;
    Ok(Json(json!({"token":token})))
}

fn node_snapshot(data: &Path) -> ApiResult<Value> {
    let profile = read_node_profile(data).map_err(failed)?;
    Ok(Json(json!({"profile":profile,"native_backend":super::sandbox::backend().ok()})))
}

async fn node_settings(State(app): State<Arc<App>>) -> ApiResult<Value> {
    local_setup(&app)?;
    let _guard = app.device_setup.lock().await;
    node_snapshot(&crate::data_directory())
}

async fn save_node(State(app): State<Arc<App>>, Json(profile): Json<NodeProfile>) -> ApiResult<Value> {
    local_setup(&app)?;
    let _guard = app.device_setup.try_lock().map_err(|_| (StatusCode::CONFLICT, "Device setup is busy".into()))?;
    let profile = tokio::task::spawn_blocking(move || profile.validate()).await.map_err(failed)?.map_err(bad)?;
    let data = crate::data_directory();
    // Existing Node sessions retain the policy captured when they started.
    crate::storage::write_json_pretty(&node_profile_path(&data), &profile).map_err(failed)?;
    node_snapshot(&data)
}
