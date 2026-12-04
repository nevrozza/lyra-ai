//! Local owner-authorized workspace execution, never a compute-side shell.
use std::{fs, io, path::{Component, Path}, sync::Arc, time::Duration};
use super::workspace_locks::{FileClaims,ProjectLease};
use serde::Deserialize;
use serde_json::{Value, json};
use lyra_workspace::write_scope::FileVersions;
#[cfg(unix)]
use lyra_workspace::write_scope::mutate_scoped;
#[cfg(not(unix))]
use lyra_workspace::write_scope::mutate_with_resolver;
use lyra_protocol::workspace_wire::{VERSION, MAX_FRAME};
use lyra_protocol::workspace_wire::encode_frame;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u64,
    id: u64,
    request: Value,
}

fn relative_path(request: &Value) -> io::Result<&Path> {
    let path = request["path"].as_str().ok_or_else(|| invalid("Expected a relative path"))?;
    let path = Path::new(path);
    if path.as_os_str().is_empty()
        || path.components().any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(invalid("Node paths must be relative to the authorized workspace"));
    }
    if path.components().any(|part| matches!(part, Component::Normal(name) if name.to_string_lossy().eq_ignore_ascii_case(".git"))) {
        return Err(invalid("Direct access to Git metadata is disabled on remote Node"));
    }
    Ok(path)
}

pub(super) struct Workspace<'a> {
    root: &'a Path,
    root_guard: super::remote_fs::Root,
    versions: FileVersions,
    lease: Arc<ProjectLease>,
    claims: FileClaims,
    native_backend: Option<&'static str>,
    compute: Option<&'a lyra_protocol::client_link::Handle>,
    disconnected: &'a std::sync::atomic::AtomicBool,
    admission: &'a super::node_access::Admission,
    mode: Option<bool>, // Some(true) = review, immutable after negotiation
    agent_context:Option<super::agent_settings::RunContext>,
    mcp_run:Option<super::mcp_runtime::Run>,
}

