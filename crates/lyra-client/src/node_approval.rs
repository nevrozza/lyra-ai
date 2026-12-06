//! Client-owned one-shot command approvals for guarded workspace sessions.
//! Private mailbox; only explicitly delegated terminal decisions are exposed to the authenticated orchestrator.
//! A request is single-use, bound to its exact command and policy. Missing
//! dashboard/decision, invalid response or elapsed deadline denies execution.
use std::{fs, io::{self, Write}, path::{Path, PathBuf}, time::{Duration, Instant, SystemTime}};
use serde::{Deserialize, Serialize};

const WAIT: Duration = Duration::from_secs(120);
const TERMINAL_WAIT: Duration = Duration::from_secs(300);
use crate::workspace_policy::{TerminalMode,TerminalScope};

#[derive(Clone,Copy,Debug,Default,PartialEq,Eq,Deserialize,Serialize)]
#[serde(rename_all="snake_case")]
enum Route { #[default] Owner, Orchestrator, Automatic }
#[derive(Clone,Copy,Debug,PartialEq,Eq,Deserialize,Serialize)]
#[serde(rename_all="snake_case")]
pub(super) enum OrchestratorDecision {Allow,Deny,Escalate}
fn route(mode:TerminalMode,stdin:bool)->io::Result<Route>{
    match mode {
        TerminalMode::AskUser=>Ok(Route::Owner),
        TerminalMode::AskOrchestrator=>Ok(Route::Orchestrator),
        TerminalMode::Sandbox if stdin=>Ok(Route::Owner),
        TerminalMode::Sandbox=>Ok(Route::Automatic),
        _=>Err(invalid("Terminal disabled or unsupported")),
    }
}
const MAX_FILE: u64 = 64 * 1024;

// Deserialize previous approval records without retaining a runtime port bridge.
#[derive(Clone,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyPublication{address:std::net::Ipv4Addr,port:u16}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub(super) id: String,
    pub(super) workspace: String,
    pub(super) command: String,
    pub(super) backend: String,
    pub(super) output_dirs: Vec<PathBuf>,
    #[serde(default)] pub(super) additional_project_roots:Vec<PathBuf>,
    pub(super) review: bool,
    approval_required: bool,
    pub(super) created: u64,
    #[serde(default)]
    stdin_allowed: bool,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)] workspace_writable:bool,
    #[serde(default)] isolated_network:bool,
    #[serde(default)] publication:Option<LegacyPublication>,
    #[serde(default)] internet:bool,
    #[serde(default)] network_access:bool,
    #[serde(default)] lan:Option<std::net::SocketAddrV4>,
    #[serde(default)] route:Route,
    #[serde(default)] project_id:Option<String>,
    #[serde(default)] group_id:Option<String>,
    #[serde(default)] task_id:Option<String>,
}
impl Request {
    /// Display-only receipt for a recorded decision, not a tool execution result.
    /// Never copy invocation arguments or workspace paths to the receipt.
    pub(super) fn mcp_receipt(&self,actor:&str,decision:impl Serialize)->Option<(&str,&str,serde_json::Value)>{
        if self.backend!="mcp"{return None}
        let (project,task)=(self.project_id.as_deref()?,self.task_id.as_deref()?);
        let call:serde_json::Value=serde_json::from_str(&self.command).ok()?;
        let server=call["server"].as_str()?;
        let tool=call["tool"].as_str()?;
        Some((project,task,serde_json::json!({"id":self.id,"actor":actor,"decision":decision,"server":server.chars().take(256).collect::<String>(),"tool":tool.chars().take(256).collect::<String>(),"recorded_at":now().unwrap_or(self.created)})))
    }
    fn wait(&self)->Duration{if self.project_id.is_some(){TERMINAL_WAIT}else{WAIT}}
    fn live(&self,time:u64,running:bool)->bool{
        let seconds=self.wait().as_secs().saturating_add(if running{self.timeout_secs.unwrap_or(300).saturating_add(40)}else{0});
        self.created<=time&&time-self.created<seconds
    }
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
    approval_stage:&'static str,
    expires_at:u64,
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

pub(super) struct Pending { request: PathBuf, decision: PathBuf, orchestrator:PathBuf, running: PathBuf, stop: PathBuf }
impl Drop for Pending {
    fn drop(&mut self) {
        // Remove the request first. A late decision can only target the old,
        // never-reused random ID; it cannot approve another command.
        let _ = fs::remove_file(&self.request);
        let _ = fs::remove_file(&self.decision);
        let _ = fs::remove_file(&self.orchestrator);
        let _ = fs::remove_file(&self.running);
        let _ = fs::remove_file(&self.stop);
    }
}

pub(super) fn begin(workspace: &Path, script: &str, backend: &str, output_dirs: &[PathBuf], review: bool,
    check_access: impl Fn() -> io::Result<()>) -> io::Result<Pending> {
    begin_inner(workspace,script,backend,output_dirs,&[],review,false,None,false,false,Route::Owner,None,check_access)
}
fn mcp_route(access:lyra_workspace::mcp_settings::AccessMode)->io::Result<Route>{
    use lyra_workspace::mcp_settings::AccessMode;
    match access{
        AccessMode::Disabled=>Err(invalid("MCP access disabled")),
        AccessMode::AskUser=>Ok(Route::Owner),
        AccessMode::AskOrchestrator=>Ok(Route::Orchestrator),
        AccessMode::Allowed=>Ok(Route::Automatic),
    }
}
pub(super) fn begin_mcp(workspace:&Path,script:&str,access:lyra_workspace::mcp_settings::AccessMode,timeout_secs:u64,scope:&TerminalScope,
    check_access:impl Fn()->io::Result<()>) -> io::Result<Pending> {
    let route=mcp_route(access)?;
    begin_inner(workspace,script,"mcp",&[],&[],false,false,Some(timeout_secs),false,false,route,Some(scope),check_access)
}
pub(super) fn begin_terminal(workspace:&Path,additional_project_roots:&[PathBuf],script:&str,backend:&str,review:bool,stdin_allowed:bool,timeout_secs:u64,workspace_writable:bool,network_access:bool,mode:TerminalMode,scope:&TerminalScope,
    check_access:impl Fn()->io::Result<()>) -> io::Result<Pending> {
    if review&&(workspace_writable||network_access){return Err(invalid("Review cannot grant writable or networked terminal access"))}
    begin_inner(workspace,script,backend,&[],additional_project_roots,review,stdin_allowed,Some(timeout_secs),workspace_writable,network_access,route(mode,stdin_allowed)?,Some(scope),check_access)
}
fn begin_inner(workspace:&Path,script:&str,backend:&str,output_dirs:&[PathBuf],additional_project_roots:&[PathBuf],review:bool,stdin_allowed:bool,timeout_secs:Option<u64>,workspace_writable:bool,network_access:bool,route:Route,scope:Option<&TerminalScope>,
    check_access:impl Fn()->io::Result<()>) -> io::Result<Pending> {
    check_access()?;
    let dir = directory()?;
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| invalid(error.to_string()))?;
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let pending = Pending { request: path(&dir, &id, "request"), decision: path(&dir, &id, "decision"),
        orchestrator:path(&dir,&id,"orchestrator"),running: path(&dir, &id, "running"), stop: path(&dir, &id, "stop") };
    let request = Request { id, workspace: workspace.to_string_lossy().into_owned(), command: script.into(),
        backend: backend.into(), output_dirs: output_dirs.to_vec(), additional_project_roots:additional_project_roots.to_vec(), review, approval_required: route!=Route::Automatic, created: now()?, stdin_allowed, timeout_secs,workspace_writable,isolated_network:false,publication:None,internet:false,lan:None,network_access,route,
        project_id:scope.map(|s|s.project.clone()),group_id:scope.and_then(|s|s.group.clone()),task_id:scope.map(|s|s.task.clone()) };
    publish(&pending.request, &request)?;
    let start = Instant::now();
    while request.approval_required {
        check_access()?;
        if start.elapsed() >= request.wait() { return Err(invalid("NODE_APPROVAL_TIMEOUT: command was not approved before its deadline")); }
        if let Some(decision) = read::<Decision>(&pending.decision)? {
            match decision {
                Decision::Allow => break,
                Decision::Deny => return Err(invalid("NODE_APPROVAL_DENIED: workspace owner denied command")),
            }
        }
        if request.route==Route::Orchestrator {
            match read::<OrchestratorDecision>(&pending.orchestrator)? {
                Some(OrchestratorDecision::Allow)=>break,
                Some(OrchestratorDecision::Deny)=>return Err(invalid("NODE_APPROVAL_DENIED: orchestrator denied command")),
                // Escalation is not an approval. Only an owner decision can release it.
                Some(OrchestratorDecision::Escalate)|None=>{},
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    check_access()?;
    if matches!(read::<Decision>(&pending.decision)?,Some(Decision::Deny)){return Err(invalid("NODE_APPROVAL_DENIED: workspace owner denied command"))}
    publish(&pending.running, &true)?;
    Ok(pending)
}

impl Pending {
    pub(super) fn id(&self)->&str{self.request.file_stem().and_then(|s|s.to_str()).unwrap_or_default()}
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
        if request.id != id || !request.live(time,running) {
            continue;
        }
        let owner=read::<Decision>(&path(&dir,id,"decision"))?;
        let orc=if request.route==Route::Orchestrator{read::<OrchestratorDecision>(&path(&dir,id,"orchestrator"))?}else{None};
        let approval_stage=if running{"running"}else if request.route==Route::Orchestrator&&orc.is_none(){"orchestrator"}else{"owner"};
        let decided=owner.is_some()||matches!(orc,Some(OrchestratorDecision::Allow|OrchestratorDecision::Deny));
        if running || (request.approval_required && !decided) {
            let expires_at=request.created+request.wait().as_secs();
            requests.push(View { request, running, stopping: read::<bool>(&path(&dir, id, "stop"))?.is_some(),approval_stage,expires_at });
        }
    }
    requests.sort_by_key(|r| r.request.created);
    Ok(requests)
}

pub(super) fn decide(id: &str, decision: Decision) -> io::Result<Request> {
    if !valid_id(id) { return Err(invalid("Invalid approval ID")); }
    let dir = directory()?;
    let request = read::<Request>(&path(&dir, id, "request"))?
        .ok_or_else(|| invalid("Approval request expired or no longer exists"))?;
    let time = now()?;
    if !request.approval_required || request.id != id || !request.live(time,false) {
        return Err(invalid("Approval request expired"));
    }
    if read::<bool>(&path(&dir, id, "running"))?.is_some() { return Err(invalid("Command is already running")); }
    publish(&path(&dir, id, "decision"), &decision)?;
    Ok(request)
}

pub(super) fn stop(id: &str) -> io::Result<()> {
    if !valid_id(id) { return Err(invalid("Invalid approval ID")); }
    let dir = directory()?;
    let request = read::<Request>(&path(&dir, id, "request"))?.ok_or_else(|| invalid("Command no longer exists"))?;
    let time = now()?;
    if request.id != id || !request.live(time,true)
        || read::<bool>(&path(&dir, id, "running"))? != Some(true) {
        return Err(invalid("Command is not running"));
    }
    publish(&path(&dir, id, "stop"), &true)
}

pub(super) fn orchestrator_pending(project:&str,group:Option<&str>,task:Option<&str>)->io::Result<Vec<View>>{
    Ok(pending()?.into_iter().filter(|v|v.approval_stage=="orchestrator"&&v.request.project_id.as_deref()==Some(project)
        &&group.is_none_or(|g|v.request.group_id.as_deref()==Some(g))
        &&task.is_none_or(|t|v.request.task_id.as_deref()==Some(t))).take(32).collect())
}

/// Only the exact delegated request can be decided. Never grants a broader
/// policy, changes the command or permits a worker to approve a different run.
pub(super) fn orchestrator_decide(id:&str,project:&str,task:&str,decision:OrchestratorDecision)->io::Result<Request>{
    if !valid_id(id){return Err(invalid("Invalid approval ID"))}
    let dir=directory()?;
    let request=read::<Request>(&path(&dir,id,"request"))?.ok_or_else(||invalid("Approval request expired"))?;
    if request.id!=id||request.route!=Route::Orchestrator||request.project_id.as_deref()!=Some(project)
        ||request.task_id.as_deref()!=Some(task)||!request.live(now()?,false)
        ||read::<Decision>(&path(&dir,id,"decision"))?.is_some()
        ||read::<bool>(&path(&dir,id,"running"))?.is_some(){
        return Err(invalid("Approval is not pending for this project and task"));
    }
    publish(&path(&dir,id,"orchestrator"),&decision)?;
    Ok(request)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn mcp_policy_routes_are_independent(){
        use lyra_workspace::mcp_settings::AccessMode;
        assert!(mcp_route(AccessMode::Disabled).is_err());
        assert_eq!(mcp_route(AccessMode::AskUser).unwrap(),Route::Owner);
        assert_eq!(mcp_route(AccessMode::AskOrchestrator).unwrap(),Route::Orchestrator);
        assert_eq!(mcp_route(AccessMode::Allowed).unwrap(),Route::Automatic);
    }
    #[test]fn approval_route_cannot_broaden_terminal_permissions(){
        assert_eq!(route(TerminalMode::Sandbox,false).unwrap(),Route::Automatic);
        assert_eq!(route(TerminalMode::Sandbox,true).unwrap(),Route::Owner);
        assert_eq!(route(TerminalMode::AskOrchestrator,true).unwrap(),Route::Orchestrator);
        assert_eq!(route(TerminalMode::AskUser,false).unwrap(),Route::Owner);
        assert!(route(TerminalMode::Disabled,false).is_err());
    }
}
