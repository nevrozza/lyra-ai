//! Local-owner command approvals for paired workspace sessions.
//! The mailbox is private owner data, never a remote RPC tool.
//! A request is single-use, bound to its exact command and policy. Missing
//! dashboard/decision, invalid response or elapsed deadline denies execution.
use std::{fs, io::{self, Write}, path::{Path, PathBuf}, time::{Duration, Instant, SystemTime}};
use serde::{Deserialize, Serialize};

const WAIT: Duration = Duration::from_secs(120);
const MAX_FILE: u64 = 64 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub(super) id: String,
    pub(super) workspace: String,
    pub(super) command: String,
    pub(super) backend: String,
    pub(super) output_dirs: Vec<PathBuf>,
    pub(super) review: bool,
    approval_required: bool,
    pub(super) created: u64,
    #[serde(default)]
    stdin_allowed: bool,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Decision { Allow, Deny }

#[derive(Serialize)]
pub(super) struct View {
    #[serde(flatten)]
    request: Request,
    running: bool,
    stopping: bool,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn directory() -> io::Result<PathBuf> {
    let dir = crate::data_directory().join("projects/node-approvals");
    fs::create_dir_all(&dir)?;
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(invalid("Unsafe Node approval directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err(invalid("Node approval directory has a different owner"));
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 { return Err(invalid("Node approval directory is a reparse point")); }
    }
    Ok(dir)
}

fn now() -> io::Result<u64> {
    Ok(SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_err(|error| invalid(error.to_string()))?.as_secs())
}
fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn path(dir: &Path, id: &str, suffix: &str) -> PathBuf {
    dir.join(format!("{id}.{suffix}"))
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_FILE {
        return Err(invalid("Invalid Node approval mailbox entry"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::geteuid() } || meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
            return Err(invalid("Unsafe Node approval file permissions"));
        }
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if bytes.len() as u64 > MAX_FILE { return Err(invalid("Oversized approval mailbox entry")); }
    Ok(Some(serde_json::from_slice(&bytes)?))
}

fn publish<T: Serialize>(target: &Path, value: &T) -> io::Result<()> {
    let dir = target.parent().ok_or_else(|| invalid("Missing mailbox parent"))?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&serde_json::to_vec(value)?)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(target).map_err(|error| error.error)?;
    Ok(())
}

pub(super) struct Pending { request: PathBuf, decision: PathBuf, running: PathBuf, stop: PathBuf }
impl Drop for Pending {
    fn drop(&mut self) {
        // Remove the request first. A late decision can only target the old,
        // never-reused random ID; it cannot approve another command.
        let _ = fs::remove_file(&self.request);
        let _ = fs::remove_file(&self.decision);
        let _ = fs::remove_file(&self.running);
        let _ = fs::remove_file(&self.stop);
    }
}

pub(super) fn begin(workspace: &Path, script: &str, backend: &str, output_dirs: &[PathBuf], review: bool,
    check_access: impl Fn() -> io::Result<()>) -> io::Result<Pending> {
    begin_inner(workspace,script,backend,output_dirs,review,false,None,false,check_access)
}
pub(super) fn begin_terminal(workspace:&Path,script:&str,backend:&str,review:bool,stdin_allowed:bool,timeout_secs:u64,automatic:bool,
    check_access:impl Fn()->io::Result<()>) -> io::Result<Pending> {
    begin_inner(workspace,script,backend,&[],review,stdin_allowed,Some(timeout_secs),automatic&&!stdin_allowed,check_access)
}
fn begin_inner(workspace:&Path,script:&str,backend:&str,output_dirs:&[PathBuf],review:bool,stdin_allowed:bool,timeout_secs:Option<u64>,automatic:bool,
    check_access:impl Fn()->io::Result<()>) -> io::Result<Pending> {
    check_access()?;
    let dir = directory()?;
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| invalid(error.to_string()))?;
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let pending = Pending { request: path(&dir, &id, "request"), decision: path(&dir, &id, "decision"),
        running: path(&dir, &id, "running"), stop: path(&dir, &id, "stop") };
    let request = Request { id, workspace: workspace.to_string_lossy().into_owned(), command: script.into(),
        backend: backend.into(), output_dirs: output_dirs.to_vec(), review, approval_required: !automatic, created: now()?, stdin_allowed, timeout_secs };
    publish(&pending.request, &request)?;
    let start = Instant::now();
    while !automatic {
        check_access()?;
        if start.elapsed() >= WAIT { return Err(invalid("NODE_APPROVAL_TIMEOUT: command was not approved on the workspace device")); }
        if let Some(decision) = read::<Decision>(&pending.decision)? {
            match decision {
                Decision::Allow => break,
                Decision::Deny => return Err(invalid("NODE_APPROVAL_DENIED: workspace owner denied command")),
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    check_access()?;
    publish(&pending.running, &true)?;
    Ok(pending)
}

impl Pending {
    pub(super) fn stopped(&self) -> bool {
        // Invalid stop mailbox also fails closed.
        read::<bool>(&self.stop).map_or(true, |value| value.is_some())
    }
}

pub(super) fn pending() -> io::Result<Vec<View>> {
    let dir = directory()?;
    let time = now()?;
    let mut requests = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue; };
        let Some(id) = name.strip_suffix(".request") else { continue; };
        if !valid_id(id) { continue; }
        let Some(request) = read::<Request>(&entry.path())? else { continue; };
        let running = read::<bool>(&path(&dir, id, "running"))?.unwrap_or(false);
        if request.id != id || request.created > time || time - request.created >= if running { 460 } else { WAIT.as_secs() } {
            continue;
        }
        if running || (request.approval_required && read::<Decision>(&path(&dir, id, "decision"))?.is_none()) {
            requests.push(View { request, running, stopping: read::<bool>(&path(&dir, id, "stop"))?.is_some() });
        }
    }
    requests.sort_by_key(|r| r.request.created);
    Ok(requests)
}

pub(super) fn decide(id: &str, decision: Decision) -> io::Result<()> {
    if !valid_id(id) { return Err(invalid("Invalid approval ID")); }
    let dir = directory()?;
    let request = read::<Request>(&path(&dir, id, "request"))?
        .ok_or_else(|| invalid("Approval request expired or no longer exists"))?;
    let time = now()?;
    if !request.approval_required || request.id != id || request.created > time || time - request.created >= WAIT.as_secs() {
        return Err(invalid("Approval request expired"));
    }
    if read::<bool>(&path(&dir, id, "running"))?.is_some() { return Err(invalid("Command is already running")); }
    publish(&path(&dir, id, "decision"), &decision)
}

pub(super) fn stop(id: &str) -> io::Result<()> {
    if !valid_id(id) { return Err(invalid("Invalid approval ID")); }
    let dir = directory()?;
    let request = read::<Request>(&path(&dir, id, "request"))?.ok_or_else(|| invalid("Command no longer exists"))?;
    let time = now()?;
    if request.id != id || request.created > time || time - request.created >= 460
        || read::<bool>(&path(&dir, id, "running"))? != Some(true) {
        return Err(invalid("Command is not running"));
    }
    publish(&path(&dir, id, "stop"), &true)
}