impl Workspace<'_> {
    pub(super) fn mcp_available(&self)->bool{self.mode==Some(false)&&self.mcp_run.as_ref().is_some_and(|run|run.available())}
    pub(super) fn native_available(&self)->bool{self.native_backend.is_some()}
    pub(super) fn check(&self)->io::Result<()> {
        check_compute(self.compute)?;
        self.admission.check()?;
        self.root_guard.check()?;
        if self.disconnected.load(std::sync::atomic::Ordering::Acquire){return Err(invalid("Workspace session stopped"))}
        Ok(())
    }
    fn run_command(&self, script: &str) -> io::Result<Value> {
        if script.trim().is_empty() || script.len() > 4000 || script.contains('\0') {
            return Err(invalid("Expected a nonempty native command (max 4000 bytes)"));
        }
        let backend = self.native_backend.ok_or_else(|| invalid("Sandbox unavailable"))?;
        let policy = super::sandbox::Policy::default();
        let pending = super::node_approval::begin(self.root, script, backend, policy.output_dirs(),
            self.mode == Some(true), || {
                check_compute(self.compute)?;
                self.admission.check()?;
                self.root_guard.check()?;
                if self.disconnected.load(std::sync::atomic::Ordering::Acquire) {
                    return Err(invalid("NODE_DISCONNECTED: command cancelled before execution"));
                }
                Ok(())
            })?;
        // Capture only the immutable cancellation inputs, not the workspace's
        // mutable tool/MCP state. Native supervision runs on its own thread
        // because local Pi can call this while driving an async runtime.
        let admission=self.admission;let guard=&self.root_guard;
        let disconnected=self.disconnected;let compute=self.compute;
        let cancelled = || {
            pending.stopped() || check_compute(compute).is_err() || admission.revoked() || guard.check().is_err() || disconnected.load(std::sync::atomic::Ordering::Acquire)
        };
        // Native reads bypass the per-file RPC guards. Inspect the tree
        // after owner approval, close to actual execution, and remain
        // cancellable throughout preparation.
        let _native=self.lease.native.try_write().map_err(|_|invalid("WORKSPACE_BUSY: another guarded operation is active; continue independent work before retrying the check"))?;
        self.root_guard.check_native_tree(&cancelled)?;
        let root=self.root;
        std::thread::scope(|scope|scope.spawn(||lyra_workspace::command::run_native_check(&crate::data_directory(),root,script,&policy,cancelled))
            .join().map_err(|_|io::Error::other("Native command supervisor failed"))?)
    }

    pub(super) fn execute(&mut self, request: &Value) -> io::Result<Value> {
        self.check()?;
        match request["tool"].as_str() {
            Some("hello") => {
                let mut capabilities = vec!["read", "write", "edit", "mkdir", "ls", "instructions", "status", "set_session_mode", "prepare_write", "load_skill", "client_mcp"];
                if self.native_backend.is_some() { capabilities.push("run_sandboxed_check"); }
                Ok(json!({
                "protocol": VERSION,
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "workspace": self.root.to_string_lossy(),
                "capabilities": capabilities,
                "sandbox_backend": self.native_backend,
                "sandbox_output_dirs": [],
                "command_approval": "ask",
                "concurrency": 1,
                "terminal": false,
            }))
            },
            Some("set_session_mode") => {
                if self.mode.is_some() { return Err(invalid("Session mode is immutable")); }
                self.mode = Some(match request["mode"].as_str() {
                    Some("review") => true,
                    Some("work") => false,
                    _ => return Err(invalid("Expected review or work mode")),
                });
                Ok(json!({}))
            },
            Some("run_sandboxed_check") => {
                if self.native_backend.is_none() { return Err(invalid("SANDBOX_UNAVAILABLE: native checks are not authorized")); }
                let script = request["command"].as_str().ok_or_else(|| invalid("Expected command"))?;
                self.run_command(script)
            },
            Some("run_sandboxed_build") => Err(invalid("SANDBOX_UNAVAILABLE: no owner-authorized persistent output directories")),
            Some("status") => Ok(json!({
                "unresolved_conflicts": self.versions.unresolved_conflicts(),
            })),
            Some("ls") => {
                #[cfg(unix)]
                {
                    let relative = if request["path"].as_str() == Some(".") { None }
                        else { Some(relative_path(request)?) };
                    self.root_guard.list(relative)
                }
                #[cfg(not(unix))]
                {
                let target = if request["path"].as_str() == Some(".") {
                    self.root.to_path_buf()
                } else {
                    self.root_guard.resolve(relative_path(request)?, true)?
                };
                let mut entries = Vec::new();
                let mut truncated = false;
                for entry in fs::read_dir(target)? {
                    let entry = entry?;
                    if entries.len() == 1000 { truncated = true; break; }
                    let kind = entry.file_type()?;
                    entries.push(json!({"name": entry.file_name().to_string_lossy(),
                        "type": if kind.is_symlink() { "symlink" } else if kind.is_dir() { "directory" } else if kind.is_file() { "file" } else { "other" }}));
                }
                self.root_guard.check()?;
                Ok(json!({"entries": entries, "truncated": truncated}))
                }
            }
            Some("instructions") => {
                let review=self.mode==Some(true);
                let role=match (review,request["role"].as_str()){
                    (true,None|Some("review"))=>"review",
                    (false,None|Some("implement"))=>"implement",
                    (false,Some("fix"))=>"fix",
                    _=>return Err(invalid("Role is incompatible with workspace session mode")),
                };
                if self.agent_context.is_none(){
                    let settings=super::agent_settings::current()?;
                    self.agent_context=Some(settings.context(role)?);
                    // Invalid or unavailable MCP configuration must not grant a
                    // capability, nor prevent unrelated guarded file work.
                    if !review{self.mcp_run=settings.mcp_runtime.snapshot(settings.mcp_store()).ok();}
                }
                let context=self.agent_context.as_ref().expect("agent context");
                let bytes = match self.root_guard.read(Path::new("AGENTS.md"), 48 * 1024) {
                    Ok((_, bytes)) => bytes,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
                    Err(error) => return Err(error),
                };
                let text = String::from_utf8(bytes).map_err(|_| invalid("Remote AGENTS.md is not UTF-8"))?;
                Ok(json!({"text":text,"global":context.global,"role":context.role,"skills":context.catalog,"mcp_available":self.mcp_available()}))
            }
            Some("load_skill")=>self.agent_context.as_ref().ok_or_else(||invalid("Initialize agent instructions before using skills"))?.load(request),
            Some("list_mcp_tools")=>{
                if !self.mcp_available(){return Err(invalid("Client MCP is not available in this Work session"))}
                let settings=super::agent_settings::current()?;
                self.mcp_run.as_ref().expect("MCP run").catalog(&settings.mcp_runtime,settings.mcp_store())
            }
            Some("call_mcp_tool")=>{
                if !self.mcp_available(){return Err(invalid("Client MCP is not available in this Work session"))}
                if !request.as_object().is_some_and(|obj|obj.keys().all(|key|matches!(key.as_str(),"tool"|"tool_call_id"|"server"|"name"|"arguments"))){
                    return Err(invalid("Unexpected MCP invocation fields"))
                }
                let settings=super::agent_settings::current()?;
                let mut run=self.mcp_run.take().expect("MCP run");
                let result=run.call(&settings.mcp_runtime,settings.mcp_store(),self.root,request,&||self.check());
                self.mcp_run=Some(run);
                result
            }
            Some("read") => {
                relative_path(request)?;
                self.versions.read_scoped(&self.root_guard, &request.to_string())
            }
            Some("prepare_write") => {
                if self.mode != Some(false) { return Err(invalid("Work session required")); }
                let relative=relative_path(request)?;
                let intent=request["intent"].as_str().ok_or_else(||invalid("Expected create, edit or replace intent"))?;
                let _native=self.lease.native.try_read().map_err(|_|invalid("WORKSPACE_BUSY: native check active; work elsewhere"))?;
                let _operation=self.lease.mutation.lock().map_err(|_|invalid("Workspace lock unavailable"))?;
                self.admission.check()?;
                let target=self.root_guard.resolve(relative,false)?;
                let newly=match self.claims.claim(&target){
                    Ok(newly)=>newly,Err(error)=>{self.versions.conflict(&target,&error);return Err(error)}
                };
                if let Err(error)=self.versions.preflight_scoped(&self.root_guard,relative,intent){
                    if newly{self.claims.release(&target);}
                    return Err(error)
                }
                Ok(json!({"reserved":true,"intent":intent}))
            }
            Some("write" | "edit" | "mkdir") => {
                if self.mode != Some(false) { return Err(invalid("Work session required")); }
                let relative=relative_path(request)?;
                let directory=request["tool"]=="mkdir";
                let _native=self.lease.native.try_read().map_err(|_|invalid("WORKSPACE_BUSY: native check active; work elsewhere"))?;
                let _operation=self.lease.mutation.lock().map_err(|_|invalid("Workspace lock unavailable"))?;
                self.admission.check()?;
                let target=self.root_guard.resolve(relative,directory)?;
                let claim=if directory{self.claims.check_directory(&target).map(|_|false)}else{self.claims.claim(&target)};
                let newly=match claim{
                    Ok(newly)=>newly,Err(error)=>{self.versions.conflict(&target,&error);return Err(error)}
                };
                #[cfg(unix)]
                let result={
                    let admission = self.admission;
                    let disconnected = self.disconnected;
                    let compute=self.compute;
                    mutate_scoped(&self.root_guard, &mut self.versions, &request.to_string(), || {
                        check_compute(compute)?;
                        admission.check()?;
                        if disconnected.load(std::sync::atomic::Ordering::Acquire) {
                            return Err(invalid("NODE_DISCONNECTED: remote mutation cancelled"));
                        }
                        Ok(())
                    })
                };
                #[cfg(not(unix))]
                let result={
                    mutate_with_resolver(
                        self.root, &[], |_, _| Err(invalid("Remote skill copying is not available")), &mut self.versions, &request.to_string(),
                        |_| {
                            check_compute(self.compute)?;
                            self.admission.check()?;
                            if self.disconnected.load(std::sync::atomic::Ordering::Acquire) {
                                return Err(invalid("NODE_DISCONNECTED: remote mutation cancelled"));
                            }
                            self.root_guard.resolve(relative, directory)?;
                            Ok(true)
                        }, |_| {},
                    )
                };
                if let Err(error)=result{
                    if newly{self.claims.release(&target);}
                    return Err(error)
                }
                Ok(json!({}))
            }
            _ => Err(invalid("Unsupported Node tool; shell and skill copying are not exposed")),
        }
    }
}

