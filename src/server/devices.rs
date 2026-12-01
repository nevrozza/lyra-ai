//! Owner-side setup for the existing SSH/Compute-only transport.
//! This is deliberately not a new remote administration API. These routes
//! are reachable only in the ordinary local dashboard, not Compute-only.
use std::{fs, io::{self, Write}, path::{Path, PathBuf}, sync::Arc};
use axum::{Json, Router, extract::State, http::StatusCode, routing::{get, post}};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{App, compute_worker, node::{self, valid_alias}};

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
    #[serde(default)]
    pub(super) auto_tunnel: bool,
    #[serde(default)]
    pub(super) workspaces: Vec<super::remote_workspaces::RemoteRoot>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NodeProfile {
    pub(super) root: PathBuf,
    pub(super) native_checks: bool,
    #[serde(default)]
    pub(super) command_approval: super::node_approval::Mode,
    pub(super) output_dirs: Vec<PathBuf>,
    #[serde(default)]
    pub(super) additional: Vec<WorkspaceProfile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkspaceProfile {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(default = "enabled_default")]
    pub(super) enabled: bool,
    pub(super) root: PathBuf,
    pub(super) native_checks: bool,
    #[serde(default)]
    pub(super) command_approval: super::node_approval::Mode,
    pub(super) output_dirs: Vec<PathBuf>,
}

fn enabled_default() -> bool { true }

fn validate_workspace(root: &Path, native_checks: bool, output_dirs: &[PathBuf]) -> io::Result<PathBuf> {
    let root = node::validate_root(root)?;
    if native_checks {
        super::sandbox::Policy::new(&root, output_dirs.to_vec())?;
    } else if !output_dirs.is_empty() {
        return Err(io::Error::other("Output directories require native checks"));
    }
    Ok(root)
}

impl WorkspaceProfile {
    fn validate(mut self) -> io::Result<Self> {
        self.root = validate_workspace(&self.root, self.native_checks, &self.output_dirs)?;
        Ok(self)
    }
}

impl NodeProfile {
    fn validate(mut self) -> io::Result<Self> {
        self.root = validate_workspace(&self.root, self.native_checks, &self.output_dirs)?;
        let mut extra = Vec::new();
        for entry in self.additional {
            extra.push(if entry.enabled { entry.validate()? } else { entry });
        }
        self.additional = extra;
        let entries = self.workspaces();
        let mut all = vec![entries[0].clone()];
        all.extend(self.additional.clone());
        let roots = all.iter().map(|entry| super::remote_workspaces::RemoteRoot {
            id: entry.id.clone(), name: entry.name.clone(), root: entry.root.to_string_lossy().into_owned(),
        }).collect::<Vec<_>>();
        super::remote_workspaces::validate(&roots)?;
        for (index, entry) in entries.iter().enumerate() {
            if entries[..index].iter().any(|other| crate::run::paths_overlap(&crate::run::path_key(&entry.root), &crate::run::path_key(&other.root))) {
                return Err(io::Error::other("Authorized workspaces must not overlap"));
            }
            if entry.root.to_str().is_none() { return Err(io::Error::other("Workspace path is not UTF-8")); }
        }
        Ok(self)
    }

    pub(super) fn workspaces(&self) -> Vec<WorkspaceProfile> {
        let mut result = vec![WorkspaceProfile {
            id: super::remote_workspaces::PRIMARY.into(), name: "Remote workspace".into(), enabled: true,
            root: self.root.clone(), native_checks: self.native_checks, command_approval: self.command_approval, output_dirs: self.output_dirs.clone(),
        }];
        result.extend(self.additional.iter().filter(|entry| entry.enabled).cloned());
        result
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
    let original = profile.workspaces().into_iter().map(|entry| entry.root).collect::<Vec<_>>();
    let validated = profile.validate()?;
    if validated.workspaces().into_iter().map(|entry| entry.root).collect::<Vec<_>>() != original { return Err(io::Error::other("Saved Node workspace changed; verify and save it locally again")); }
    Ok(validated)
}

fn profile_path(data: &Path) -> PathBuf { data.join("compute-profile.json") }
fn token_path(data: &Path) -> PathBuf { data.join("compute-token.txt") }

impl Profile {
    pub(super) fn active_roots(&self) -> Vec<super::remote_workspaces::RemoteRoot> {
        if self.workspaces.is_empty() { vec![super::remote_workspaces::primary(self.root.clone())] }
        else { self.workspaces.clone() }
    }

