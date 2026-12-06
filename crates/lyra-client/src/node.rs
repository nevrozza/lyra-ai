//! Local owner-authorized workspace execution, never a compute-side shell.
use std::{fs, io, path::{Component, Path}, sync::Arc};
use super::workspace_locks::{FileClaims,ProjectLease};
use serde_json::{Value, json};
use lyra_workspace::write_scope::FileVersions;
#[cfg(unix)]
use lyra_workspace::write_scope::mutate_scoped;
#[cfg(not(unix))]
use lyra_workspace::write_scope::mutate_with_resolver;
use lyra_protocol::workspace_wire::VERSION;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

// Canonical Windows paths are used internally for identity checks. Present
// ordinary DOS paths to the shell/model, not Rust's extended-length prefix.
fn terminal_display_path(path:&Path)->String{
    let value=path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc)=value.strip_prefix(r"\\?\UNC\"){return format!(r"\\{unc}")}
        if let Some(dos)=value.strip_prefix(r"\\?\"){
            if dos.as_bytes().get(1)==Some(&b':'){return dos.to_owned()}
        }
    }
    value.into_owned()
}

#[cfg(all(test,windows))]
#[test]
fn terminal_display_uses_normal_windows_paths(){
    assert_eq!(terminal_display_path(Path::new(r"\\?\C:\projects\game")),r"C:\projects\game");
    assert_eq!(terminal_display_path(Path::new(r"\\?\UNC\host\share\game")),r"\\host\share\game");
    assert_eq!(terminal_display_path(Path::new(r"C:\projects\game")),r"C:\projects\game");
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
    additional_roots:&'a [super::projects::PinnedRoot],
    versions: FileVersions,
    lease: Option<Arc<ProjectLease>>,
    claims: Option<FileClaims>,
    native_backend: Option<&'static str>,
    permissions:super::workspace_policy::Permissions,
    terminal_scope:super::workspace_policy::TerminalScope,
    terminal: Option<super::terminal_session::Terminal>,
    terminal_observer:Option<super::terminal_session::Observer>,
    compute: Option<&'a lyra_protocol::client_link::Handle>,
    disconnected: &'a Arc<std::sync::atomic::AtomicBool>,
    admission: &'a super::node_access::Admission,
    mode: Option<bool>, // Some(true) = review, immutable after negotiation
    agent_context:Option<super::agent_settings::RunContext>,
    mcp_run:Option<super::mcp_runtime::Run>,
}

fn approved_root<'a>(primary:&'a Path,primary_guard:&super::remote_fs::Root,additional:&'a [super::projects::PinnedRoot],id:&str)->io::Result<(&'a Path,super::remote_fs::Root)>{
    if id=="primary"{return Ok((primary,primary_guard.duplicate(primary)?))}
    let extra=additional.iter().find(|r|r.id==id).ok_or_else(||invalid("Unknown approved root ID"))?;
    Ok((extra.root.as_path(),extra.guard.duplicate(&extra.root)?))
}

// Multi-root paths are unambiguous: every guarded path starts with an
// advertised root ID. No active-root state or implicit parent traversal.
fn split_project_path(path:&str,multi:bool)->io::Result<(&str,&str)>{
    if !multi{return Ok(("primary",path))}
    let (id,relative)=path.split_once('/').ok_or_else(||invalid("Use root ID followed by / and the relative path"))?;
    if relative.is_empty(){return Err(invalid("Expected a relative path (use . to list the root)"))}
    Ok((id,relative))
}