// Check the configured location and its resolved existing prefix, even
// when the private directory has not yet been created.
fn reject_private_overlap(root_key: &Path, private: &Path) -> io::Result<()> {
    let private = std::path::absolute(private)?;
    if lyra_workspace::paths_overlap(root_key, &lyra_workspace::path_key(&private)) {
        return Err(invalid("Node workspace overlaps private owner data"));
    }
    let mut existing = private.as_path();
    let mut suffix = Vec::new();
    let resolved = loop {
        match existing.canonicalize() {
            Ok(mut path) => {
                for part in suffix.iter().rev() { path.push(part); }
                break path;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // A dangling alias is not a missing directory: fail closed.
                match fs::symlink_metadata(existing) {
                    Ok(_) => return Err(invalid("Cannot resolve private owner data path")),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {},
                    Err(error) => return Err(error),
                }
                suffix.push(existing.file_name().ok_or_else(|| invalid("Missing private data ancestor"))?.to_os_string());
                existing = existing.parent().ok_or_else(|| invalid("Missing private data ancestor"))?;
            }
            Err(error) => return Err(error),
        }
    };
    if lyra_workspace::paths_overlap(root_key, &lyra_workspace::path_key(&resolved)) {
        return Err(invalid("Node workspace overlaps redirected private owner data"));
    }
    Ok(())
}

