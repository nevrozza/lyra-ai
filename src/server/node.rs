//! Workspace-side tools over a versioned, bounded JSON-lines stdio channel.
//! The current stdio adapter relies on OpenSSH for authentication and encryption.
//! Workspace authorization and request execution do not depend on that adapter.
use std::{
    fs::{self, OpenOptions},
    io::{self, BufRead, Read, Write},
    path::{Component, Path},
    process::Stdio,
    time::Duration,
};

use serde::Deserialize;
use lyra_agent::client_link::{Handle, Outcome, Request as LinkRequest};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::projects::write_scope::FileVersions;
#[cfg(unix)]
use super::projects::write_scope::mutate_scoped;
#[cfg(not(unix))]
use super::projects::write_scope::mutate_with_skills;

const VERSION: u64 = 1;
// Even a 4 MiB text file with maximal JSON escaping fits in this envelope.
const MAX_FRAME: usize = 32 * 1024 * 1024;
const RPC_TIMEOUT: Duration = Duration::from_secs(30);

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

pub(super) struct Compute {
    pub(super) alias: String,
    pub(super) roots: std::sync::RwLock<std::collections::BTreeMap<u64, super::remote_workspaces::RemoteRoot>>,
    pub(super) token: String,
    pub(super) paired: Option<Handle>,
    pub(super) slot: tokio::sync::Mutex<()>,
    pub(super) pi_runtime: super::compute_worker::Runtime,
}

impl Compute {
    pub(super) fn root(&self, id: u64) -> Option<super::remote_workspaces::RemoteRoot> {
        self.roots.read().expect("compute roots").get(&id).cloned()
    }

    pub(super) fn has_root(&self, id: u64) -> bool {
        self.roots.read().expect("compute roots").contains_key(&id)
    }

    pub(super) fn pi_isolation(&self) -> &'static str {
        self.pi_runtime.backend()
    }

    pub(super) fn authorized(&self, authorization: Option<&str>) -> bool {
        if self.paired.is_some() || self.token.is_empty() { return false; }
        let Some(token) = authorization.and_then(|value| value.strip_prefix("Bearer ")) else { return false; };
        let expected = self.token.as_bytes();
        let actual = token.as_bytes();
        if expected.len() != actual.len() { return false; }
        expected.iter().zip(actual).fold(0u8, |diff, (a, b)| diff | (*a ^ *b)) == 0
    }

    pub(super) async fn connect(&self, project_id: u64, review: bool) -> io::Result<Session> {
        let root = self.root(project_id).ok_or_else(|| invalid("Remote project not authorized"))?;
        let (mut session, hello) = if let Some(link) = &self.paired {
            let mut session = Session::open_paired(link.clone(), &root.id).await?;
            let hello = session.request(json!({"tool":"hello"})).await?;
            validate_hello(&hello)?;
            if hello["workspace"].as_str() != Some(root.root.as_str())
                || !["read","write","edit","mkdir","ls","instructions","status","set_session_mode"]
                    .iter().all(|tool| has_capability(&hello, tool)) {
                return Err(invalid("Paired workspace identity or capability mismatch"));
            }
            (session, hello)
        } else {
            let mut session = Session::connect(&self.alias)?;
            let (_, hello) = session.select_workspace(Some(&root)).await?;
            (session, hello)
        };
        session.native_checks = matches!(hello["sandbox_backend"].as_str(), Some("seatbelt" | "bubblewrap-seccomp"))
            && has_capability(&hello, "run_sandboxed_check");
        session.request(json!({"tool":"set_session_mode","mode":if review { "review" } else { "work" }})).await?;
        if !review && session.native_checks && has_capability(&hello, "run_sandboxed_build") {
            let dirs = hello["sandbox_output_dirs"].as_array().ok_or_else(|| invalid("Missing sandbox output policy"))?;
            if dirs.is_empty() || dirs.len() > 16 || dirs.iter().any(|dir| dir.as_str().is_none_or(|dir| dir.is_empty())) {
                return Err(invalid("Invalid Node sandbox output policy"));
            }
            session.output_dirs = dirs.iter().filter_map(|dir| dir.as_str().map(str::to_owned)).collect();
        }
        Ok(session)
    }
}