    fn validate(&self) -> io::Result<compute_worker::Runtime> {
        if !valid_alias(&self.alias) || !valid_alias(&self.tunnel_alias) || self.alias == self.tunnel_alias {
            return Err(io::Error::other("Use two distinct configured SSH aliases (Node and reverse tunnel)"));
        }
        if self.root.is_empty() || self.root.len() > 4096 || self.root.chars().any(char::is_control) {
            return Err(io::Error::other("Use the exact workspace reported by the Node probe"));
        }
        if (super::pairing::managed(&self.alias) || super::pairing::managed(&self.tunnel_alias))
            && (self.alias != super::pairing::NODE || self.tunnel_alias != super::pairing::TUNNEL || !self.auto_tunnel) {
            return Err(io::Error::other("Managed pairing requires both generated aliases and automatic tunneling"));
        }
        let roots = self.active_roots();
        super::remote_workspaces::validate(&roots)?;
        if !roots.iter().any(|root| root.id == super::remote_workspaces::PRIMARY && root.root == self.root) {
            return Err(io::Error::other("Primary workspace must retain its original root"));
        }
        compute_worker::Runtime::new(self.pi_runtime.clone(), self.pi_entry.clone())
    }

    async fn verify_node(&self) -> io::Result<()> {
        let mut session = node::Session::connect(&self.alias)?;
        let (offered, hello) = session.select_workspace(None).await?;
        session.close().await?;
        if hello["workspace"].as_str() != Some(self.root.as_str())
            || self.active_roots().iter().any(|root| !offered.contains(root)) {
            return Err(io::Error::other("Selected workspaces changed; probe again and verify the remote directories"));
        }
        if self.auto_tunnel { validate_tunnel(&self.alias, &self.tunnel_alias).await?; }
        Ok(())
    }