impl<'a> Workspace<'a> {
    pub(super) fn multi_root(&self)->bool{!self.additional_roots.is_empty()}
    pub(super) fn root_options(&self)->Value{
        let describe=|id:&str,path:&Path|{
            let terminal=terminal_display_path(path);
            json!({"id":id,"name":path.file_name().unwrap_or_default().to_string_lossy(),"terminal_path":terminal})
        };
        let mut roots=vec![describe("primary",self.root)];
        roots.extend(self.additional_roots.iter().map(|r|describe(&r.id,&r.root)));
        json!(roots)
    }
    fn extra_guards(&self)->io::Result<Vec<(String,std::path::PathBuf,super::remote_fs::Root)>>{
        self.additional_roots.iter().map(|r|Ok((r.id.clone(),r.root.clone(),r.guard.duplicate(&r.root)?))).collect()
    }
    fn extra_policy(&self)->io::Result<Vec<(String,std::path::PathBuf,String)>>{
        self.additional_roots.iter().map(|r|Ok((r.id.clone(),r.root.clone(),r.guard.identity()?))).collect()
    }
    fn extra_paths(&self)->Vec<std::path::PathBuf>{self.additional_roots.iter().map(|r|r.root.clone()).collect()}
    fn project_instructions(guard:&super::remote_fs::Root)->io::Result<String>{
        let bytes=match guard.read(Path::new("AGENTS.md"),48*1024){
            Ok((_,bytes))=>bytes,
            Err(error) if error.kind()==io::ErrorKind::NotFound=>Vec::new(),
            Err(error)=>return Err(error),
        };
        String::from_utf8(bytes).map_err(|_|invalid("Remote AGENTS.md is not UTF-8"))
    }
    pub(super) fn permits(&self,name:&str)->bool{self.permissions.permits(name)}
    pub(super) fn mcp_available(&self)->bool{self.permits("call_mcp_tool")&&self.mode==Some(false)&&self.mcp_run.as_ref().is_some_and(|run|run.available())}
    pub(super) fn mcp_diagnostics(&self)->String{
        if self.mode!=Some(false){return "MCP недоступен в Review".into()}
        match super::agent_settings::current(){Ok(settings)=>settings.mcp_runtime.diagnostics(settings.mcp_store(),self.mcp_run.as_ref()),Err(_)=>"Настройки MCP недоступны".into()}
    }
    pub(super) fn native_available(&self)->bool{self.native_backend.is_some()}
    pub(super) fn terminal_lan(&self)->Option<std::net::SocketAddrV4>{self.permissions.terminal_lan(self.mode!=Some(false))}
    pub(super) fn terminal_internet_available(&self)->bool{self.permissions.terminal_internet_available(self.mode!=Some(false))}
    pub(super) fn terminal_publish_address(&self)->Option<std::net::Ipv4Addr>{self.permissions.terminal_publish_address(self.mode!=Some(false))}
    pub(super) fn terminal_network_available(&self)->bool{self.permissions.terminal_network_available(self.mode!=Some(false))}
    pub(super) fn terminal_max_secs(&self)->u64{self.permissions.terminal_max_secs(self.mode!=Some(false))}
    pub(super) fn terminal_writable(&self)->bool{self.native_available()&&self.mode==Some(false)&&self.permissions.terminal_writable(false)}
    /// Irreversibly close the local workspace capability for this run.
    /// No outstanding synchronous tool operation can overlap this call.
    pub(super) fn seal(&mut self){
        self.native_backend=None;
        drop(self.terminal.take());
        self.mcp_run=None;
        self.agent_context=None;
        drop(self.claims.take());
        drop(self.lease.take());
    }
    pub(super) fn check(&self)->io::Result<()> {
        if self.lease.is_none(){return Err(invalid("Workspace sealed after finish_task"))}
        check_compute(self.compute)?;
        self.admission.check()?;
        self.root_guard.check()?;
        for extra in self.additional_roots{extra.guard.check()?;}
        if self.disconnected.load(std::sync::atomic::Ordering::Acquire){return Err(invalid("Workspace session stopped"))}
        Ok(())
    }
    pub(super) fn terminal_task(&self)->&str{&self.terminal_scope.task}
    pub(super) fn set_terminal_observer(&mut self,observer:super::terminal_session::Observer){self.terminal_observer=Some(observer);}
    pub(super) fn terminal_active(&self) -> io::Result<bool> {
        self.terminal.as_ref().map_or(Ok(false), |terminal| terminal.active())
    }
    fn terminal_request(&mut self, request: &Value) -> io::Result<Value> {
        use super::terminal_session::{Terminal, Request};
        use lyra_workspace::terminal::Stream;
        let backend = self.native_backend.ok_or_else(|| invalid("Native terminal unavailable"))?;
        let name = request["tool"].as_str().unwrap_or_default();
        if name == "terminal_exec" {
            if self.terminal_active()? { return Err(invalid("WORKSPACE_BUSY: a terminal command is already running; collect or stop it first")); }
            let command = request["command"].as_str().ok_or_else(|| invalid("Expected command"))?;
            let stdin = request["stdin"].as_bool().unwrap_or(false);
            let timeout_secs = request["timeout_secs"].as_u64().unwrap_or(super::workspace_policy::TERMINAL_DEFAULT_SECS);
            if !(1..=self.terminal_max_secs()).contains(&timeout_secs) || command.trim().is_empty() || command.len()>4000 || command.contains('\0') {
                return Err(invalid("Invalid terminal command or deadline"));
            }
            if self.mode == Some(true) && stdin { return Err(invalid("Review cannot grant interactive stdin")); }
            let isolated_network=match request.get("isolated_network"){None=>false,Some(v)=>v.as_bool().ok_or_else(||invalid("Invalid isolated_network"))?};
            if isolated_network&&!self.terminal_network_available(){return Err(invalid("Isolated networking is not authorized"))}
            // Network is an owner-selected project permission, not a model-selected escalation.
            let internet=self.terminal_internet_available();
            if internet&&!self.terminal_internet_available(){return Err(invalid("Terminal internet is not authorized"))}
            let lan=match request.get("lan"){None=>None,Some(v)=>match v.as_bool(){Some(false)=>None,Some(true)=>Some(self.terminal_lan().ok_or_else(||invalid("LAN endpoint not authorized"))?),None=>return Err(invalid("Invalid LAN flag"))}};
            if (internet||lan.is_some())&&request.get("publish_port").is_some(){return Err(invalid("Internet and port publication cannot be combined yet"))}
            let publication=match request.get("publish_port"){
                None=>None,
                Some(v)=>{
                    if !isolated_network{return Err(invalid("Publishing requires isolated_network=true"))}
                    let port=v.as_u64().and_then(|n|u16::try_from(n).ok()).filter(|p|*p>=1024).ok_or_else(||invalid("Invalid sandbox port"))?;
                    let address=self.terminal_publish_address().ok_or_else(||invalid("Port publication is not authorized"))?;
                    Some(lyra_workspace::sandbox::Publication{address,port})
                }
            };
            let workspace_writable=self.terminal_writable();
            let pending = super::node_approval::begin_terminal(self.root,&self.extra_paths(), command, backend, self.mode == Some(true), stdin, timeout_secs, workspace_writable,isolated_network,publication,internet,lan,self.permissions.terminal,&self.terminal_scope, || self.check())?;
            self.check()?;
            if self.terminal.is_none() {
                self.terminal=Some(Terminal::new(self.root.to_path_buf(),self.root_guard.duplicate(self.root)?,self.extra_guards()?,
                    self.lease.as_ref().ok_or_else(||invalid("Workspace sealed"))?.clone(),self.admission.clone(),self.compute.cloned(),self.disconnected.clone(),workspace_writable,self.terminal_observer.clone())?);
            }
            let owned=self.claims.as_ref().ok_or_else(||invalid("Workspace sealed"))?.owned_paths();
            if workspace_writable{self.versions.invalidate_reads();}
            return self.terminal.as_ref().unwrap().call(Request::Start{command:command.into(),stdin,timeout_secs,isolated_network,publication,internet,lan,pending,owned,call_id:request["preview_call_id"].as_str().unwrap_or_default().into()});
        }
        if name == "terminal_list" && self.terminal.is_none() { return Ok(json!({"sessions":[]})); }
        let terminal = self.terminal.as_ref().ok_or_else(|| invalid("No terminal session in this run"))?;
        let id = || request["id"].as_u64().ok_or_else(|| invalid("Expected terminal session id"));
        let action = match name {
            "terminal_list" => Request::List,
            "terminal_poll" => Request::Poll(id()?,request["wait_ms"].as_u64().unwrap_or(0).min(super::workspace_policy::TERMINAL_POLL_MAX_MS)),
            "terminal_read" => {
                let stream = match request["stream"].as_str() { Some("stdout")=>Stream::Stdout,Some("stderr")=>Stream::Stderr,_=>return Err(invalid("Expected stdout or stderr")) };
                Request::Read(id()?,stream,request["offset"].as_u64().unwrap_or(0),request["limit"].as_u64().unwrap_or(4096).min(4096) as usize)
            },
            "terminal_stdin" => Request::Stdin(id()?,if request["eof"]==true {None}else{Some(request["text"].as_str().ok_or_else(||invalid("Expected stdin text"))?.as_bytes().to_vec())}),
            "terminal_stop" => Request::Stop(id()?),
            "terminal_forget" => Request::Forget(id()?),
            _=>return Err(invalid("Unknown terminal request")),
        };
        terminal.call(action)
    }
    fn run_command(&self, script: &str) -> io::Result<Value> {
        if script.trim().is_empty() || script.len() > 4000 || script.contains('\0') {
            return Err(invalid("Expected a nonempty native command (max 4000 bytes)"));
        }
        let backend = self.native_backend.ok_or_else(|| invalid("Sandbox unavailable"))?;
        let policy = super::sandbox::Policy::default().with_additional_projects(self.root,self.extra_policy()?)?;
        let pending = super::node_approval::begin_terminal(self.root,&self.extra_paths(), script, backend,
            self.mode == Some(true), false,300,false,false,None,false,None,self.permissions.terminal,&self.terminal_scope, || {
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
        let extras=self.additional_roots;
        let cancelled = || {
            pending.stopped() || check_compute(compute).is_err() || admission.revoked() || guard.check().is_err() || extras.iter().any(|r|r.guard.check().is_err()) || disconnected.load(std::sync::atomic::Ordering::Acquire)
        };
        // Native reads bypass the per-file RPC guards. Inspect the tree
        // after owner approval, close to actual execution, and remain
        // cancellable throughout preparation.
        let _native=self.lease.as_ref().expect("checked open workspace").native.try_write().map_err(|_|invalid("WORKSPACE_BUSY: another guarded operation is active; continue independent work before retrying the check"))?;
        self.root_guard.check_native_tree(&cancelled)?;
        for extra in extras{extra.guard.check_native_tree(&cancelled)?;}
        let root=self.root;
        std::thread::scope(|scope|scope.spawn(||lyra_workspace::command::run_native_check(&crate::data_directory(),root,script,&policy,cancelled))
            .join().map_err(|_|io::Error::other("Native command supervisor failed"))?)
    }

    pub(super) fn execute(&mut self, request: &Value) -> io::Result<Value> {
        self.check()?;
        if !self.permits(request["tool"].as_str().unwrap_or_default()){return Err(invalid("PROJECT_PERMISSION_DENIED: operation disabled by owner"))}
        if matches!(request["tool"].as_str(),Some("ls"|"read"|"prepare_write"|"write"|"edit"|"mkdir"|"delete")){
            let path=request["path"].as_str().ok_or_else(||invalid("Expected project path"))?;
            if self.multi_root()&&request["tool"]=="ls"&&path=="."{return Ok(json!({"roots":self.root_options()}))}
            let (id,relative)=split_project_path(path,self.multi_root())?;
            let (root,guard)=approved_root(self.root,&self.root_guard,self.additional_roots,id)?;
            let mut scoped=request.clone();scoped["path"]=json!(relative);
            return self.execute_scoped_file(root,&guard,&scoped)
        }
        match request["tool"].as_str() {
            Some("hello") => {
                let mut capabilities = vec!["read", "write", "edit", "mkdir", "delete", "ls", "instructions", "status", "set_session_mode", "prepare_write", "load_skill", "client_mcp"];
                capabilities.retain(|name|self.permits(name));
                if !self.permits("call_mcp_tool"){capabilities.retain(|name|*name!="client_mcp");}
                if self.native_backend.is_some() { capabilities.extend(["run_sandboxed_check","terminal_exec","terminal_poll","terminal_read","terminal_list","terminal_stdin","terminal_stop","terminal_forget"]); }
                Ok(json!({
                "protocol": VERSION,
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "workspace": self.root.to_string_lossy(),
                "capabilities": capabilities,
                "sandbox_backend": self.native_backend,
                "sandbox_output_dirs": [],
                "terminal_workspace_writable":self.terminal_writable(),
                "terminal_max_secs":self.terminal_max_secs(),
                "terminal_isolated_network":self.terminal_network_available(),
                "terminal_publication_available":self.terminal_publish_address().is_some(),
                "terminal_internet_available":self.terminal_internet_available(),
                "terminal_lan":self.terminal_lan(),
                "command_approval": self.permissions.terminal,
                "concurrency": 1,
                "terminal": self.native_backend.is_some(),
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
            Some("terminal_exec"|"terminal_poll"|"terminal_read"|"terminal_list"|"terminal_stdin"|"terminal_stop"|"terminal_forget") => self.terminal_request(request),
            Some("run_sandboxed_check") => {
                if self.native_backend.is_none() { return Err(invalid("SANDBOX_UNAVAILABLE: native checks are not authorized")); }
                let script = request["command"].as_str().ok_or_else(|| invalid("Expected command"))?;
                self.run_command(script)
            },
            Some("run_sandboxed_build") => Err(invalid("SANDBOX_UNAVAILABLE: no owner-authorized persistent output directories")),
            Some("status") => Ok(json!({
                "unresolved_conflicts": self.versions.unresolved_conflicts(),
            })),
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
                let text=Self::project_instructions(&self.root_guard)?;
                Ok(json!({"text":text,"global":context.global,"role":context.role,"skills":context.catalog,"mcp_available":self.mcp_available()}))
            }
            Some("load_skill")=>self.agent_context.as_ref().ok_or_else(||invalid("Initialize agent instructions before using skills"))?.load(request),
            Some("list_mcp_tools")=>{
                if !self.mcp_available(){return Err(invalid("Client MCP is not available in this Work session"))}
                let settings=super::agent_settings::current()?;
                let mut run=self.mcp_run.take().ok_or_else(||invalid("MCP run unavailable"))?;
                let result=run.catalog(&settings.mcp_runtime,settings.mcp_store(),request,&||self.check());
                self.mcp_run=Some(run);
                result
            }
            Some("call_mcp_tool")=>{
                if !self.mcp_available(){return Err(invalid("Client MCP is not available in this Work session"))}
                if !request.as_object().is_some_and(|obj|obj.keys().all(|key|matches!(key.as_str(),"tool"|"tool_call_id"|"server"|"name"|"arguments"))){
                    return Err(invalid("Unexpected MCP invocation fields"))
                }
                let settings=super::agent_settings::current()?;
                let mut run=self.mcp_run.take().expect("MCP run");
                let result=run.call(&settings.mcp_runtime,settings.mcp_store(),self.root,&self.terminal_scope,request,&||self.check());
                self.mcp_run=Some(run);
                result
            }
            _ => Err(invalid("Unsupported Node tool; shell and skill copying are not exposed")),
        }
    }

    fn execute_scoped_file(&mut self,root:&Path,guard:&super::remote_fs::Root,request:&Value)->io::Result<Value>{
        #[cfg(unix)]
        let _=root;
        guard.check()?;
        match request["tool"].as_str(){
            Some("ls") => {
                let _native=self.lease.as_ref().expect("checked open workspace").native.try_read().map_err(|_|invalid("WORKSPACE_BUSY: native process active; collect or stop it first"))?;
                #[cfg(unix)]
                {
                    let relative = if request["path"].as_str() == Some(".") { None }
                        else { Some(relative_path(request)?) };
                    guard.list(relative)
                }
                #[cfg(not(unix))]
                {
                let target = if request["path"].as_str() == Some(".") {
                    root.to_path_buf()
                } else {
                    guard.resolve(relative_path(request)?, true)?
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
                guard.check()?;
                Ok(json!({"entries": entries, "truncated": truncated}))
                }
            }
            Some("read") => {
                let _native=self.lease.as_ref().expect("checked open workspace").native.try_read().map_err(|_|invalid("WORKSPACE_BUSY: native process active; collect or stop it first"))?;
                relative_path(request)?;
                self.versions.read_scoped(guard, &request.to_string())
            }
            Some("prepare_write") => {
                if self.mode != Some(false) { return Err(invalid("Work session required")); }
                let relative=relative_path(request)?;
                let intent=request["intent"].as_str().ok_or_else(||invalid("Expected create, edit or replace intent"))?;
                let _native=self.lease.as_ref().expect("checked open workspace").native.try_read().map_err(|_|invalid("WORKSPACE_BUSY: native check active; work elsewhere"))?;
                let _operation=self.lease.as_ref().expect("checked open workspace").mutation.lock().map_err(|_|invalid("Workspace lock unavailable"))?;
                self.admission.check()?;
                let target=guard.resolve(relative,false)?;
                let newly=match self.claims.as_mut().expect("checked open workspace").claim(&target){
                    Ok(newly)=>newly,Err(error)=>{self.versions.conflict(&target,&error);return Err(error)}
                };
                if let Err(error)=self.versions.preflight_scoped(guard,relative,intent){
                    if newly{self.claims.as_mut().expect("checked open workspace").release(&target);}
                    return Err(error)
                }
                Ok(json!({"reserved":true,"intent":intent}))
            }
            Some("delete")=>{
                if self.mode!=Some(false){return Err(invalid("Work session required"))}
                let relative=relative_path(request)?;
                let directory=match request["kind"].as_str(){Some("file")=>false,Some("directory")=>true,_=>return Err(invalid("Expected file or directory kind"))};
                let _native=self.lease.as_ref().expect("checked open workspace").native.try_read().map_err(|_|invalid("WORKSPACE_BUSY: native check active; work elsewhere"))?;
                let _operation=self.lease.as_ref().expect("checked open workspace").mutation.lock().map_err(|_|invalid("Workspace lock unavailable"))?;
                self.check()?;
                let target=guard.resolve(relative,directory)?;
                let newly=match self.claims.as_mut().expect("checked open workspace").claim(&target){Ok(newly)=>newly,Err(error)=>{self.versions.conflict(&target,&error);return Err(error)}};
                let admission=self.admission;let compute=self.compute;let disconnected=self.disconnected;
                let result=self.versions.delete_scoped(guard,relative,directory,||{
                    check_compute(compute)?;admission.check()?;
                    if disconnected.load(std::sync::atomic::Ordering::Acquire){return Err(invalid("Workspace session stopped"))}
                    Ok(())
                });
                if result.is_ok()||newly{self.claims.as_mut().expect("checked open workspace").release(&target);}
                result?;
                Ok(json!({"deleted":true}))
            }
            Some("write" | "edit" | "mkdir") => {
                if self.mode != Some(false) { return Err(invalid("Work session required")); }
                let relative=relative_path(request)?;
                let directory=request["tool"]=="mkdir";
                let _native=self.lease.as_ref().expect("checked open workspace").native.try_read().map_err(|_|invalid("WORKSPACE_BUSY: native check active; work elsewhere"))?;
                let _operation=self.lease.as_ref().expect("checked open workspace").mutation.lock().map_err(|_|invalid("Workspace lock unavailable"))?;
                self.admission.check()?;
                let target=guard.resolve(relative,directory)?;
                let claim=if directory{self.claims.as_ref().expect("checked open workspace").check_directory(&target).map(|_|false)}else{self.claims.as_mut().expect("checked open workspace").claim(&target)};
                let newly=match claim{
                    Ok(newly)=>newly,Err(error)=>{self.versions.conflict(&target,&error);return Err(error)}
                };
                #[cfg(unix)]
                let result={
                    let admission = self.admission;
                    let disconnected = self.disconnected;
                    let compute=self.compute;
                    mutate_scoped(guard, &mut self.versions, &request.to_string(), || {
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
                        root, &[], |_, _| Err(invalid("Remote skill copying is not available")), &mut self.versions, &request.to_string(),
                        |_| {
                            check_compute(self.compute)?;
                            self.admission.check()?;
                            if self.disconnected.load(std::sync::atomic::Ordering::Acquire) {
                                return Err(invalid("NODE_DISCONNECTED: remote mutation cancelled"));
                            }
                            guard.resolve(relative, directory)?;
                            Ok(true)
                        }, |_| {},
                    )
                };
                if let Err(error)=result{
                    if newly{self.claims.as_mut().expect("checked open workspace").release(&target);}
                    return Err(error)
                }
                Ok(json!({}))
            }
            _=>Err(invalid("Unsupported scoped file operation")),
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
    if root.parent().is_none(){return Err(invalid("A filesystem root cannot be a project"))}
    reject_system_locations(&root_key)?;
    // Cover installations moved outside default directories, including the
    // running binary and an enclosing macOS application bundle.
    let executable=std::env::current_exe()?;
    reject_private_overlap(&root_key,&executable)?;
    #[cfg(target_os="macos")]
    if let Some(bundle)=executable.ancestors().find(|p|p.extension().is_some_and(|s|s.eq_ignore_ascii_case("app"))){
        reject_private_overlap(&root_key,bundle)?;
    }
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

// The owner cannot accidentally turn an OS installation or system-service
// configuration tree into a model-writable project. Canonical and configured
// locations are both checked; ordinary source checkouts remain eligible.
fn reject_system_locations(root_key:&Path)->io::Result<()>{
    #[cfg(unix)]
    for location in ["/bin","/sbin","/usr","/lib","/lib64","/etc","/dev","/proc","/sys","/boot","/run",
        "/var/lib","/var/log","/var/db","/var/run","/var/spool","/root"]{
        reject_private_overlap(root_key,Path::new(location))?;
    }
    #[cfg(target_os="macos")]
    for location in ["/System","/Library","/Applications","/private/etc","/private/var/db","/private/var/root","/opt/homebrew"]{
        reject_private_overlap(root_key,Path::new(location))?;
    }
    #[cfg(windows)]
    {
        let system=std::env::var_os("SystemRoot").ok_or_else(||invalid("Missing Windows SystemRoot"))?;
        reject_private_overlap(root_key,Path::new(&system))?;
        for name in ["WINDIR","ProgramFiles","ProgramFiles(x86)","ProgramW6432","ProgramData"]{
            if let Some(value)=std::env::var_os(name).filter(|s|!s.is_empty()){
                reject_private_overlap(root_key,Path::new(&value))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod host_boundary_tests{
    use super::*;
    #[test]fn approved_roots_are_independent(){
        let d=tempfile::tempdir().unwrap();
        let base=d.path().canonicalize().unwrap();
        let primary=base.join("primary");let extra=base.join("extra");
        fs::create_dir(&primary).unwrap();fs::create_dir(&extra).unwrap();
        fs::write(primary.join("same.txt"),"primary").unwrap();
        fs::write(extra.join("same.txt"),"extra").unwrap();
        let guard=super::super::remote_fs::Root::capture(&primary).unwrap();
        let roots=[super::super::projects::PinnedRoot{id:"a".repeat(32),root:extra.clone(),guard:super::super::remote_fs::Root::capture(&extra).unwrap()}];
        for (id,expected) in [("primary","primary"),(roots[0].id.as_str(),"extra"),("primary","primary")]{
            let (_,selected)=approved_root(&primary,&guard,&roots,id).unwrap();
            let (_,bytes)=selected.read(Path::new("same.txt"),1024).unwrap();
            assert_eq!(bytes,expected.as_bytes());
        }
        assert!(approved_root(&primary,&guard,&roots,"unknown").is_err());
        assert!(approved_root(&primary,&guard,&roots,extra.to_str().unwrap()).is_err());
        assert_eq!(split_project_path("primary/same.txt",true).unwrap(),("primary","same.txt"));
        assert_eq!(split_project_path("primary/.",true).unwrap(),("primary","."));
        assert!(split_project_path("same.txt",true).is_err());
        assert_eq!(split_project_path("src/a",false).unwrap(),("primary","src/a"));
    }
    #[cfg(unix)]
    #[test]fn refuses_os_and_device_projects(){
        for path in ["/usr","/etc","/dev","/proc","/sys","/boot","/var/lib"]{
            assert!(reject_system_locations(&lyra_workspace::path_key(Path::new(path))).is_err(),"{path}");
        }
    }
    #[cfg(windows)]
    #[test]fn refuses_windows_system_project(){
        let path=std::env::var_os("SystemRoot").unwrap();
        assert!(reject_system_locations(&lyra_workspace::path_key(Path::new(&path))).is_err());
    }
    #[test]fn refuses_running_executable_as_project(){
        let exe=std::env::current_exe().unwrap();
        let parent=exe.parent().unwrap();
        assert!(reject_private_overlap(&lyra_workspace::path_key(parent),&exe).is_err());
    }
}

fn check_compute(compute:Option<&lyra_protocol::client_link::Handle>)->io::Result<()>{
    if compute.is_some_and(|handle|*handle.closed().borrow()){
        return Err(invalid("NODE_DISCONNECTED: selected inference connection closed"))
    }
    Ok(())
}

/// Local Pi only. The project owner's existing native_checks flag is
/// captured with the pinned workspace grant. A peer cannot set it.
pub(super) fn with_pi_workspace<T>(
    root:&Path,pinned:super::remote_fs::Root,additional_roots:&[super::projects::PinnedRoot],admission:&super::node_access::Admission,
    lease:Arc<ProjectLease>,stop:&Arc<std::sync::atomic::AtomicBool>,review:bool,
    compute:Option<&lyra_protocol::client_link::Handle>,permissions:super::workspace_policy::Permissions,
    terminal_scope:super::workspace_policy::TerminalScope,
    run:impl FnOnce(&mut Workspace<'_>)->io::Result<T>,
)->io::Result<T>{
    with_local_workspace(root,pinned,additional_roots,admission,lease,stop,review,compute,permissions,terminal_scope,run)
}
fn with_local_workspace<T>(
    root:&Path,pinned:super::remote_fs::Root,additional_roots:&[super::projects::PinnedRoot],admission:&super::node_access::Admission,
    lease:Arc<ProjectLease>,stop:&Arc<std::sync::atomic::AtomicBool>,review:bool,
    compute:Option<&lyra_protocol::client_link::Handle>,permissions:super::workspace_policy::Permissions,
    terminal_scope:super::workspace_policy::TerminalScope,
    run:impl FnOnce(&mut Workspace<'_>)->io::Result<T>,
)->io::Result<T>{
    admission.check()?;check_compute(compute)?;
    if validate_root(root)?!=root{return Err(invalid("Saved workspace path changed"))}
    let native_backend=permissions.native_backend(super::sandbox::backend);
    // Missing native isolation disables native tools, not guarded file Work.
    // Launch still revalidates the native policy, pinned directory and grant.
    let root_guard=pinned.duplicate(root)?;
    let mut workspace=Workspace{root,root_guard,additional_roots,versions:FileVersions::default(),claims:Some(FileClaims::new(lease.clone())),lease:Some(lease),
        native_backend,permissions,terminal_scope,terminal:None,terminal_observer:None,compute,disconnected:stop,admission,mode:Some(review),agent_context:None,mcp_run:None};
    workspace.check()?;
    run(&mut workspace)
}