/// Deny by default. Checks execute only on the owner-authorized Node.
pub(super) fn permitted_tool(tool: &str, review: bool, native_checks: bool, native_builds: bool) -> bool {
    matches!(tool, "read" | "ls") || (native_checks && tool == "run_sandboxed_check")
        || (!review && (matches!(tool, "write" | "edit" | "mkdir") || (native_builds && tool == "run_sandboxed_build")))
}

pub(super) fn valid_alias(alias: &str) -> bool {
    alias.len() <= 128 && alias.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && alias.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn has_capability(hello: &Value, capability: &str) -> bool {
    hello["capabilities"].as_array().is_some_and(|caps| caps.iter().any(|cap| cap.as_str() == Some(capability)))
}

fn validate_hello(hello: &Value) -> io::Result<()> {
    if hello["protocol"].as_u64() != Some(VERSION) || hello["terminal"] != false {
        return Err(invalid("Unsupported Node protocol or terminal capability"));
    }
    Ok(())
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

struct Workspace<'a> {
    root: &'a Path,
    root_guard: super::remote_fs::Root,
    versions: FileVersions,
    native_backend: Option<&'static str>,
    policy: super::sandbox::Policy,
    approval: super::node_approval::Mode,
    disconnected: &'a std::sync::atomic::AtomicBool,
    admission: &'a super::node_access::Admission,
    mode: Option<bool>, // Some(true) = review, immutable after negotiation
}

impl Workspace<'_> {
    fn run_command(&self, script: &str, policy: &super::sandbox::Policy) -> io::Result<Value> {
        if script.trim().is_empty() || script.len() > 4000 || script.contains('\0') {
            return Err(invalid("Expected a nonempty native command (max 4000 bytes)"));
        }
        let backend = self.native_backend.ok_or_else(|| invalid("Sandbox unavailable"))?;
        let pending = super::node_approval::begin(self.root, script, backend, policy.output_dirs(),
            self.mode == Some(true), self.approval, || {
                self.admission.check()?;
                self.root_guard.check()?;
                if self.disconnected.load(std::sync::atomic::Ordering::Acquire) {
                    return Err(invalid("NODE_DISCONNECTED: command cancelled before execution"));
                }
                Ok(())
            })?;
        super::commands::run_native_check(self.root, script, policy, || {
            pending.stopped() || self.admission.revoked() || self.root_guard.check().is_err() || self.disconnected.load(std::sync::atomic::Ordering::Acquire)
        })
    }

    fn execute(&mut self, request: &Value) -> io::Result<Value> {
        self.admission.check()?;
        // A replacement at the same path must not inherit the old session.
        self.root_guard.check()?;
        match request["tool"].as_str() {
            Some("hello") => {
                let mut capabilities = vec!["read", "write", "edit", "mkdir", "ls", "instructions", "status", "set_session_mode"];
                if self.native_backend.is_some() { capabilities.push("run_sandboxed_check"); }
                if self.native_backend.is_some() && self.policy.writable() { capabilities.push("run_sandboxed_build"); }
                Ok(json!({
                "protocol": VERSION,
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "workspace": self.root.to_string_lossy(),
                "capabilities": capabilities,
                "sandbox_backend": self.native_backend,
                "sandbox_output_dirs": self.policy.output_dirs(),
                "command_approval": self.approval,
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
                self.run_command(script, &super::sandbox::Policy::default())
            },
            Some("run_sandboxed_build") => {
                if self.mode != Some(false) || self.native_backend.is_none() || !self.policy.writable() {
                    return Err(invalid("SANDBOX_UNAVAILABLE: no owner-authorized persistent output directories"));
                }
                let script = request["command"].as_str().ok_or_else(|| invalid("Expected command"))?;
                self.run_command(script, &self.policy)
            },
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
                    #[cfg(target_os = "linux")]
                    super::sandbox::reject_nested_mounts(self.root, self.root)?;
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
                let bytes = match self.root_guard.read(Path::new("AGENTS.md"), 48 * 1024) {
                    Ok((_, bytes)) => bytes,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(json!({"text": ""})),
                    Err(error) => return Err(error),
                };
                let text = String::from_utf8(bytes).map_err(|_| invalid("Remote AGENTS.md is not UTF-8"))?;
                Ok(json!({"text": text}))
            }
            Some("read") => {
                relative_path(request)?;
                self.versions.read_scoped(&self.root_guard, &request.to_string())
            }
            Some("write" | "edit" | "mkdir") => {
                if self.mode == Some(true) { return Err(invalid("Read-only review session")); }
                relative_path(request)?;
                #[cfg(unix)]
                {
                    let admission = self.admission;
                    let disconnected = self.disconnected;
                    // Serial Node mutation; recheck revocation at publication,
                    // not only at RPC admission.
                    mutate_scoped(&self.root_guard, &mut self.versions, &request.to_string(), || {
                        admission.check()?;
                        if disconnected.load(std::sync::atomic::Ordering::Acquire) {
                            return Err(invalid("NODE_DISCONNECTED: remote mutation cancelled"));
                        }
                        Ok(())
                    })?;
                }
                #[cfg(not(unix))]
                {
                let relative = relative_path(request)?;
                let directory = request["tool"] == "mkdir";
                self.root_guard.resolve(relative, directory)?;
                // This entire workspace session holds the process-wide node lock.
                // No other cooperating Node can run concurrently in this account.
                // External editors are still detected by the existing byte checks.
                mutate_with_skills(
                    self.root, &[], &[], &mut self.versions, &request.to_string(),
                    |_| {
                        self.admission.check()?;
                        if self.disconnected.load(std::sync::atomic::Ordering::Acquire) {
                            return Err(invalid("NODE_DISCONNECTED: remote mutation cancelled"));
                        }
                        self.root_guard.resolve(relative, directory)?;
                        Ok(true)
                    }, |_| {},
                )?;
                }
                Ok(json!({}))
            }
            _ => Err(invalid("Unsupported Node tool; shell and skill copying are not exposed")),
        }
    }
}

fn read_frame(reader: &mut impl BufRead, frame: &mut Vec<u8>) -> io::Result<bool> {
    frame.clear();
    let count = Read::take(reader, (MAX_FRAME + 1) as u64).read_until(b'\n', frame)?;
    if count == 0 { return Ok(false); }
    if count > MAX_FRAME || frame.last() != Some(&b'\n') {
        return Err(invalid("Incomplete or oversized Node frame"));
    }
    Ok(true)
}

fn encode_frame(message: &Value) -> io::Result<Vec<u8>> {
    let mut frame = serde_json::to_vec(message)?;
    frame.push(b'\n');
    if frame.len() > MAX_FRAME { return Err(invalid("Oversized Node frame")); }
    Ok(frame)
}

pub(super) fn validate_root(root: &Path) -> io::Result<std::path::PathBuf> {
    if !root.is_absolute() { return Err(invalid("Node root must be an absolute directory")); }
    let root = root.canonicalize()?;
    if !root.is_dir() { return Err(invalid("Node root must be an existing directory")); }

    let directory = crate::data_directory();
    fs::create_dir_all(&directory)?;
    let directory = directory.canonicalize()?;
    let root_key = crate::run::path_key(&root);
    let data_key = crate::run::path_key(&directory);
    if crate::run::paths_overlap(&root_key, &data_key) {
        return Err(invalid("Node workspace must not overlap Lyra's private data directory"));
    }
    let agent_data = crate::agent_data_directory();
    if crate::run::paths_overlap(&root_key, &crate::run::path_key(&agent_data))
        || agent_data.canonicalize().is_ok_and(|path| crate::run::paths_overlap(&root_key, &crate::run::path_key(&path))) {
        return Err(invalid("Node workspace must not overlap the ordinary Lyra data directory"));
    }
    // XDG_DATA_HOME may be outside HOME. Do not rely on the Lyra data
    // overlap check alone to reject a broad home or credential directory.
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(std::path::PathBuf::from).ok_or_else(|| invalid("Missing owner home directory"))?
        .canonicalize()?;
    if crate::run::path_key(&home).starts_with(&root_key) {
        return Err(invalid("Choose a dedicated project, not the owner home or its ancestor"));
    }
    for name in [".ssh", ".gnupg", ".aws", ".codex", ".pi"] {
        let private = home.join(name);
        let lexical = crate::run::path_key(&private);
        if crate::run::paths_overlap(&root_key, &lexical) {
            return Err(invalid("Node workspace overlaps an owner credential directory"));
        }
        match private.canonicalize() {
            Ok(path) if crate::run::paths_overlap(&root_key, &crate::run::path_key(&path)) =>
                return Err(invalid("Node workspace overlaps a redirected owner credential directory")),
            Ok(_) => {},
            Err(error) if error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(error),
        }
    }
    Ok(root)
}

pub(in crate::server) fn serve(root: &Path, native_checks: bool, output_dirs: Vec<std::path::PathBuf>) -> io::Result<()> {
    serve_roots(vec![super::workspace_policy::WorkspaceProfile {
        id: super::remote_workspaces::PRIMARY.into(), name: "Remote workspace".into(), enabled: true,
        root: root.to_path_buf(), native_checks, command_approval: super::node_approval::Mode::Ask, output_dirs,
    }], false, super::node_access::Admission::capture()?)
}

pub(super) fn serve_roots(profiles: Vec<super::workspace_policy::WorkspaceProfile>, selectable: bool, admission: super::node_access::Admission) -> io::Result<()> {
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc};
    let disconnected = Arc::new(AtomicBool::new(false));
    let reader_state = disconnected.clone();
    let (sender, receiver) = mpsc::sync_channel::<io::Result<Vec<u8>>>(1);
    // Stdio is only an adapter: the workspace loop owns no transport handles.
    std::thread::spawn(move || {
        let mut reader = io::stdin().lock();
        loop {
            let mut frame = Vec::new();
            match read_frame(&mut reader, &mut frame) {
                Ok(true) => { if sender.try_send(Ok(frame)).is_err() { break; } }
                Ok(false) => break,
                Err(error) => { reader_state.store(true, Ordering::Release); let _ = sender.try_send(Err(error)); break; }
            }
        }
        reader_state.store(true, Ordering::Release);
    });
    let mut writer = io::stdout().lock();
    serve_roots_on(profiles, selectable, admission, receiver, &disconnected, None, |frame| {
        writer.write_all(frame)?;
        writer.flush()
    })
}

/// Run one logical workspace session on an already authenticated transport.
/// The adapter must supply a bounded queue and set disconnected on loss of
/// the logical session (even while a command is waiting for approval).
/// Do not carry sessions across reconnects; their mode, versions and root
/// identity belong to this session only.
pub(super) fn serve_roots_on(
    profiles: Vec<super::workspace_policy::WorkspaceProfile>,
    selectable: bool,
    admission: super::node_access::Admission,
    receiver: std::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
    disconnected: &std::sync::atomic::AtomicBool,
    pinned: Option<super::remote_fs::Root>,
    mut respond: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    use std::sync::{atomic::Ordering, mpsc};
    admission.check()?;
    use super::remote_workspaces::RemoteRoot;
    let mut entries = Vec::new();
    for profile in profiles {
        let root = validate_root(&profile.root)?;
        if (selectable || pinned.is_some()) && root != profile.root { return Err(invalid("Saved workspace path changed")); }
        let native_backend = if profile.native_checks { Some(super::sandbox::backend()?) } else { None };
        let policy = if profile.native_checks { super::sandbox::Policy::new(&root, profile.output_dirs)? }
            else if profile.output_dirs.is_empty() { super::sandbox::Policy::default() }
            else { return Err(invalid("Output directories require native checks")); };
        entries.push((RemoteRoot { id:profile.id, name:profile.name, root:root.to_str().ok_or_else(|| invalid("Workspace path is not UTF-8"))?.to_owned() }, root, native_backend, policy, profile.command_approval));
    }
    let roots = entries.iter().map(|(root, _, _, _, _)| root.clone()).collect::<Vec<_>>();
    let selectable = selectable && roots.len() > 1;
    super::remote_workspaces::validate(&roots)?;
    for (index, (_, root, _, _, _)) in entries.iter().enumerate() {
        if entries[..index].iter().any(|(_, other, _, _, _)| crate::run::paths_overlap(&crate::run::path_key(root), &crate::run::path_key(other))) {
            return Err(invalid("Authorized workspaces must not overlap"));
        }
    }
    // One session per OS account/data directory. Never delete an active lock.
    let directory = crate::data_directory().canonicalize()?;
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(directory.join("node-session.lock"))?;
    lock.try_lock().map_err(|error| io::Error::other(format!("Node session unavailable: {error}")))?;
    admission.check()?;

    if pinned.is_some() && (selectable || entries.len() != 1) {
        return Err(invalid("Pinned workspace session requires exactly one project"));
    }
    let mut workspace = if selectable { None } else {
        let (_, root, backend, policy, approval) = &entries[0];
        let root_guard = match pinned {
            Some(guard) => guard.duplicate(root)?,
            None => super::remote_fs::Root::capture(root)?,
        };
        Some(Workspace { root, root_guard, versions:FileVersions::default(), native_backend:*backend, policy:policy.clone(), approval:*approval, disconnected, admission:&admission, mode:None })
    };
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
        // The multiplexed adapter must not be able to bypass stdio's bound.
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
                let result = if selectable && input["tool"] == "hello" && workspace.is_none() {
                    Ok(json!({"protocol":VERSION,"os":std::env::consts::OS,"arch":std::env::consts::ARCH,
                        "terminal":false,"concurrency":1,"capabilities":["select_workspace"],"workspaces":roots}))
                } else if selectable && input["tool"] == "select_workspace" {
                    if workspace.is_some() {
                        Err(invalid("Workspace selection is immutable"))
                    } else if let Some((_, root, backend, policy, approval)) = entries.iter().find(|(entry, _, _, _, _)|
                        input["id"].as_str() == Some(entry.id.as_str()) && input["root"].as_str() == Some(entry.root.as_str())) {
                        let mut selected = Workspace { root, root_guard:super::remote_fs::Root::capture(root)?, versions:FileVersions::default(), native_backend:*backend, policy:policy.clone(), approval:*approval, disconnected, admission:&admission, mode:None };
                        let result = selected.execute(&json!({"tool":"hello"}));
                        if result.is_ok() { workspace = Some(selected); }
                        result
                    } else { Err(invalid("Workspace is not authorized by the laptop owner")) }
                } else if let Some(workspace) = workspace.as_mut() {
                    if workspace.mode.is_none()
                        && !matches!(input["tool"].as_str(), Some("hello" | "set_session_mode")) {
                        Err(invalid("Negotiate Work or Review before accessing the selected workspace"))
                    } else { workspace.execute(input) }
                } else { Err(invalid("Select an authorized workspace before using tools")) };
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

// A Session owns one logical, ordered workspace conversation, not a network connection.
struct PairedSession {
    link: Handle,
    id: u64,
    closed: bool,
}

impl Drop for PairedSession {
    fn drop(&mut self) {
        // The peer must discard a logical session on uncertain teardown.
        if !self.closed { self.link.close(); }
    }
}

pub(super) struct Session {
    paired: Option<PairedSession>,
    child: Option<tokio::process::Child>,
    input: Box<dyn tokio::io::AsyncWrite + Send + Unpin>,
    output: BufReader<Box<dyn tokio::io::AsyncRead + Send + Unpin>>,
    next_id: u64,
    usable: bool,
    pub(super) native_checks: bool,
    pub(super) output_dirs: Vec<String>,
}

impl Session {
    pub(super) fn connect(alias: &str) -> io::Result<Self> {
        if !valid_alias(alias) {
            return Err(invalid("Use a named OpenSSH Host alias"));
        }
        // The user configures HostName, User, IdentityFile and RemoteCommand in
        // their local SSH configuration. Never disable host-key verification.
        let mut command = tokio::process::Command::new("ssh");
        if alias == super::pairing::TUNNEL { return Err(invalid("Tunnel alias is not a Node")); }
        super::pairing::configure(&mut command, alias)?;
        let mut child = command.args(["-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
                "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3",
                "-o", "ForwardAgent=no", "-o", "ForwardX11=no", "-o", "ClearAllForwardings=yes",
                "-o", "ControlMaster=no", "-o", "ControlPath=none", "-o", "ControlPersist=no",
                "-o", "PermitLocalCommand=no", "-o", "ForkAfterAuthentication=no",
                "-o", "UpdateHostKeys=no", "-o", "EscapeChar=none", "--", alias])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit())
            .kill_on_drop(true).spawn()?;
        let input = child.stdin.take().ok_or_else(|| invalid("Missing SSH input"))?;
        let output = child.stdout.take().ok_or_else(|| invalid("Missing SSH output"))?;
        let mut session = Self::from_io(input, output);
        session.child = Some(child);
        Ok(session)
    }

    /// The caller owns transport authentication, routing, and logical stream
    /// teardown. Dropping the stream must never replay an uncertain request.
    pub(super) fn from_io(
        input: impl tokio::io::AsyncWrite + Send + Unpin + 'static,
        output: impl tokio::io::AsyncRead + Send + Unpin + 'static,
    ) -> Self {
        Self {
            paired: None,
            child: None,
            input: Box::new(input),
            output: BufReader::new(Box::new(output)),
            next_id: 1,
            usable: true,
            native_checks: false,
            output_dirs: Vec::new(),
        }
    }

    async fn open_paired(link: Handle, project_id: &str) -> io::Result<Self> {
        let reply = link.call(LinkRequest::OpenWorkspace { project_id: project_id.to_owned() }, RPC_TIMEOUT).await?;
        let id = match reply {
            Outcome::Ok(value) => value["session_id"].as_u64().filter(|id| *id != 0),
            Outcome::Error(_) => return Err(invalid("Client rejected workspace admission")),
        };
        let Some(id) = id else {
            link.close();
            return Err(invalid("Invalid paired workspace session identity"));
        };
        let mut session = Self::from_io(tokio::io::sink(), tokio::io::empty());
        session.paired = Some(PairedSession { link, id, closed: false });
        Ok(session)
    }

    /// One negotiation path for the dashboard, CLI probe and actual tasks.
    /// No file or command RPC is sent until the caller chooses Work/Review.
    pub(super) async fn select_workspace(&mut self, requested: Option<&super::remote_workspaces::RemoteRoot>)
        -> io::Result<(Vec<super::remote_workspaces::RemoteRoot>, Value)> {
        use super::remote_workspaces::{self, RemoteRoot};
        let mut hello = self.request(json!({"tool":"hello"})).await?;
        validate_hello(&hello)?;
        let selectable = has_capability(&hello, "select_workspace");
        let roots: Vec<RemoteRoot> = if selectable {
            serde_json::from_value(hello["workspaces"].clone())?
        } else {
            vec![remote_workspaces::primary(hello["workspace"].as_str().unwrap_or_default().into())]
        };
        remote_workspaces::validate(&roots)?;
        let primary = roots.iter().find(|root| root.id == remote_workspaces::PRIMARY)
            .ok_or_else(|| invalid("Node has no primary workspace"))?;
        let root = match requested {
            Some(requested) => roots.iter().find(|root| root.id == requested.id && root.root == requested.root)
                .ok_or_else(|| invalid("Requested workspace identity is no longer authorized"))?,
            None => primary,
        };
        if selectable {
            hello = self.request(json!({"tool":"select_workspace","id":root.id,"root":root.root})).await?;
        }
        validate_hello(&hello)?;
        if hello["workspace"].as_str() != Some(root.root.as_str())
            || !["read","write","edit","mkdir","ls","instructions","status","set_session_mode"]
                .iter().all(|tool| has_capability(&hello, tool)) {
            return Err(invalid("Node workspace or capability mismatch; update both devices"));
        }
        Ok((roots, hello))
    }

    pub(super) async fn request(&mut self, request: Value) -> io::Result<Value> {
        if !self.usable { return Err(invalid("Node connection is no longer usable")); }
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or_else(|| invalid("Node request ID exhausted"))?;
        let deadline = if (request["tool"] == "run_sandboxed_check" && self.native_checks) || (request["tool"] == "run_sandboxed_build" && !self.output_dirs.is_empty()) {
            Duration::from_secs(460)
        } else { RPC_TIMEOUT };
        let envelope = json!({"version": VERSION, "id": id, "request": request});
        let frame = encode_frame(&envelope)?;
        if let Some(paired) = &self.paired {
            self.usable = false;
            let response = paired.link.call(LinkRequest::Workspace {
                session_id: paired.id, message: envelope,
            }, deadline).await?;
            let reply = match response {
                Outcome::Ok(reply) => reply,
                Outcome::Error(_) => {
                    paired.link.close();
                    return Err(invalid("Paired workspace session unavailable; inspect state before retrying"));
                }
            };
            // Apply the same envelope and reply size rules as the SSH path.
            if encode_frame(&reply).is_err() || reply["version"].as_u64() != Some(VERSION)
                || reply["id"].as_u64() != Some(id) || reply["ok"].as_bool().is_none() {
                paired.link.close();
                return Err(invalid("Invalid paired workspace reply"));
            }
            self.usable = true;
            return if reply["ok"] == true { Ok(reply["result"].clone()) }
                else { Err(io::Error::other(reply["error"].as_str().unwrap_or("Node operation failed"))) };
        }
        // A lost response does not imply the mutation failed. Poison the
        // session on any uncertain transport outcome and never resend blindly.
        self.usable = false;
        let reply = tokio::time::timeout(deadline, async {
            self.input.write_all(&frame).await?;
            self.input.flush().await?;
            let mut response = Vec::new();
            let count = (&mut self.output).take((MAX_FRAME + 1) as u64)
                .read_until(b'\n', &mut response).await?;
            if count == 0 || count > MAX_FRAME || response.last() != Some(&b'\n') {
                return Err(invalid("Lost or invalid Node response; inspect actual workspace before retrying"));
            }
            let reply: Value = serde_json::from_slice(&response)?;
            if reply["version"].as_u64() != Some(VERSION)
                || reply["id"].as_u64() != Some(id)
                || reply["ok"].as_bool().is_none()
            {
                return Err(invalid("Node protocol or request ID mismatch"));
            }
            Ok::<Value, io::Error>(reply)
        }).await.map_err(|_| io::Error::new(io::ErrorKind::TimedOut,
            "Node response timed out; inspect actual workspace before retrying"))??;
        self.usable = true;
        if reply["ok"] == true {
            Ok(reply["result"].clone())
        } else {
            Err(io::Error::other(reply["error"].as_str().unwrap_or("Node operation failed")))
        }
    }

    pub(super) fn usable(&self) -> bool { self.usable }

    pub(super) async fn close(mut self) -> io::Result<()> {
        if let Some(mut paired) = self.paired.take() {
            if !self.usable {
                return Err(invalid("Uncertain paired workspace session; connection closed"));
            }
            match paired.link.call(LinkRequest::CloseWorkspace { session_id: paired.id }, Duration::from_secs(5)).await? {
                Outcome::Ok(_) => { paired.closed = true; return Ok(()); }
                Outcome::Error(_) => return Err(invalid("Client could not close workspace session")),
            }
        }
        self.input.shutdown().await?;
        drop(self.input);
        let Some(mut child) = self.child.take() else { return Ok(()); };
        let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "SSH did not exit after EOF"))??;
        if status.success() { Ok(()) } else { Err(io::Error::other(format!("SSH exited with {status}"))) }
    }
}

pub(in crate::server) async fn probe(alias: &str) -> io::Result<()> {
    let mut session = Session::connect(alias)?;
    let (roots, mut hello) = session.select_workspace(None).await?;
    hello["workspaces"] = serde_json::to_value(roots)?;
    session.close().await?;
    println!("{}", serde_json::to_string_pretty(&hello)?);
    Ok(())
}
