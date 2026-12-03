//! Owner-selected local project registry for the standalone client. The
//! compute peer can only select a previously approved stable identifier.
use std::{collections::{BTreeMap,BTreeSet}, fs, io::{self, Read}, path::{Path, PathBuf}, sync::{Arc, Mutex}, time::{Duration, Instant}};
use tokio::sync::watch;
use serde_json::{Value, json};

use lyra_protocol::client_link::Project;
use serde::{Deserialize, Serialize};

use super::{workspace_policy::WorkspaceProfile, node, remote_fs, remote_workspaces};

const MAX_PROJECTS: usize = 64;
const MAX_RECORD: u64 = 16 * 1024 * 1024;
const MAX_DUTY_NODES: usize = 16;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    name: String,
    root: PathBuf,
    identity: String,
    enabled: bool,
    native_checks: bool,
    // Existing graphs still require explicit opt-in; old registries permit it.
    #[serde(default = "parallel_default")]
    parallel_allowed: bool,
    // Empty values are intentional clears, not missing legacy settings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    node_duties: BTreeMap<String,String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    worker_nodes: BTreeSet<String>,
    #[serde(default, skip_serializing_if="BTreeSet::is_empty")]
    api_grants:BTreeSet<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registry {
    entries: Vec<Entry>,
    #[serde(default)] explicit_compute_grants: bool,
}

pub(super) struct Approved {
    pub(super) project: Project,
    pub(super) profile: WorkspaceProfile,
    pub(super) guard: remote_fs::Root,
    pub(super) worker_nodes: BTreeSet<String>,
}

fn parallel_default()->bool{true}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn valid_node_id(id: &str) -> bool {
    id.strip_prefix("pc:").is_some_and(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

fn valid_api_id(id:&str)->bool{id.strip_prefix("api:").is_some_and(|s|s.len()==32&&s.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)))}

fn validate_duties(id: &str, text: &str) -> io::Result<()> {
    if !valid_node_id(id) || text.len() > 8000 || text.contains('\0') {
        return Err(invalid("Invalid node identity or duties"));
    }
    Ok(())
}

fn overlap(a: &Path, b: &Path) -> bool {
    lyra_workspace::paths_overlap(&lyra_workspace::path_key(a), &lyra_workspace::path_key(b))
}

fn path(data: &Path) -> PathBuf { data.join("client-projects.json") }