    fn verify_binding(&self, data: &Path) -> io::Result<()> {
        super::remote_workspaces::verify_existing(&data.join("compute-projects"), &self.alias, &self.active_roots())?;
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
    read_token_file(&token_path(data))
}

fn read_token_file(path: &Path) -> io::Result<Option<String>> {
    let meta = match fs::symlink_metadata(path) {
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
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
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
    use std::io::Read;
    let mut token = String::new();
    fs::File::open(path)?.take(1025).read_to_string(&mut token)?;
    if token.len() > 1024 { return Err(io::Error::other("Oversized compute token file")); }
    let token = token.trim().to_owned();
    if !(32..=256).contains(&token.len()) || !token.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)) {
        return Err(io::Error::other("Invalid compute token"));
    }
    Ok(Some(token))
}

fn ensure_token(data: &Path) -> io::Result<()> {
    if read_token(data)?.is_some() { return Ok(()); }
    create_token(data, false)
}

fn create_token(data: &Path, replace: bool) -> io::Result<()> {
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
    let token: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    fs::create_dir_all(data)?;
    let mut file = tempfile::NamedTempFile::new_in(data)?;
    file.write_all(token.as_bytes())?;
    file.as_file().sync_all()?;
    // Never overwrite an existing credential, including one created by a
    // different owner process in the meantime.
    if replace {
        file.persist(token_path(data)).map_err(|error| error.error)?;
    } else {
        file.persist_noclobber(token_path(data)).map_err(|error| error.error)?;
    }
    Ok(())
}

fn load_for_start(data: &Path) -> io::Result<(Profile, compute_worker::Runtime, String)> {
    let profile = read_profile(data)?.ok_or_else(|| io::Error::other("No saved device profile; configure Devices in the ordinary dashboard first"))?;
    let runtime = profile.validate()?;
    profile.verify_binding(data)?;
    let token = read_token(data)?.ok_or_else(|| io::Error::other("Saved compute token is missing; resave the profile locally"))?;
    Ok((profile, runtime, token))
}

/// Both saved and manual launch paths produce one validated configuration.
/// The CLI arguments themselves are never rewritten to simulate a manual launch.
pub(super) struct ComputeLaunch {
    pub(super) alias: String,
    pub(super) root: String,
    pub(super) roots: Vec<super::remote_workspaces::RemoteRoot>,
    pub(super) runtime: compute_worker::Runtime,
    pub(super) token: String,
    pub(super) tunnel: Option<String>,
    pub(super) start_rustingstrata: bool,
}

impl ComputeLaunch {
    pub(super) fn from_options(options: &crate::Options, data: &Path) -> io::Result<Option<Self>> {
        if options.compute_saved {
            let (profile, runtime, token) = load_for_start(data)?;
            let roots = profile.active_roots();
            return Ok(Some(Self {
                alias: profile.alias, root: profile.root, roots, runtime, token,
                tunnel: profile.auto_tunnel.then_some(profile.tunnel_alias),
                start_rustingstrata: profile.start_rustingstrata,
            }));
        }
        let Some(alias) = &options.compute_node else { return Ok(None); };
        if !valid_alias(alias) || alias == super::pairing::TUNNEL {
            return Err(io::Error::other("Invalid Compute-only Node alias"));
        }
        let missing = || io::Error::other("Compute-only requires a root, private token and protected runtime");
        let root = options.compute_root.clone().ok_or_else(missing)?;
        let roots = vec![super::remote_workspaces::primary(root.clone())];
        super::remote_workspaces::validate(&roots)?;
        let token = read_token_file(options.compute_token_file.as_deref().ok_or_else(missing)?)?
            .ok_or_else(|| io::Error::other("Compute-only token file is missing"))?;
        let runtime = compute_worker::Runtime::new(
            options.compute_pi_runtime.clone().ok_or_else(missing)?,
            options.compute_pi_entry.clone().ok_or_else(missing)?,
        )?;
        Ok(Some(Self { alias:alias.clone(), root, roots, runtime, token, tunnel:None,
            start_rustingstrata:options.compute_start_rustingstrata }))
    }
}

/// Owner-side preflight: validate the saved profile and exact advertised
/// workspace identities without starting a server or executing a command.
pub(super) async fn check_compute_profile() -> io::Result<()> {
    let (profile, _, _) = load_for_start(&crate::data_directory())?;
    profile.verify_node().await?;
    println!("Saved Compute-only profile and advertised Node workspaces verified; tunnel and OS isolation are not runtime-tested.");
    Ok(())
}

async fn inspect(alias: &str) -> io::Result<Value> {
    let mut session = node::Session::connect(alias)?;
    let (roots, hello) = session.select_workspace(None).await?;
    session.close().await?;
    // Only the fields used for display; do not copy arbitrary remote JSON
    // into the persistent profile or interpret it as HTML or commands.
    Ok(json!({
        "root": hello["workspace"],
        "workspaces": roots,
        "os": hello["os"],
        "arch": hello["arch"],
        "sandbox_backend": hello["sandbox_backend"],
        "output_dirs": hello["sandbox_output_dirs"],
        "command_approval": hello["command_approval"],
        "capabilities": hello["capabilities"],
    }))
}

pub(super) fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/devices/setup", get(settings).post(save))
        .route("/devices/node", get(node_settings).post(save_node))
        .route("/devices/node/access", get(node_access_status).post(node_access_change))
        .route("/devices/node/approvals", get(node_approvals))
        .route("/devices/node/approvals/{id}", post(node_decide))
        .route("/devices/node/approvals/{id}/stop", post(node_stop))
        .route("/devices/pairing", get(pairing_settings).post(enroll_pairing))
        .route("/devices/pairing/authorize", post(authorize_pairing))
        .route("/devices/pairing/rotate", post(rotate_pairing))
        .route("/devices/pairing/revoke", post(revoke_pairing))
        .route("/devices/runtime/install", post(install_runtime))
        .route("/devices/runtime", get(runtime_inventory))
        .route("/devices/runtime/remove", post(remove_runtime))
        .route("/devices/probe", post(probe))
        .route("/devices/token", post(reveal))
        .route("/devices/token/rotate", post(rotate))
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
    Ok(Json(json!({"profile":profile,"token_ready":token_ready,"binding":binding,
        "runtime_install_supported":super::managed_runtime::supported(),
        "managed_runtime":super::managed_runtime::last()})))
}