pub(super) fn validate_root(root: &Path) -> io::Result<std::path::PathBuf> {
    if !root.is_absolute() { return Err(invalid("Node root must be an absolute directory")); }
    let root = root.canonicalize()?;
    if !root.is_dir() { return Err(invalid("Node root must be an existing directory")); }

    validate_root_location(&root)?;
    Ok(root)
}

/// Validate a prospective canonical location before creating a directory.
pub(super) fn validate_root_location(root: &Path) -> io::Result<()> {
    if !root.is_absolute() { return Err(invalid("Node root must be absolute")); }
    let root_key = lyra_workspace::path_key(root);
    reject_private_overlap(&root_key, &crate::data_directory())?;
    reject_private_overlap(&root_key, &crate::agent_data_directory())?;
    reject_private_overlap(&root_key, &crate::client_data_directory()?)?;
    reject_private_overlap(&root_key, &super::client_runtime::directory(&crate::data_directory())?)?;
    reject_private_overlap(&root_key, &super::client_runtime::directory(&crate::client_data_directory()?)?)?;

    #[cfg(windows)]
    {
        let build = lyra_workspace::data_paths::windows_build_parent()?;
        // Never allow an agent to modify its own executable, credentials,
        // browser profile, build cache or its sibling Compute installation.
        reject_private_overlap(&root_key, &build.join("windows-client"))?;
        reject_private_overlap(&root_key, &build.join("windows-compute"))?;
        // Old installations are not migrated or deleted automatically, but
        // their credentials must remain excluded from project authorization.
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = std::path::PathBuf::from(local);
            for name in ["LyraAI", "LyraClient", "LyraClient-runtime", "Programs/Lyra Client"] {
                reject_private_overlap(&root_key, &local.join(name))?;
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        // Includes the signed bundle, build artifacts, cache and updater staging.
        reject_private_overlap(&root_key,&lyra_workspace::data_paths::macos_client_root()?)?;
        if let Some(home)=std::env::var_os("HOME"){
            let support=std::path::PathBuf::from(home).join("Library/Application Support");
            reject_private_overlap(&root_key,&support.join("LyraClient"))?;
            reject_private_overlap(&root_key,&support.join("LyraClient-runtime"))?;
        }
    }

    // Reject a broad home or its ancestor without rejecting ordinary projects
    // inside the home. Credential directories are excluded separately.
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(std::path::PathBuf::from).ok_or_else(|| invalid("Missing owner home directory"))?;
    let home = std::path::absolute(home)?;
    let resolved_home = home.canonicalize()?;
    if [&home, &resolved_home].iter().any(|path| lyra_workspace::path_key(path).starts_with(&root_key)) {
        return Err(invalid("Choose a dedicated project, not the owner home or its ancestor"));
    }
    for name in [".ssh", ".gnupg", ".aws", ".codex", ".pi"] {
        reject_private_overlap(&root_key, &home.join(name))?;
        reject_private_overlap(&root_key, &resolved_home.join(name))?;
    }
    for name in ["CODEX_HOME", "PI_CODING_AGENT_DIR"] {
        if let Some(path) = std::env::var_os(name).filter(|path| !path.is_empty()) {
            reject_private_overlap(&root_key, Path::new(&path))?;
        }
    }
    Ok(())
}

fn check_compute(compute:Option<&lyra_protocol::client_link::Handle>)->io::Result<()>{
    if compute.is_some_and(|handle|*handle.closed().borrow()){
        return Err(invalid("NODE_DISCONNECTED: selected inference connection closed"))
    }
    Ok(())
}

/// Run one logical workspace session on an already authenticated transport.
/// The adapter must supply a bounded queue and set disconnected on loss of
/// the logical session (even while a command is waiting for approval).
/// Do not carry sessions across reconnects; their mode, versions and root
/// identity belong to this session only.
/// External API workers use exactly the same guarded operations as Compute,
/// but never enable native commands. The lease is held across tool rounds.
pub(super) fn with_api_workspace<T>(
    root:&Path, pinned:super::remote_fs::Root, admission:&super::node_access::Admission,
    lease:Arc<ProjectLease>, stop:&std::sync::atomic::AtomicBool, review:bool,
    run:impl FnOnce(&mut Workspace<'_>)->io::Result<T>,
)->io::Result<T>{
    with_local_workspace(root,pinned,admission,lease,stop,review,None,false,run)
}

/// Local Pi only. The project owner's existing native_checks flag is
/// captured with the pinned workspace grant. A peer cannot set it.
pub(super) fn with_pi_workspace<T>(
    root:&Path,pinned:super::remote_fs::Root,admission:&super::node_access::Admission,
    lease:Arc<ProjectLease>,stop:&std::sync::atomic::AtomicBool,review:bool,
    compute:Option<&lyra_protocol::client_link::Handle>,native_checks:bool,
    run:impl FnOnce(&mut Workspace<'_>)->io::Result<T>,
)->io::Result<T>{
    with_local_workspace(root,pinned,admission,lease,stop,review,compute,native_checks&&compute.is_some(),run)
}
fn with_local_workspace<T>(
    root:&Path,pinned:super::remote_fs::Root,admission:&super::node_access::Admission,
    lease:Arc<ProjectLease>,stop:&std::sync::atomic::AtomicBool,review:bool,
    compute:Option<&lyra_protocol::client_link::Handle>,native_checks:bool,
    run:impl FnOnce(&mut Workspace<'_>)->io::Result<T>,
)->io::Result<T>{
    admission.check()?;check_compute(compute)?;
    if validate_root(root)?!=root{return Err(invalid("Saved workspace path changed"))}
    let native_backend=if native_checks{
        super::sandbox::Policy::new(root,Vec::new())?;
        Some(super::sandbox::backend()?)
    }else{None};
    let root_guard=pinned.duplicate(root)?;
    let mut workspace=Workspace{root,root_guard,versions:FileVersions::default(),claims:FileClaims::new(lease.clone()),lease,
        native_backend,compute,disconnected:stop,admission,mode:Some(review),agent_context:None,mcp_run:None};
    workspace.check()?;
    run(&mut workspace)
}

pub(super) fn serve_workspace(
    profile: super::workspace_policy::WorkspaceProfile,
    admission: super::node_access::Admission,
    receiver: std::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
    disconnected: &std::sync::atomic::AtomicBool,
    pinned: super::remote_fs::Root,
    lease: Arc<ProjectLease>,
    mut respond: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    use std::sync::{atomic::Ordering, mpsc};
    admission.check()?;
    let root = validate_root(&profile.root)?;
    if root != profile.root { return Err(invalid("Saved workspace path changed")); }
    let backend = if profile.native_checks {
        super::sandbox::Policy::new(&root, Vec::new())?;
        Some(super::sandbox::backend()?)
    } else { None };
    // The shared lease and claims live until the worker exits.
    admission.check()?;
    let root_guard = pinned.duplicate(&root)?;
    let mut workspace = Workspace { root: &root, root_guard, versions: FileVersions::default(), claims:FileClaims::new(lease.clone()), lease,
        native_backend: backend, compute:None, disconnected,
        admission: &admission, mode: None, agent_context:None,mcp_run:None };
    let mut last_id = None;
    loop {
        admission.check()?;
        if disconnected.load(Ordering::Acquire) { break; }
        let frame = match receiver.recv_timeout(Duration::from_millis(200)) {
            Ok(frame) => frame?,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        admission.check()?;
        if disconnected.load(Ordering::Acquire) { break; }
        // The paired adapter must not be able to bypass the frame bound.
        if frame.len() > MAX_FRAME || frame.last() != Some(&b'\n') {
            return Err(invalid("Incomplete or oversized Node frame"));
        }
        let reply = match serde_json::from_slice::<Request>(&frame) {
            Ok(request) if request.version != VERSION => {
                json!({"version": VERSION, "id": request.id, "ok": false, "error": "Unsupported protocol version"})
            }
            Ok(request) if last_id.is_some_and(|last| request.id <= last) => {
                json!({"version": VERSION, "id": request.id, "ok": false, "error": "Request IDs must increase; never replay a mutation"})
            }
            Ok(request) => {
                last_id = Some(request.id);
                let input = &request.request;
                let result = if workspace.mode.is_none()
                    && !matches!(input["tool"].as_str(), Some("hello" | "set_session_mode")) {
                    Err(invalid("Negotiate Work or Review before accessing the selected workspace"))
                } else { workspace.execute(input) };
                match result {
                    Ok(result) => json!({"version": VERSION, "id": request.id, "ok": true, "result": result}),
                    Err(error) => json!({"version": VERSION, "id": request.id, "ok": false, "error": error.to_string()}),
                }
            }
            Err(_) => json!({"version": VERSION, "id": null, "ok": false, "error": "Invalid Node request"}),
        };
        // Suppress results of an operation revoked while it was in flight.
        // Already applied filesystem changes are not rolled back.
        admission.check()?;
        if disconnected.load(Ordering::Acquire) { break; }
        respond(&encode_frame(&reply)?)?;
    }
    Ok(())
}