impl Registry {
    pub(super) fn load(data: &Path) -> io::Result<Self> {
        let path = path(data);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_RECORD {
            return Err(invalid("Invalid client project registry"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
                return Err(invalid("Unsafe client project registry permissions"));
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 { return Err(invalid("Client registry is a reparse point")); }
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?.take(MAX_RECORD + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_RECORD { return Err(invalid("Oversized client project registry")); }
        let registry: Self = serde_json::from_slice(&bytes)?;
        registry.validate()?;
        Ok(registry)
    }

    fn validate(&self) -> io::Result<()> {
        if self.entries.len() > MAX_PROJECTS { return Err(invalid("Client project registry is full")); }
        let roots: Vec<_> = self.entries.iter().map(|entry| remote_workspaces::RemoteRoot {
            id: entry.id.clone(), name: entry.name.clone(), root: entry.root.to_string_lossy().into_owned(),
        }).collect();
        remote_workspaces::validate(&roots)?;
        for (index, entry) in self.entries.iter().enumerate() {
            if entry.worker_nodes.len()>8||entry.worker_nodes.iter().any(|id|!valid_node_id(id)){return Err(invalid("Invalid Compute worker grants"));}
            if entry.api_grants.len()>8||entry.api_grants.iter().any(|id|!valid_api_id(id)){return Err(invalid("Invalid external API grants"))}
            if entry.node_duties.len() > MAX_DUTY_NODES { return Err(invalid("Too many saved node duties")); }
            for (id,text) in &entry.node_duties { validate_duties(id,text)?; }
            if !entry.root.is_absolute() || entry.root.to_str().is_none() || entry.identity.is_empty()
                || entry.identity.len() > 256 || self.entries[..index].iter().any(|old| overlap(&old.root, &entry.root)) {
                return Err(invalid("Invalid or overlapping registered projects"));
            }
        }
        Ok(())
    }

    fn save(&self, data: &Path) -> io::Result<()> {
        self.validate()?;
        if serde_json::to_vec_pretty(self)?.len() as u64 > MAX_RECORD { return Err(invalid("Client project registry is full")); }
        crate::storage::write_json_pretty(&path(data), self)
    }

    /// One-time migration under the process-exclusive credential store lock,
    /// before any supervisor starts or any credential can be replaced. Only
    /// the previously saved pinned peer inherits its former grants.
    pub(super) fn migrate_compute_grants(&mut self,data:&Path,legacy_node:Option<&str>)->io::Result<()>{
        if self.explicit_compute_grants{return Ok(())}
        let mut next=self.clone();
        if let Some(node)=legacy_node{
            if !valid_node_id(node){return Err(invalid("Invalid saved Compute identity"))}
            for entry in next.entries.iter_mut().filter(|e|e.enabled){entry.worker_nodes.insert(node.into());}
        }
        next.explicit_compute_grants=true;
        next.save(data)?;
        *self=next;Ok(())
    }

    pub(super) fn forget_worker(&mut self,data:&Path,node:&str)->io::Result<()>{
        if !valid_node_id(node){return Err(invalid("Invalid Compute identity"))}
        let mut next=self.clone();
        for entry in &mut next.entries{entry.worker_nodes.remove(node);}
        next.save(data)?;*self=next;Ok(())
    }

    pub(super) fn add(&mut self, data: &Path, root: &Path, name: Option<String>, native_checks: bool) -> io::Result<()> {
        self.prepare_add(root, name, native_checks)?;
        self.save(data)
    }

    fn prepare_add(&mut self, root: &Path, name: Option<String>, native_checks: bool) -> io::Result<String> {
        let root = node::validate_root(root)?;
        let guard = remote_fs::Root::capture(&root)?;
        let identity = guard.identity()?;
        if native_checks {
            lyra_workspace::sandbox::backend()?;
            lyra_workspace::sandbox::Policy::new(&root, Vec::new())?;
        }
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.root == root) {
            if entry.identity != identity { return Err(invalid("Registered directory was replaced; old project cannot be rebound")); }
            if let Some(name) = name { entry.name = name; }
            entry.enabled = true;
            entry.native_checks = native_checks;
            Ok(entry.id.clone())
        } else {
            if self.entries.iter().any(|entry| overlap(&entry.root, &root)) {
                return Err(invalid("Choose a non-overlapping dedicated project directory"));
            }
            let mut random = [0u8; 16];
            getrandom::fill(&mut random).map_err(|error| invalid(error.to_string()))?;
            let id = random.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
            let name = name.unwrap_or_else(|| root.file_name().unwrap_or_default().to_string_lossy().into_owned());
            self.entries.push(Entry { id: id.clone(), name, root, identity, enabled: true, native_checks, parallel_allowed:true, node_duties: BTreeMap::new(),worker_nodes:BTreeSet::new(),api_grants:BTreeSet::new() });
            Ok(id)
        }
    }

    pub(super) fn disable(&mut self, data: &Path, id: &str) -> io::Result<()> {
        let entry = self.entries.iter_mut().find(|entry| entry.id == id)
            .ok_or_else(|| invalid("Unknown client project ID"))?;
        // Keep the old binding as a tombstone; never reassign its ID.
        entry.enabled = false;
        entry.worker_nodes.clear();
        entry.api_grants.clear();
        self.save(data)
    }

    pub(super) fn view(&self) -> serde_json::Value {
        serde_json::Value::Array(self.entries.iter().map(|entry| serde_json::json!({
            "id": entry.id, "name": entry.name, "root": entry.root,
            "enabled": entry.enabled, "native_checks": entry.native_checks, "parallel_allowed":entry.parallel_allowed, "node_duties": entry.node_duties,"worker_nodes":entry.worker_nodes,"api_grants":entry.api_grants,
        })).collect())
    }

    fn approve(entry: &Entry) -> io::Result<Approved> {
        let root = node::validate_root(&entry.root)?;
        if root != entry.root { return Err(invalid("Registered workspace path changed")); }
        let guard = remote_fs::Root::capture(&root)?;
        if guard.identity()? != entry.identity { return Err(invalid("Registered workspace directory was replaced")); }
        if entry.native_checks {
            lyra_workspace::sandbox::backend()?;
            lyra_workspace::sandbox::Policy::new(&root, Vec::new())?;
        }
        Ok(Approved {
            project: Project {
                id: entry.id.clone(), name: entry.name.clone(),
                root: root.to_str().ok_or_else(|| invalid("Workspace path is not UTF-8"))?.to_owned(),
            },
            profile: WorkspaceProfile { root, native_checks: entry.native_checks },
            guard,
            worker_nodes:entry.worker_nodes.clone(),
        })
    }
}

const MAX_PENDING: usize = 16;
const APPROVAL_LIFETIME: Duration = Duration::from_secs(300);

struct Pending {
    id: String,
    root: PathBuf,
    name: Option<String>,
    guard: remote_fs::Root,
    expires: Instant,
    denied: bool,
}

struct Local {
    registry: Registry,
    pending: Vec<Pending>,
    unavailable: BTreeMap<String, String>,
}

/// Local authorization is independent from the remote manifest. An addition
/// is published only after the owner has approved the exact directory and
/// the durable registry has been written. Removals rotate the access gate.
pub(super) struct Live {
    data: PathBuf,
    local: Mutex<Local>,
    updates: watch::Sender<Arc<Vec<Approved>>>,
}

impl Live {
    pub(super) fn open(data: PathBuf) -> io::Result<Self> {
        let registry = Registry::load(&data)?;
        // A missing disk or changed project directory must not prevent
        // access to the owner UI. Exclude it from the advertised manifest.
        let mut approved = Vec::new();
        let mut unavailable = BTreeMap::new();
        for entry in registry.entries.iter().filter(|entry| entry.enabled) {
            match Registry::approve(entry) {
                Ok(project) => approved.push(project),
                Err(error) => { unavailable.insert(entry.id.clone(), error.to_string()); }
            }
        }
        let updates = watch::channel(Arc::new(approved)).0;
        Ok(Self { data, local: Mutex::new(Local { registry, pending: Vec::new(), unavailable }), updates })
    }

    pub(super) fn check_approved(&self,id:&str)->io::Result<()> {
        let approved=self.updates.borrow();
        let entry=approved.iter().find(|p|p.project.id==id).ok_or_else(||invalid("Project not approved"))?;
        entry.guard.check()
    }

    // Capture policy and its revocation generation under the same registry
    // lock as owner grant changes; no new epoch can see the old grant with
    // the newly rotated generation.
    pub(super) fn epoch(&self)->io::Result<(Option<super::node_access::Admission>,watch::Receiver<Arc<Vec<Approved>>>)>{
        let _local=self.local.lock().expect("local projects");
        Ok((super::node_access::Admission::capture_optional()?,self.updates.subscribe()))
    }

    /// API data egress is a distinct owner grant, never inherited from a PC
    /// pairing. Capture it and the revocation epoch under the registry lock.
    pub(super) fn api_access(&self,project:&str,api:&str)->io::Result<(super::node_access::Admission,PathBuf,remote_fs::Root)>{
        let local=self.local.lock().expect("local projects");
        if !valid_api_id(api)||!local.registry.entries.iter().any(|e|e.id==project&&e.enabled&&e.api_grants.contains(api)){
            return Err(invalid("External API is not authorized for this project"))
        }
        let admission=super::node_access::Admission::capture_optional()?.ok_or_else(||invalid("Workspace access is disabled"))?;
        let approved=self.updates.borrow();
        let entry=approved.iter().find(|p|p.project.id==project).ok_or_else(||invalid("Project not approved"))?;
        let root=entry.profile.root.clone();
        let guard=entry.guard.duplicate(&root)?;
        admission.check()?;
        Ok((admission,root,guard))
    }

    pub(super) fn set_api_grant(&self,project:Option<&str>,api:&str,enabled:bool)->io::Result<()>{
        if !valid_api_id(api)||enabled&&project.is_none(){return Err(invalid("Invalid external API grant"))}
        let mut local=self.local.lock().expect("local projects");
        let mut next=local.registry.clone();
        if let Some(id)=project{
            let entry=next.entries.iter_mut().find(|p|p.id==id&&p.enabled).ok_or_else(||invalid("Unknown or disabled project"))?;
            if enabled{self.check_approved(id)?;entry.api_grants.insert(api.into());}
            else{entry.api_grants.remove(api);}
        }else{for entry in &mut next.entries{entry.api_grants.remove(api);}}
        if next.entries.iter().zip(&local.registry.entries).all(|(a,b)|a.api_grants==b.api_grants){return Ok(())}
        // Rotate before persisting, so previously captured sessions cannot
        // resume after revoke/regrant. No new Compute permissions are added.
        super::node_access::change_policy(||next.save(&self.data))?;
        local.registry=next;
        Ok(())
    }

    pub(super) fn worker_allowed(&self,project:&str,node:&str)->bool{
        self.updates.borrow().iter().any(|p|p.project.id==project&&p.worker_nodes.contains(node))
    }

    pub(super) fn set_worker_grant(&self,project:Option<&str>,node:&str,enabled:bool)->io::Result<()>{
        if !valid_node_id(node)||enabled&&project.is_none(){return Err(invalid("Invalid worker grant"))}
        let mut local=self.local.lock().expect("local projects");
        let mut next=local.registry.clone();
        if let Some(id)=project{
            let entry=next.entries.iter_mut().find(|p|p.id==id&&p.enabled).ok_or_else(||invalid("Unknown or disabled project"))?;
            if enabled{
                self.check_approved(id)?;
                entry.worker_nodes.insert(node.into());
            }else{entry.worker_nodes.remove(node);}
        }else{for entry in &mut next.entries{entry.worker_nodes.remove(node);}}
        if next.entries.iter().zip(&local.registry.entries).all(|(a,b)|a.worker_nodes==b.worker_nodes){return Ok(())}
        let mut approved=Vec::new();
        let mut unavailable=local.unavailable.clone();
        for old in self.updates.borrow().iter(){
            let entry=next.entries.iter().find(|p|p.id==old.project.id).expect("approved project");
            match old.guard.duplicate(&old.profile.root){
                Ok(guard)=>approved.push(Approved{project:old.project.clone(),profile:old.profile.clone(),guard,worker_nodes:entry.worker_nodes.clone()}),
                Err(error)=>{unavailable.insert(old.project.id.clone(),error.to_string());}
            }
        }
        super::node_access::change_policy(||next.save(&self.data))?;
        local.registry=next;local.unavailable=unavailable;
        self.updates.send_replace(Arc::new(approved));
        Ok(())
    }

    pub(super) fn view(&self) -> (Value, Value) {
        let mut local = self.local.lock().expect("local projects");
        Self::expire(&mut local);
        let pending = local.pending.iter().filter(|request| !request.denied).map(|request| json!({
            "id": request.id, "root": request.root, "name": request.name,
        })).collect::<Vec<_>>();
        let mut projects = local.registry.view();
        if let Some(rows) = projects.as_array_mut() {
            for row in rows {
                if let Some(issue) = row["id"].as_str().and_then(|id| local.unavailable.get(id)) {
                    row["issue"] = json!(issue);
                }
            }
        }
        (projects, json!(pending))
    }

    pub(super) fn parallel_allowed(&self,id:&str)->bool{
        self.local.lock().expect("local projects").registry.entries.iter().any(|e|e.id==id&&e.enabled&&e.parallel_allowed)
    }
    // Scheduling policy only; never change workspace grants or epochs.
    pub(super) fn set_parallel(&self,id:&str,enabled:bool)->io::Result<()>{
        let mut local=self.local.lock().expect("local projects");
        let mut next=local.registry.clone();
        let entry=next.entries.iter_mut().find(|e|e.id==id&&e.enabled).ok_or_else(||invalid("Unknown or disabled local project"))?;
        if entry.parallel_allowed==enabled{return Ok(())}
        entry.parallel_allowed=enabled;
        next.save(&self.data)?;
        local.registry=next;
        Ok(())
    }

    // Routing metadata is owned by this client and editable without a live
    // compute connection. This does not grant filesystem access.
    pub(super) fn set_node_duties(&self, project_id: &str, node_id: &str, duties: &str) -> io::Result<String> {
        let duties = duties.trim();
        validate_duties(node_id, duties)?;
        let mut local = self.local.lock().expect("local projects");
        let mut next = local.registry.clone();
        let entry = next.entries.iter_mut().find(|p| p.id == project_id && p.enabled)
            .ok_or_else(|| invalid("Unknown or disabled local project"))?;
        if entry.node_duties.get(node_id).is_some_and(|old| old == duties) { return Ok(duties.into()); }
        entry.node_duties.insert(node_id.into(), duties.into());
        next.save(&self.data)?;
        local.registry = next;
        Ok(duties.into())
    }

    // Migrate old per-host descriptions only for the authenticated PC and
    // its manifest mapping. Never overwrite an owner edit or explicit clear.
    pub(super) fn import_node_duties(&self, node_id: &str, legacy: &BTreeMap<String,String>) -> io::Result<()> {
        let mut local = self.local.lock().expect("local projects");
        let mut next = local.registry.clone();
        let mut changed = false;
        for entry in next.entries.iter_mut().filter(|p| p.enabled) {
            if let Some(text) = legacy.get(&entry.id) {
                if text.is_empty() || entry.node_duties.contains_key(node_id) { continue; }
                validate_duties(node_id,text)?;
                entry.node_duties.insert(node_id.into(),text.clone());
                changed = true;
            }
        }
        if changed {
            next.save(&self.data)?;
            local.registry = next;
        }
        Ok(())
    }

    fn expire(local: &mut Local) {
        let now = Instant::now();
        local.pending.retain(|request| request.expires > now);
    }

    fn existing(local: &Local, root: &Path, identity: &str) -> io::Result<Option<String>> {
        if let Some(entry) = local.registry.entries.iter().find(|entry| entry.root == root) {
            if entry.identity != identity { return Err(invalid("Registered directory was replaced; old project cannot be rebound")); }
            if entry.enabled { return Ok(Some(entry.id.clone())); }
        }
        Ok(None)
    }

    fn registered(id: String, synced: &BTreeMap<String, u64>) -> Value {
        match synced.get(&id) {
            Some(project_id) => json!({"status":"ready","project_id":project_id,"client_id":id}),
            None => json!({"status":"registered","client_id":id,"message":"Approved locally; the compute connection and project access must be ready. After synchronization call register_project again or list_projects; do not delegate without a numeric project_id."}),
        }
    }

    /// Called only by the authenticated local MCP adapter, never by the
    /// compute peer. A missing, explicitly requested directory can be created
    /// exclusively and registered without a separate confirmation.
    pub(super) fn request(&self, root: &Path, name: Option<String>, create: bool, synced: &BTreeMap<String, u64>) -> io::Result<Value> {
        if create {
            match fs::symlink_metadata(root) {
                Err(error) if error.kind() == io::ErrorKind::NotFound =>
                    return self.create_project(root, name),
                Err(error) => return Err(error),
                Ok(_) => {}, // Existing folders still use the owner approval path.
            }
        }
        let root = node::validate_root(root)?;
        let guard = remote_fs::Root::capture(&root)?;
        let identity = guard.identity()?;
        let mut local = self.local.lock().expect("local projects");
        if let Some(id) = Self::existing(&local, &root, &identity)? {
            if local.unavailable.contains_key(&id) {
                return Ok(json!({"status":"unavailable","client_id":id,
                    "message":"The owner must restore this registered directory and explicitly enable it in Lyra Client."}));
            }
            if let Some(approved) = self.updates.borrow().iter().find(|entry| entry.project.id == id) {
                approved.guard.check()?;
            }
            return Ok(Self::registered(id, synced));
        }
        if name.as_ref().is_some_and(|name| name.trim().is_empty() || name.chars().count() > 120 || name.chars().any(char::is_control)) {
            return Err(invalid("Invalid project name"));
        }
        // Reject unregistrable paths before requesting owner approval.
        let mut candidate = local.registry.clone();
        candidate.prepare_add(&root, name.clone(), false)?;
        candidate.validate()?;
        Self::expire(&mut local);
        if let Some(request) = local.pending.iter().find(|request| request.root == root) {
            request.guard.check()?;
            return Ok(json!({"status":if request.denied {"denied"} else {"approval_required"},
                "request_id":request.id,"message":if request.denied {"Owner denied this project. Do not retry without permission."} else {"Approve this exact directory in Lyra Client, then call register_project again."}}));
        }
        if local.pending.len() >= MAX_PENDING { return Err(invalid("Too many pending project approvals")); }
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|error| invalid(error.to_string()))?;
        let id = random.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        local.pending.push(Pending { id: id.clone(), root, name, guard, expires: Instant::now() + APPROVAL_LIFETIME, denied: false });
        Ok(json!({"status":"approval_required","request_id":id,"message":"Approve this exact directory in Lyra Client, then call register_project again."}))
    }

    fn create_project(&self, root: &Path, name: Option<String>) -> io::Result<Value> {
        if !root.is_absolute() || root.components().any(|part| matches!(part, std::path::Component::ParentDir)) {
            return Err(invalid("Use an absolute project path without parent traversal"));
        }
        if name.as_ref().is_some_and(|name| name.trim().is_empty() || name.chars().count() > 120 || name.chars().any(char::is_control)) {
            return Err(invalid("Invalid project name"));
        }
        let parent = root.parent().ok_or_else(|| invalid("Missing project parent"))?.canonicalize()?;
        let child = Path::new(root.file_name().ok_or_else(|| invalid("Missing project directory name"))?);
        let target = parent.join(child);
        node::validate_root_location(&target)?;
        if target.to_str().is_none() {
            return Err(invalid("Project path must be UTF-8"));
        }
        let mut local = self.local.lock().expect("local projects");
        if local.registry.entries.len() >= MAX_PROJECTS {
            return Err(invalid("Client project registry is full"));
        }
        if local.registry.entries.iter().any(|entry| overlap(&entry.root, &target)) {
            return Err(invalid("Choose a non-overlapping dedicated project directory"));
        }
        let parent = remote_fs::Root::capture(&parent)?;
        let guard = parent.create_child_exclusive(child)?;
        let id = self.register(&mut local, &target, name, false, &guard)?;
        // A newly registered project never has a compute-side numeric ID yet.
        Ok(Self::registered(id, &BTreeMap::new()))
    }

    /// Preserve pinned identities for all surviving entries. Do not
    /// recapture unrelated roots during an owner action or silently grant
    /// previously unavailable projects.
    fn surviving(&self, excluding: &str) -> io::Result<Vec<Approved>> {
        self.updates.borrow().iter().filter(|entry| entry.project.id != excluding).map(|entry| {
            Ok(Approved { project: entry.project.clone(), profile: entry.profile.clone(),
                guard: entry.guard.duplicate(&entry.profile.root)?,worker_nodes:entry.worker_nodes.clone() })
        }).collect()
    }

    fn register(&self, local: &mut Local, root: &Path, name: Option<String>, native_checks: bool, guard: &remote_fs::Root) -> io::Result<String> {
        let identity = guard.identity()?;
        if let Some(id) = Self::existing(local, root, &identity)? {
            if !local.unavailable.contains_key(&id) { return Ok(id); }
        }
        let mut next = local.registry.clone();
        let name = next.entries.iter().find(|entry| entry.root == root).map(|entry| entry.name.clone()).or(name);
        let id = next.prepare_add(root, name, native_checks)?;
        guard.check()?;
        let entry = next.entries.iter().find(|entry| entry.id == id).expect("prepared project");
        let project = Registry::approve(entry)?;
        // A new capture cannot replace the directory the owner approved.
        guard.check()?;
        if project.guard.identity()? != identity { return Err(invalid("Approved directory changed")); }
        let mut approved = self.surviving(&id)?;
        approved.push(project);
        next.save(&self.data)?;
        local.registry = next;
        local.unavailable.remove(&id);
        self.updates.send_replace(Arc::new(approved));
        Ok(id)
    }

    /// Direct local owner action, independent of the MCP credential.
    pub(super) fn add(&self, root: &Path, name: Option<String>, native_checks: bool) -> io::Result<String> {
        let root = node::validate_root(root)?;
        let guard = remote_fs::Root::capture(&root)?;
        let mut local = self.local.lock().expect("local projects");
        let id = self.register(&mut local, &root, name, native_checks, &guard)?;
        local.pending.retain(|request| request.root != root);
        Ok(id)
    }

    pub(super) fn decide(&self, id: &str, allow: bool) -> io::Result<()> {
        let mut local = self.local.lock().expect("local projects");
        Self::expire(&mut local);
        let index = local.pending.iter().position(|request| request.id == id && !request.denied)
            .ok_or_else(|| invalid("Project approval expired or already decided"))?;
        if !allow {
            local.pending[index].denied = true;
            return Ok(());
        }
        let request = local.pending.remove(index);
        request.guard.check()?;
        self.register(&mut local, &request.root, request.name, false, &request.guard)?;
        Ok(())
    }

    pub(super) fn disable(&self, id: &str) -> io::Result<()> {
        let mut local = self.local.lock().expect("local projects");
        let mut next = local.registry.clone();
        let entry = next.entries.iter_mut().find(|entry| entry.id == id)
            .ok_or_else(|| invalid("Unknown client project ID"))?;
        entry.enabled = false;
        entry.worker_nodes.clear();
        entry.api_grants.clear();
        let root = entry.root.clone();
        // Revocation must succeed even if some OTHER approved root has
        // disappeared. Exclude all now-invalid roots, never recapture.
        let mut approved = Vec::new();
        let mut unavailable = local.unavailable.clone();
        for old in self.updates.borrow().iter().filter(|old| old.project.id != id) {
            match old.guard.duplicate(&old.profile.root) {
                Ok(guard) => approved.push(Approved { project: old.project.clone(), profile: old.profile.clone(), guard,worker_nodes:old.worker_nodes.clone() }),
                Err(error) => { unavailable.insert(old.project.id.clone(), error.to_string()); }
            }
        }
        super::node_access::change_policy(|| next.save(&self.data))?;
        local.registry = next;
        unavailable.remove(id);
        local.unavailable = unavailable;
        self.updates.send_replace(Arc::new(approved));
        local.pending.retain(|request| request.root != root);
        Ok(())
    }
}

#[cfg(test)]
mod hub_policy_tests {
    use super::*;
    #[test]
    fn legacy_entry_without_duties_loads() {
        let entry:Entry=serde_json::from_value(json!({"id":"a","name":"Project","root":"/tmp/project","identity":"test","enabled":true,"native_checks":false})).unwrap();
        assert!(entry.node_duties.is_empty());assert!(entry.parallel_allowed);assert!(entry.api_grants.is_empty());
    }
    #[test]
    fn hub_migrates_legacy_compute_grants_once_and_never_regrants(){
        let dir=tempfile::tempdir().unwrap();
        let data=dir.path().canonicalize().unwrap();
        let old=format!("pc:{}","a".repeat(64));
        let other=format!("pc:{}","b".repeat(64));
        let replacement=format!("pc:{}","c".repeat(64));
        let entry=|id:&str,name:&str,enabled:bool|->Entry{
            serde_json::from_value(json!({"id":id,"name":name,"root":data.join(name),"identity":"test","enabled":enabled,"native_checks":false})).unwrap()
        };
        let mut registry=Registry::default();
        registry.entries.push(entry(&"1".repeat(32),"active",true));
        registry.entries.push(entry(&"2".repeat(32),"disabled",false));
        registry.entries[0].worker_nodes.insert(other.clone());
        registry.save(&data).unwrap();
        let mut registry=Registry::load(&data).unwrap();
        registry.migrate_compute_grants(&data,Some(&old)).unwrap();
        assert_eq!(registry.entries[0].worker_nodes,BTreeSet::from([old.clone(),other.clone()]));
        assert!(registry.entries[1].worker_nodes.is_empty());
        registry.forget_worker(&data,&old).unwrap();
        let mut registry=Registry::load(&data).unwrap();
        registry.migrate_compute_grants(&data,Some(&replacement)).unwrap();
        assert_eq!(registry.entries[0].worker_nodes,BTreeSet::from([other]));
        assert!(registry.entries[1].worker_nodes.is_empty());
        assert!(registry.explicit_compute_grants);
    }
    #[test]
    fn hub_migration_without_saved_pin_never_grants_new_pairing(){
        let dir=tempfile::tempdir().unwrap();
        let data=dir.path().canonicalize().unwrap();
        let mut registry=Registry::default();
        registry.entries.push(serde_json::from_value(json!({"id":"1".repeat(32),"name":"project","root":data.join("project"),"identity":"test","enabled":true,"native_checks":false})).unwrap());
        registry.migrate_compute_grants(&data,None).unwrap();
        let mut registry=Registry::load(&data).unwrap();
        registry.migrate_compute_grants(&data,Some(&format!("pc:{}","a".repeat(64)))).unwrap();
        assert!(registry.entries[0].worker_nodes.is_empty());
    }
    #[test]
    fn node_duties_identity_and_size_validation() {
        let node=format!("pc:{}", "a".repeat(64));
        assert!(validate_duties(&node,"").is_ok());
        assert!(validate_duties("compute","legacy").is_err());
        assert!(validate_duties(&node,&"x".repeat(8001)).is_err());
    }
}