async fn settings(State(app): State<Arc<App>>) -> ApiResult<Value> {
    local_setup(&app)?;
    let _guard = app.device_setup.lock().await;
    snapshot(&crate::data_directory())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallRuntime {
    version: String,
    confirmed: bool,
}

async fn install_runtime(State(app): State<Arc<App>>, Json(request): Json<InstallRuntime>) -> ApiResult<Value> {
    local_setup(&app)?;
    if !request.confirmed { return Err(bad("Explicit local installation confirmation required")); }
    let _guard = app.device_setup.try_lock().map_err(|_| (StatusCode::CONFLICT, "Device setup is busy".into()))?;
    if app.task.borrow().closed() { return Err(bad("Lyra is stopping")); }
    let installed = super::managed_runtime::install(request.version).await.map_err(bad)?;
    Ok(Json(json!({"runtime":installed})))
}

async fn runtime_inventory(State(app): State<Arc<App>>) -> ApiResult<super::managed_runtime::Inventory> {
    local_setup(&app)?;
    let _guard = app.device_setup.lock().await;
    tokio::task::spawn_blocking(super::managed_runtime::inventory)
        .await.map_err(failed)?.map(Json).map_err(bad)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveRuntime {
    id: String,
    confirmed: bool,
}

async fn remove_runtime(State(app): State<Arc<App>>, Json(request): Json<RemoveRuntime>) -> ApiResult<Value> {
    local_setup(&app)?;
    if !request.confirmed { return Err(bad("Explicit local removal confirmation required")); }
    // The blocking operation owns the setup lock, even if the HTTP caller
    // disconnects. Profile save/install cannot race a detached removal.
    tokio::task::spawn_blocking(move || {
        let _guard = app.device_setup.try_lock().map_err(|_| (StatusCode::CONFLICT, "Device setup is busy".into()))?;
        if app.task.borrow().closed() || app.task.borrow().busy() {
            return Err(bad("Stop active work before removing a managed runtime"));
        }
        let profile = read_profile(&crate::data_directory()).map_err(failed)?;
        super::managed_runtime::remove(&request.id, profile.as_ref().map(|p| p.pi_runtime.as_path())).map_err(bad)?;
        Ok(Json(json!({"removed":true})))
    }).await.map_err(failed)?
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
    profile.verify_node().await.map_err(bad)?;
    ensure_token(&data).map_err(failed)?;
    crate::storage::write_json_pretty(&profile_path(&data), &profile).map_err(failed)?;
    snapshot(&data)
}

async fn rotate(State(app): State<Arc<App>>) -> ApiResult<Value> {
    local_setup(&app)?;
    let _guard = app.device_setup.lock().await;
    let data = crate::data_directory();
    if read_profile(&data).map_err(failed)?.is_none() {
        return Err(bad("Save a verified device profile first"));
    }
    // Existing compute server cannot be active under the same data-directory
    // lock. Do not silently rotate another running server's in-memory token.
    let existing = read_token(&data).map_err(failed)?;
    create_token(&data, existing.is_some()).map_err(failed)?;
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
    Ok(Json(json!({"profile":profile,"native_backend":super::sandbox::backend().ok(),"pairing_info":super::pairing::local_info()})))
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
    if let Some(old) = read_node_profile(&data).map_err(failed)? {
        for entry in &old.additional {
            if !profile.additional.iter().any(|new| new.id == entry.id && new.root == entry.root) {
                return Err(bad("Retain existing workspace identities; disable them instead of removing or changing their roots"));
            }
        }
    }
    // Revoke the current generation before publishing new permissions.
    // Even a failed save leaves old sessions invalidated, not reauthorized.
    super::node_access::change_policy(|| crate::storage::write_json_pretty(&node_profile_path(&data), &profile)).map_err(failed)?;
    node_snapshot(&data)
}


// The two aliases are deliberately configured by the owner in OpenSSH.
// Reject extra forwarding and proxy/remote command configuration before
// starting a managed tunnel. The owner-controlled SSH configuration must
// remain unchanged during startup.
async fn ssh_config(alias: &str) -> io::Result<std::collections::BTreeMap<String, String>> {
    if !valid_alias(alias) { return Err(io::Error::other("Invalid SSH alias")); }
    let mut command = tokio::process::Command::new("ssh");
    super::pairing::configure(&mut command, alias)?;
    command.args(["-G", "--", alias])
        .stdin(std::process::Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(10), command.output())
        .await.map_err(|_| io::Error::other("SSH configuration inspection timed out"))??;
    if !output.status.success() || output.stdout.len() > 1024 * 1024 {
        return Err(io::Error::other("Could not inspect SSH alias configuration"));
    }
    let config = String::from_utf8(output.stdout).map_err(io::Error::other)?;
    let mut fields = std::collections::BTreeMap::new();
    for line in config.lines() {
        if let Some((key, value)) = line.split_once(' ') {
            fields.entry(key.to_ascii_lowercase()).and_modify(|previous: &mut String| {
                previous.push('\n'); previous.push_str(value.trim());
            }).or_insert_with(|| value.trim().to_owned());
        }
    }
    Ok(fields)
}

type SshConfig = std::collections::BTreeMap<String, String>;

async fn validate_tunnel(node_alias: &str, tunnel_alias: &str) -> io::Result<(SshConfig, SshConfig)> {
    if (super::pairing::managed(node_alias) || super::pairing::managed(tunnel_alias))
        && (node_alias != super::pairing::NODE || tunnel_alias != super::pairing::TUNNEL) {
        return Err(io::Error::other("Use both managed pairing aliases together"));
    }
    let node = ssh_config(node_alias).await?;
    let tunnel = ssh_config(tunnel_alias).await?;
    for key in ["hostname", "port"] {
        if node.get(key).is_none() || node.get(key) != tunnel.get(key) {
            return Err(io::Error::other("Node and tunnel aliases must resolve to the same SSH host and port"));
        }
    }
    for key in ["localforward", "remoteforward", "dynamicforward", "remotecommand",
                "proxycommand", "proxyjump", "localcommand"] {
        if tunnel.get(key).is_some_and(|value| !value.is_empty() && value != "none") {
            return Err(io::Error::other(format!("Managed tunnel alias must not configure {key}")));
        }
    }
    Ok((node, tunnel))
}

fn spawn_tunnel(tunnel_alias: &str) -> io::Result<tokio::process::Child> {
    let mut command = tokio::process::Command::new("ssh");
    super::pairing::configure(&mut command, tunnel_alias)?;
    let child = command.args(["-N", "-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
            "-o", "ExitOnForwardFailure=yes", "-o", "ForwardAgent=no", "-o", "ForwardX11=no",
            "-o", "ControlMaster=no", "-o", "ControlPath=none", "-o", "PermitLocalCommand=no",
            "-o", "ForkAfterAuthentication=no", "-o", "ClearAllForwardings=no",
            "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3",
            "-R", "127.0.0.1:8788:127.0.0.1:8788", "--", tunnel_alias])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true).spawn()?;
    println!("Starting managed reverse SSH tunnel (await SSH authentication/forwarding)");
    Ok(child)
}

/// Own exactly one reverse-forward process. This never reconnects a Node
/// session, replays a task/RPC, or changes the Compute-only listener.
pub(super) struct ManagedTunnel {
    node_alias: String,
    tunnel_alias: String,
    config: (SshConfig, SshConfig),
    child: tokio::process::Child,
    started: tokio::time::Instant,
}

impl ManagedTunnel {
    pub(super) async fn start(node_alias: String, tunnel_alias: String) -> io::Result<Self> {
        let config = validate_tunnel(&node_alias, &tunnel_alias).await?;
        let child = spawn_tunnel(&tunnel_alias)?;
        Ok(Self { node_alias, tunnel_alias, config, child, started: tokio::time::Instant::now() })
    }

    /// Keep this future owned by the server's select, not a detached task.
    /// Cancellation drops the SSH child (kill_on_drop) even during backoff.
    pub(super) async fn supervise(tunnel: Option<Self>, supervisor: Option<&super::launcher_control::Supervisor>) -> io::Result<()> {
        use std::time::Duration;
        let Some(mut tunnel) = tunnel else {
            return std::future::pending::<io::Result<()>>().await;
        };
        let mut delay = Duration::from_secs(2);
        let mut attempt = 0u64;
        loop {
            if let Some(supervisor) = supervisor { supervisor.tunnel_status("process_active", attempt); }
            // Wait for the previous child to actually exit before any restart.
            // If wait fails, ownership is uncertain: stop rather than overlap.
            let status = tunnel.child.wait().await.map_err(|error|
                io::Error::other(format!("Cannot supervise managed SSH tunnel: {error}")))?;
            if tunnel.started.elapsed() >= Duration::from_secs(120) {
                delay = Duration::from_secs(2);
                attempt = 0;
            }
            attempt = attempt.saturating_add(1);
            if let Some(supervisor) = supervisor { supervisor.tunnel_status("retrying", attempt); }
            eprintln!("Managed SSH tunnel ended ({status}); reconnect attempt {attempt} in {}s. Local Compute-only MCP remains active; no Node operations are replayed.", delay.as_secs());
            tokio::time::sleep(delay).await;
            // Do not silently adopt new SSH routing or trust settings while a
            // protected server and its saved workspace binding are running.
            let config = validate_tunnel(&tunnel.node_alias, &tunnel.tunnel_alias).await
                .map_err(|error| io::Error::other(format!("Managed SSH configuration revalidation failed; restart Compute-only after local verification: {error}")))?;
            if config != tunnel.config {
                return Err(io::Error::other("Managed SSH configuration changed; restart Compute-only after local verification"));
            }
            tunnel.child = spawn_tunnel(&tunnel.tunnel_alias)?;
            tunnel.started = tokio::time::Instant::now();
            delay = (delay * 2).min(Duration::from_secs(60));
        }
    }
}

async fn pairing_settings(State(app): State<Arc<App>>) -> ApiResult<Value> {
    local_setup(&app)?;
    let _guard = app.device_setup.lock().await;
    Ok(Json(json!({"pairing":super::pairing::current().map_err(failed)?})))
}

async fn enroll_pairing(State(app): State<Arc<App>>, Json(request): Json<super::pairing::Enrollment>) -> ApiResult<Value> {
    local_setup(&app)?;
    let _guard = app.device_setup.try_lock().map_err(|_| (StatusCode::CONFLICT, "Device setup is busy".into()))?;
    if binding(&crate::data_directory()).map_err(failed)?.is_some() {
        return Err(bad("Existing compute catalog is pinned; creating a new pairing would change its trust binding. Use the existing configuration"));
    }
    let pairing = super::pairing::enroll(request).await.map_err(bad)?;
    Ok(Json(json!({"pairing":pairing})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Authorization {
    bundle: super::pairing::Bundle,
    confirmed: bool,
}

async fn authorize_pairing(State(app): State<Arc<App>>, Json(request): Json<Authorization>) -> ApiResult<Value> {
    local_setup(&app)?;
    if !request.confirmed { return Err(bad("Explicit laptop owner confirmation is required")); }
    // The blocking writer owns the mutex until publication, even if the
    // HTTP request is cancelled while the operation is still in progress.
    tokio::task::spawn_blocking(move || {
        let _guard = app.device_setup.try_lock().map_err(|_| (StatusCode::CONFLICT, "Device setup is busy".into()))?;
        load_node_for_start(&crate::data_directory()).map_err(bad)?;
        super::pairing::authorize(request.bundle).map(Json).map_err(bad)
    }).await.map_err(failed)?
}

async fn rotate_pairing(State(app): State<Arc<App>>, Json(request): Json<Authorization>) -> ApiResult<Value> {
    local_setup(&app)?;
    if !request.confirmed { return Err(bad("Explicit compute owner confirmation is required")); }
    let _guard = app.device_setup.try_lock().map_err(|_| (StatusCode::CONFLICT, "Device setup is busy".into()))?;
    // Only the existing pairing is eligible. No host, alias, root or
    // account parameters can be supplied by this endpoint.
    super::pairing::rotate(request.bundle).await.map(Json).map_err(bad)
}

async fn revoke_pairing(State(app): State<Arc<App>>, Json(request): Json<Authorization>) -> ApiResult<Value> {
    local_setup(&app)?;
    if !request.confirmed { return Err(bad("Explicit laptop owner confirmation is required")); }
    // Revocation must remain possible when the saved Node profile is
    // invalid or missing. Keep serialization through caller cancellation.
    tokio::task::spawn_blocking(move || {
        let _guard = app.device_setup.try_lock().map_err(|_| (StatusCode::CONFLICT, "Device setup is busy".into()))?;
        super::pairing::revoke(request.bundle).map(Json).map_err(bad)
    }).await.map_err(failed)?
}

async fn node_approvals(State(app): State<Arc<App>>) -> ApiResult<Value> {
    local_setup(&app)?;
    let pending = tokio::task::spawn_blocking(super::node_approval::pending).await.map_err(failed)?.map_err(failed)?;
    Ok(Json(json!({"pending":pending})))
}

async fn node_decide(State(app): State<Arc<App>>, axum::extract::Path(id): axum::extract::Path<String>,
    Json(decision): Json<super::node_approval::Decision>) -> ApiResult<Value> {
    local_setup(&app)?;
    tokio::task::spawn_blocking(move || super::node_approval::decide(&id, decision)).await.map_err(failed)?.map_err(bad)?;
    Ok(Json(json!({"accepted":true})))
}

async fn node_stop(State(app): State<Arc<App>>, axum::extract::Path(id): axum::extract::Path<String>) -> ApiResult<Value> {
    local_setup(&app)?;
    tokio::task::spawn_blocking(move || super::node_approval::stop(&id)).await.map_err(failed)?.map_err(bad)?;
    Ok(Json(json!({"accepted":true})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccessChange {
    blocked: bool,
}

async fn node_access_status(State(app): State<Arc<App>>) -> ApiResult<Value> {
    local_setup(&app)?;
    let state = tokio::task::spawn_blocking(super::node_access::status).await.map_err(failed)?.map_err(failed)?;
    Ok(Json(json!({"blocked":state.blocked})))
}

async fn node_access_change(State(app): State<Arc<App>>, Json(request): Json<AccessChange>) -> ApiResult<Value> {
    local_setup(&app)?;
    // Do not wait for the device setup mutex (an SSH probe may be in flight).
    let state = tokio::task::spawn_blocking(move || super::node_access::set_blocked(request.blocked))
        .await.map_err(failed)?.map_err(failed)?;
    Ok(Json(json!({"blocked":state.blocked})))
}
