//! Owner-selected local project registry for the standalone client. The
//! compute peer can only select a previously approved stable identifier.
use std::{collections::{BTreeMap,BTreeSet}, fs, io::{self, Read}, path::{Path, PathBuf}, sync::{Arc, Mutex}, time::{Duration, Instant}};
use tokio::sync::watch;
use serde_json::{Value, json};

use lyra_protocol::workspace_manifest::RemoteRoot as Project;
use serde::{Deserialize, Serialize};

use super::{workspace_policy::{WorkspaceProfile,Permissions,TerminalMode}, node, remote_fs, remote_workspaces};

const MAX_PROJECTS: usize = 64;
const MAX_ADDITIONAL_ROOTS:usize=7;
const MAX_RECORD: u64 = 16 * 1024 * 1024;
// Eight Compute nodes, eight API profiles and one Open WebUI session.
const MAX_DUTY_NODES: usize = 17;

/// Advisory owner preference, independent of grants and scheduler permissions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum OrchestrationStrategy {
    Speed,
    #[default]
    Balanced,
    LocalFirst,
}

#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct AdditionalRoot{id:String,root:PathBuf,identity:String}
const MAX_NAMED_FOLDERS:usize=16;
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FolderReference{
    name:String,
    purpose:String,
    path:String,
    root_id:Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    root_identity:Option<String>,
}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct PortableFolder{
    name:String,purpose:String,path:String,root_index:Option<usize>,
}
fn validate_folder_text(name:&str,purpose:&str,path:&str)->io::Result<()>{
    if name.trim().is_empty()||name.len()>120||name.chars().any(char::is_control)
        ||purpose.trim().is_empty()||purpose.len()>512||purpose.chars().any(char::is_control)
        ||path.len()>512||(!path.is_empty()&&!path.split('/').all(|part|{
            !part.is_empty()&&!matches!(part,"."|"..")&&!part.ends_with(['.',' '])
            &&part.chars().all(|c|!c.is_control()&&!matches!(c,'\\'|':'|'<'|'>'|'"'|'|'|'?'|'*'))
        })){return Err(invalid("Invalid named folder name, purpose or relative path"));}
    Ok(())
}
fn validate_folders(folders:&[FolderReference])->io::Result<()>{
    if folders.len()>MAX_NAMED_FOLDERS{return Err(invalid("Too many named folders"));}
    let mut names=BTreeSet::new();
    for f in folders{
        validate_folder_text(&f.name,&f.purpose,&f.path)?;
        if !names.insert(f.name.trim().to_lowercase())||f.root_id.as_ref().is_some_and(|id|id!="primary"&&(id.len()!=32||!id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))))
            ||f.root_identity.as_ref().is_some_and(|id|id.is_empty()||id.len()>256)||f.root_identity.is_some()&&f.root_id.is_none(){
            return Err(invalid("Invalid or duplicate named folder reference"));
        }
    }
    Ok(())
}
fn folder_guard<'a>(entry:&'a Approved,id:&str)->Option<&'a remote_fs::Root>{
    if id=="primary"{Some(&entry.guard)}else{entry.additional_roots.iter().find(|r|r.id==id).map(|r|&r.guard)}
}
fn folder_available(f:&FolderReference,approved:Option<&Approved>)->bool{
    approved.and_then(|a|folder_guard(a,f.root_id.as_deref()?)).is_some_and(|guard|{
        guard.check().is_ok()&&guard.identity().ok().as_ref()==f.root_identity.as_ref()
            &&(f.path.is_empty()||guard.resolve(Path::new(&f.path),true).is_ok_and(|p|p.is_dir()))
    })
}
fn folder_view(f:&FolderReference,approved:Option<&Approved>)->Value{
    json!({"name":f.name,"purpose":f.purpose,"path":f.path,"root_id":f.root_id,"available":folder_available(f,approved)})
}
pub(super) struct PinnedRoot{pub(super) id:String,pub(super) root:PathBuf,pub(super) guard:remote_fs::Root}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    name: String,
    root: PathBuf,
    identity: String,
    #[serde(default)]
    additional_roots:Vec<AdditionalRoot>,
    #[serde(default)]
    named_folders:Vec<FolderReference>,
    enabled: bool,
    native_checks: bool,
    #[serde(default,skip_serializing_if="Option::is_none")]
    terminal_mode: Option<TerminalMode>,
    // Existing registrations were read-only for terminal commands. The
    // owner confirms the wider project-root scope once, not per directory.
    #[serde(default)]
    terminal_root_approved:bool,
    #[serde(default)]
    terminal_long_commands:bool,
    // Read legacy registry fields only; they never grant full networking
    // and disappear when the registry is saved again.
    #[serde(default,rename="terminal_isolated_network",skip_serializing)]
    _legacy_isolated_network:bool,
    #[serde(default,rename="terminal_publish_address",skip_serializing)]
    _legacy_publish_address:Option<std::net::Ipv4Addr>,
    #[serde(default,rename="terminal_internet",skip_serializing)]
    _legacy_internet:bool,
    #[serde(default,rename="terminal_lan",skip_serializing)]
    _legacy_lan:Option<std::net::SocketAddrV4>,
    #[serde(default)]
    terminal_network:bool,
    #[serde(default,skip_serializing_if="Option::is_none",deserialize_with="present_bool")]
    file_mutation:Option<bool>,
    // Legacy registry inputs only. Normalize on deserialization before any
    // entry is used or persisted; explicit old denials always win.
    #[serde(default,rename="file_write",skip_serializing_if="Option::is_none",deserialize_with="present_bool")]
    legacy_write:Option<bool>,
    #[serde(default,rename="file_delete",skip_serializing_if="Option::is_none",deserialize_with="present_bool")]
    legacy_delete:Option<bool>,
    // Existing graphs still require explicit opt-in; old registries permit it.
    #[serde(default = "parallel_default")]
    parallel_allowed: bool,
    #[serde(default)]
    orchestration_strategy: OrchestrationStrategy,
    // Empty values are intentional clears, not missing legacy settings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    node_duties: BTreeMap<String,String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    worker_nodes: BTreeSet<String>,
    #[serde(default, skip_serializing_if="BTreeSet::is_empty")]
    api_grants:BTreeSet<String>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    webui_work_grant:Option<String>,
    // Inert source preferences. Never consulted by permissions or scheduling.
    #[serde(default,skip_serializing_if="Option::is_none")]
    imported_preferences:Option<PortablePreferences>,
    // Provenance only; never used for workspace grants.
    #[serde(default,skip_serializing_if="Option::is_none")]
    import_source:Option<String>,
}

// Missing legacy settings have their historical default; an explicit null
// is malformed, not a way to silently restore write access.
fn present_bool<'de,D:serde::Deserializer<'de>>(deserializer:D)->Result<Option<bool>,D::Error>{
    bool::deserialize(deserializer).map(Some)
}
fn mutation_allowed(current:Option<bool>,write:Option<bool>,delete:Option<bool>,default:bool)->bool{
    current.unwrap_or(default)&&write.unwrap_or(true)&&delete.unwrap_or(true)
}
fn deserialize_entries<'de,D:serde::Deserializer<'de>>(deserializer:D)->Result<Vec<Entry>,D::Error>{
    let mut entries=Vec::<Entry>::deserialize(deserializer)?;
    for entry in &mut entries{
        entry.set_mutation(entry.mutation_allowed());
    }
    Ok(entries)
}
impl Entry {
    fn mutation_allowed(&self)->bool{mutation_allowed(self.file_mutation,self.legacy_write,self.legacy_delete,true)}
    fn set_mutation(&mut self,allowed:bool){
        self.file_mutation=Some(allowed);
        self.legacy_write=None;
        self.legacy_delete=None;
    }
    fn roots(&self)->impl Iterator<Item=&Path>{std::iter::once(self.root.as_path()).chain(self.additional_roots.iter().map(|r|r.root.as_path()))}
    fn permissions(&self)->Permissions {
        let terminal=if self.native_checks { self.terminal_mode.unwrap_or(TerminalMode::AskUser) } else { TerminalMode::Disabled };
        let mutate=self.mutation_allowed();
        Permissions{terminal,file_mutation:mutate,terminal_root_approved:self.terminal_root_approved,terminal_long_commands:self.terminal_long_commands,terminal_network:self.terminal_network}
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registry {
    #[serde(deserialize_with="deserialize_entries")]
    entries: Vec<Entry>,
    #[serde(default)] explicit_compute_grants: bool,
}

pub(super) struct Approved {
    pub(super) project: Project,
    pub(super) profile: WorkspaceProfile,
    pub(super) guard: remote_fs::Root,
    additional_roots:Arc<Vec<PinnedRoot>>,
    pub(super) worker_nodes: BTreeSet<String>,
}

/// Snapshot of already configured nodes at creation; never grants future
/// connections or changes an existing project's explicit choices.
#[derive(Default)]
pub(super) struct NewProjectDefaults {
    pub worker_nodes:BTreeSet<String>,
    pub api_grants:BTreeSet<String>,
    pub webui_work_grant:Option<String>,
}
impl NewProjectDefaults{
    fn apply(&self,entry:&mut Entry){
        entry.worker_nodes=self.worker_nodes.clone();
        entry.api_grants=self.api_grants.clone();
        if let Some(node)=&self.webui_work_grant{apply_webui_mode(entry,node,"work");}
    }
}
pub(super) fn default_native_checks(root:&Path)->bool{
    lyra_workspace::sandbox::backend().is_ok()&&lyra_workspace::sandbox::Policy::new(root,Vec::new()).is_ok()
}
fn parallel_default()->bool{true}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn valid_node_id(id: &str) -> bool {
    id.strip_prefix("pc:").is_some_and(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

fn valid_api_id(id:&str)->bool{id.strip_prefix("api:").is_some_and(|s|s.len()==32&&s.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)))}

fn valid_external_id(id:&str)->bool{valid_api_id(id)||super::webui_session::webui_node(id)}
fn validate_duties(id: &str, text: &str) -> io::Result<()> {
    if !(valid_node_id(id)||valid_external_id(id)) || text.len() > 8000 || text.contains('\0') {
        return Err(invalid("Invalid node identity or duties"));
    }
    Ok(())
}

fn apply_webui_mode(entry:&mut Entry,node:&str,mode:&str){
    if mode=="none"{
        entry.api_grants.remove(node);
        if entry.webui_work_grant.as_deref()==Some(node){entry.webui_work_grant=None;}
    }else{
        entry.api_grants.retain(|id|!super::webui_session::webui_node(id));
        entry.api_grants.insert(node.into());
        entry.webui_work_grant=(mode=="work").then(||node.to_owned());
    }
}

fn overlap(a: &Path, b: &Path) -> bool {
    lyra_workspace::paths_overlap(&lyra_workspace::path_key(a), &lyra_workspace::path_key(b))
}

// Resolve every requested directory against the original registry before
// changing roles. A previously approved path cannot acquire a new identity.
// Additional root IDs are path-bound: never recycle one for the old primary.
fn settings_root(entry:&Entry,path:&Path)->io::Result<(PathBuf,String,Option<AdditionalRoot>)>{
    let root=node::validate_root(path)?;
    let guard=remote_fs::Root::capture(&root)?;
    let identity=guard.identity()?;
    let key=lyra_workspace::path_key(&root);
    let primary_key=lyra_workspace::path_key(&entry.root);
    if key==primary_key{
        if entry.root!=root||entry.identity!=identity{return Err(invalid("Existing primary root changed"))}
    }else if key.starts_with(&primary_key){
        return Err(invalid("Folder is already covered by the primary project root"))
    }
    for old in &entry.additional_roots{
        let old_key=lyra_workspace::path_key(&old.root);
        if key==old_key{
            if old.root!=root||old.identity!=identity{return Err(invalid("Existing additional root changed"))}
            return Ok((root,identity,Some(old.clone())))
        }
        if key.starts_with(&old_key){
            return Err(invalid("Folder is already covered by an additional project root"))
        }
    }
    // A new ancestor is allowed only if the final requested root list
    // excludes its descendants (checked in settings_roots and Registry::validate).
    // It receives a new identity, never an old path-bound additional root ID.
    Ok((root,identity,None))
}

fn settings_roots(entry:&Entry,primary_root:Option<PathBuf>,additional_roots:Option<Vec<PathBuf>>)->io::Result<(PathBuf,String,Vec<AdditionalRoot>)>{
    if primary_root.is_some()&&additional_roots.is_none(){
        return Err(invalid("Changing primary root requires the complete additional root list"))
    }
    let (root,identity)=match primary_root{
        Some(path)=>{let (root,identity,_)=settings_root(entry,&path)?;(root,identity)},
        None=>(entry.root.clone(),entry.identity.clone()),
    };
    let roots=match additional_roots{
        None=>entry.additional_roots.clone(),
        Some(paths)=>{
            if paths.len()>MAX_ADDITIONAL_ROOTS{return Err(invalid("At most eight project roots"))}
            let mut roots=Vec::new();
            for path in paths{
                let (extra,identity,old)=settings_root(entry,&path)?;
                if overlap(&root,&extra)||roots.iter().any(|old:&AdditionalRoot|overlap(&old.root,&extra)){
                    return Err(invalid("Invalid or overlapping project roots"))
                }
                if let Some(old)=old{roots.push(old);}
                else{
                    let mut random=[0u8;16];getrandom::fill(&mut random).map_err(|e|invalid(e.to_string()))?;
                    roots.push(AdditionalRoot{id:random.iter().map(|b|format!("{b:02x}")).collect(),root:extra,identity});
                }
            }
            roots
        }
    };
    Ok((root,identity,roots))
}

fn path(data: &Path) -> PathBuf { data.join("projects/client-projects.json") }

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
        let mut all_roots:Vec<&Path>=Vec::new();
        if self.entries.len() > MAX_PROJECTS { return Err(invalid("Client project registry is full")); }
        let roots: Vec<_> = self.entries.iter().map(|entry| remote_workspaces::RemoteRoot {
            id: entry.id.clone(), name: entry.name.clone(), root: entry.root.to_string_lossy().into_owned(),
        }).collect();
        remote_workspaces::validate(&roots)?;
        for entry in &self.entries {
            validate_folders(&entry.named_folders)?;
            if entry.additional_roots.len()>MAX_ADDITIONAL_ROOTS{return Err(invalid("Too many additional project roots"))}
            let mut ids=BTreeSet::new();
            for extra in &entry.additional_roots{
                if extra.id.len()!=32||!extra.id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))||!ids.insert(&extra.id)||extra.identity.is_empty()||extra.identity.len()>256{return Err(invalid("Invalid additional root identity"))}
            }
            for root in entry.roots(){
                if !root.is_absolute()||root.to_str().is_none()||all_roots.iter().any(|old|overlap(old,root)){return Err(invalid("Invalid or overlapping project roots"))}
                all_roots.push(root);
            }
            if entry.worker_nodes.len()>8||entry.worker_nodes.iter().any(|id|!valid_node_id(id)){return Err(invalid("Invalid Compute worker grants"));}
            if entry.api_grants.iter().filter(|id|valid_api_id(id)).count()>8||entry.api_grants.iter().filter(|id|super::webui_session::webui_node(id)).count()>1||entry.api_grants.iter().any(|id|!valid_external_id(id)){return Err(invalid("Invalid external API grants"))}
            if entry.webui_work_grant.as_ref().is_some_and(|id|!super::webui_session::webui_node(id)||!entry.api_grants.contains(id)){return Err(invalid("Invalid native Work grant"))}
            if entry.node_duties.len() > MAX_DUTY_NODES { return Err(invalid("Too many saved node duties")); }
            for (id,text) in &entry.node_duties { validate_duties(id,text)?; }
            if let Some(prefs)=&entry.imported_preferences{prefs.validate()?;}
            if entry.import_source.as_ref().is_some_and(|id|id.len()!=32||!id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))){return Err(invalid("Invalid import provenance"))}
            if !entry.root.is_absolute() || entry.root.to_str().is_none() || entry.identity.is_empty()
                || entry.identity.len() > 256 {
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

    pub(super) fn forget_worker(&mut self,data:&Path,node:&str)->io::Result<()>{
        if !valid_node_id(node){return Err(invalid("Invalid Compute identity"))}
        let mut next=self.clone();
        for entry in &mut next.entries{entry.worker_nodes.remove(node);}
        next.save(data)?;*self=next;Ok(())
    }

    pub(super) fn add(&mut self, data: &Path, root: &Path, name: Option<String>, native_checks: bool) -> io::Result<()> {
        let canonical=node::validate_root(root)?;
        if self.entries.iter().any(|e|e.root==canonical&&!e.enabled){return Err(invalid("Restore the archived project in Client first"))}
        self.prepare_add(&canonical, name, native_checks)?;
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
            if !native_checks { entry.terminal_mode=None; }
            Ok(entry.id.clone())
        } else {
            if self.entries.iter().any(|entry| entry.roots().any(|old|overlap(old,&root))) {
                return Err(invalid("Choose a non-overlapping dedicated project directory"));
            }
            let mut random = [0u8; 16];
            getrandom::fill(&mut random).map_err(|error| invalid(error.to_string()))?;
            let id = random.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
            let name = name.unwrap_or_else(|| root.file_name().unwrap_or_default().to_string_lossy().into_owned());
            self.entries.push(Entry { id: id.clone(), name, root, identity, additional_roots:Vec::new(), named_folders:Vec::new(), enabled: true, native_checks, terminal_mode:None, terminal_root_approved:true, terminal_long_commands:false, _legacy_isolated_network:false, _legacy_publish_address:None, _legacy_internet:false, _legacy_lan:None, terminal_network:false, file_mutation:Some(true),legacy_write:None,legacy_delete:None, parallel_allowed:true, orchestration_strategy:OrchestrationStrategy::default(), node_duties: BTreeMap::new(),worker_nodes:BTreeSet::new(),api_grants:BTreeSet::new(),webui_work_grant:None,imported_preferences:None,import_source:None });
            Ok(id)
        }
    }

    pub(super) fn archive(&mut self, data: &Path, id: &str) -> io::Result<()> {
        let entry = self.entries.iter_mut().find(|entry| entry.id == id)
            .ok_or_else(|| invalid("Unknown client project ID"))?;
        // Archive keeps configuration and identity but removes active access.
        entry.enabled = false;
        self.save(data)
    }

    pub(super) fn view(&self) -> serde_json::Value {
        serde_json::Value::Array(self.entries.iter().map(|entry| serde_json::json!({
            "id": entry.id, "name": entry.name, "root": entry.root,
            "imported_preferences":entry.imported_preferences,
            "additional_roots":entry.additional_roots.iter().map(|r|json!({"id":r.id,"root":r.root})).collect::<Vec<_>>(),
            "enabled": entry.enabled, "archived": !entry.enabled, "native_checks": entry.native_checks, "terminal_mode":entry.permissions().terminal,"terminal_root_approved":entry.terminal_root_approved,"terminal_long_commands":entry.terminal_long_commands,"terminal_network":entry.terminal_network,"file_mutation":entry.permissions().file_mutation, "parallel_allowed":entry.parallel_allowed, "orchestration_strategy":entry.orchestration_strategy, "node_duties": entry.node_duties,"worker_nodes":entry.worker_nodes,"api_grants":entry.api_grants,"webui_work_grant":entry.webui_work_grant,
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
        let mut additional_roots=Vec::new();
        for extra in &entry.additional_roots{
            if node::validate_root(&extra.root)?!=extra.root{return Err(invalid("Additional project root path changed"))}
            let guard=remote_fs::Root::capture(&extra.root)?;
            if guard.identity()?!=extra.identity{return Err(invalid("Additional project root was replaced"))}
            if entry.native_checks{lyra_workspace::sandbox::Policy::new(&extra.root,Vec::new())?;}
            additional_roots.push(PinnedRoot{id:extra.id.clone(),root:extra.root.clone(),guard});
        }
        Ok(Approved {
            project: Project {
                id: entry.id.clone(), name: entry.name.clone(),
                root: root.to_str().ok_or_else(|| invalid("Workspace path is not UTF-8"))?.to_owned(),
            },
            profile: WorkspaceProfile { root, permissions:entry.permissions() },
            guard,additional_roots:Arc::new(additional_roots),
            worker_nodes:entry.worker_nodes.clone(),
        })
    }
}

/// A portable review template, not an authority. The old addresses and
/// node identities are advisory; the owner must use the normal grant and
/// sandbox settings controls on the destination Client.
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PortablePreferences {
    terminal_mode:TerminalMode,
    #[serde(default,skip_serializing_if="Option::is_none",deserialize_with="present_bool")]
    file_mutation:Option<bool>,
    #[serde(default,rename="file_write",skip_serializing_if="Option::is_none",deserialize_with="present_bool")]
    legacy_write:Option<bool>,
    #[serde(default,rename="file_delete",skip_serializing_if="Option::is_none",deserialize_with="present_bool")]
    legacy_delete:Option<bool>,
    terminal_long_commands:bool,
    terminal_isolated_network:bool,
    terminal_publish_address:Option<std::net::Ipv4Addr>,
    terminal_internet:bool,
    #[serde(default)]
    terminal_network:bool,
    terminal_lan:Option<std::net::SocketAddrV4>,
    nodes:Vec<PortableNodePreference>,
}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct PortableNodePreference {
    source_id:String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    name:Option<String>,
    duties:String,
    granted:bool,
    webui_work:bool,
}
impl PortablePreferences {
    fn from_entry(entry:&Entry)->Self{
        let permissions=entry.permissions();
        let ids:BTreeSet<_>=entry.node_duties.keys().chain(entry.worker_nodes.iter()).chain(entry.api_grants.iter()).collect();
        Self{
            terminal_mode:permissions.terminal,file_mutation:Some(permissions.file_mutation),legacy_write:None,legacy_delete:None,
            terminal_long_commands:permissions.terminal_long_commands,terminal_isolated_network:false,
            terminal_publish_address:None,terminal_internet:false,terminal_network:permissions.terminal_network,terminal_lan:None,
            nodes:ids.into_iter().map(|id|PortableNodePreference{
                source_id:id.clone(),name:None,duties:entry.node_duties.get(id).cloned().unwrap_or_default(),
                granted:entry.worker_nodes.contains(id)||entry.api_grants.contains(id),
                webui_work:entry.webui_work_grant.as_ref()==Some(id),
            }).collect(),
        }
    }
    fn validate(&self)->io::Result<()>{
        // Source records can contain old node IDs (including removed nodes).
        // Keep a finite bound while allowing disjoint grants and duties.
        let mut ids=BTreeSet::new();
        // Former network addresses are inert import metadata, never grants.
        if self.nodes.len()>MAX_DUTY_NODES*2
            || self.file_mutation.is_none()&&(self.legacy_write.is_none()||self.legacy_delete.is_none())
            || self.legacy_delete==Some(true)&&self.legacy_write==Some(false){
            return Err(invalid("Invalid portable project preferences"))
        }
        for node in &self.nodes{
            validate_duties(&node.source_id,&node.duties)?;
            if !ids.insert(&node.source_id)||node.webui_work&&(!node.granted||!super::webui_session::webui_node(&node.source_id))||
                node.name.as_ref().is_some_and(|n|n.is_empty()||n.len()>512||n.chars().any(char::is_control)){
                return Err(invalid("Invalid portable node preferences"))
            }
        }
        Ok(())
    }
}

/// Source paths are display hints only; they are never granted on import.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PortableProject {
    pub(super) id: String,
    name: String,
    root: String,
    additional_roots: Vec<String>,
    #[serde(default,skip_serializing_if="Vec::is_empty")]
    named_folders:Vec<PortableFolder>,
    archived: bool,
    parallel_allowed: bool,
    orchestration_strategy: OrchestrationStrategy,
    #[serde(default,skip_serializing_if="Option::is_none")]
    preferences:Option<PortablePreferences>,
}
impl PortableProject{
    pub(super) fn annotate_nodes(&mut self,labels:&BTreeMap<String,String>){
        if let Some(prefs)=&mut self.preferences{
            for node in &mut prefs.nodes{
                if node.name.is_none(){node.name=labels.get(&node.source_id).filter(|n|!n.is_empty()&&n.len()<=512&&!n.chars().any(char::is_control)).cloned();}
            }
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProjectImport {
    pub(super) project: PortableProject,
    roots: Vec<PathBuf>,
    #[serde(default)]
    root_indices:Option<Vec<usize>>,
    #[serde(default="keep_imported_preferences")]
    keep_preferences:bool,
}
fn keep_imported_preferences()->bool{true}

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
        entry.guard.check()?;
        for extra in entry.additional_roots.iter(){extra.guard.check()?;}
        Ok(())
    }

    // Capture policy and its revocation generation under the same registry
    // lock as owner grant changes; no new epoch can see the old grant with
    // the newly rotated generation.
    pub(super) fn epoch(&self)->io::Result<(Option<super::node_access::Admission>,watch::Receiver<Arc<Vec<Approved>>>)>{
        let _local=self.local.lock().expect("local projects");
        Ok((super::node_access::Admission::capture_optional()?,self.updates.subscribe()))
    }

    pub(super) fn compute_work_access(&self,project:&str,node:&str)->io::Result<(super::node_access::Admission,PathBuf,remote_fs::Root,Permissions)>{
        let local=self.local.lock().expect("local projects");
        if !valid_node_id(node)||!local.registry.entries.iter().any(|e|e.id==project&&e.enabled&&e.worker_nodes.contains(node)){
            return Err(invalid("Compute is not authorized for this project"))
        }
        let admission=super::node_access::Admission::capture_optional()?.ok_or_else(||invalid("Workspace access is disabled"))?;
        let approved=self.updates.borrow();
        let entry=approved.iter().find(|p|p.project.id==project).ok_or_else(||invalid("Project not approved"))?;
        let root=entry.profile.root.clone();
        let guard=entry.guard.duplicate(&root)?;
        admission.check()?;
        Ok((admission,root,guard,entry.profile.permissions))
    }

    /// Local owner export does not require granting a model or external API.
    /// It does require the same current file-mutation permission and pinned root.
    /// Local artifact-only terminal stages require the existing project
    /// terminal grant, not an inference node assignment or project write grant.
    pub(super) fn pipeline_terminal_access(&self,project:&str)->io::Result<(super::node_access::Admission,Permissions)>{
        let local=self.local.lock().expect("local projects");
        if !local.registry.entries.iter().any(|e|e.id==project&&e.enabled){return Err(invalid("Project not enabled"));}
        let admission=super::node_access::Admission::capture_optional()?.ok_or_else(||invalid("Workspace access is disabled"))?;
        let approved=self.updates.borrow();
        let entry=approved.iter().find(|p|p.project.id==project).ok_or_else(||invalid("Project not approved"))?;
        entry.guard.check()?;
        admission.check()?;
        Ok((admission,entry.profile.permissions))
    }
    pub(super) fn export_access(&self,project:&str,root_id:&str)->io::Result<(super::node_access::Admission,remote_fs::Root)>{
        let _local=self.local.lock().expect("local projects");
        let admission=super::node_access::Admission::capture_optional()?.ok_or_else(||invalid("Workspace access is disabled"))?;
        let approved=self.updates.borrow();
        let entry=approved.iter().find(|p|p.project.id==project).ok_or_else(||invalid("Project not approved"))?;
        if !entry.profile.permissions.file_mutation{return Err(invalid("Project file mutation is disabled"));}
        let guard=if root_id=="primary"{entry.guard.duplicate(&entry.profile.root)?}else{
            let extra=entry.additional_roots.iter().find(|r|r.id==root_id).ok_or_else(||invalid("Unknown approved export root"))?;
            extra.guard.duplicate(&extra.root)?
        };
        admission.check()?;Ok((admission,guard))
    }

    /// Capture additional roots under the same epoch as the provider grant.
    pub(super) fn additional_roots(&self,project:&str,admission:&super::node_access::Admission)->io::Result<Arc<Vec<PinnedRoot>>>{
        let _local=self.local.lock().expect("local projects");
        admission.check()?;
        let approved=self.updates.borrow();
        let entry=approved.iter().find(|p|p.project.id==project).ok_or_else(||invalid("Project not approved"))?;
        for extra in entry.additional_roots.iter(){extra.guard.check()?;}
        admission.check()?;
        Ok(entry.additional_roots.clone())
    }
    /// Read file permissions under the same registry lock as owner changes.
    pub(super) fn permissions_for(&self,project:&str,admission:&super::node_access::Admission)->io::Result<Permissions>{
        let _local=self.local.lock().expect("local projects");
        admission.check()?;
        let approved=self.updates.borrow();
        let entry=approved.iter().find(|p|p.project.id==project).ok_or_else(||invalid("Project not approved"))?;
        admission.check()?;Ok(entry.profile.permissions)
    }

    /// API data egress is a distinct owner grant, never inherited from a PC
    /// pairing. Capture it and the revocation epoch under the registry lock.
    pub(super) fn api_access(&self,project:&str,api:&str)->io::Result<(super::node_access::Admission,PathBuf,remote_fs::Root)>{
        self.external_access(project,api,false)
    }
    pub(super) fn webui_work_access(&self,project:&str,node:&str)->io::Result<(super::node_access::Admission,PathBuf,remote_fs::Root)>{
        self.external_access(project,node,true)
    }
    fn external_access(&self,project:&str,api:&str,webui:bool)->io::Result<(super::node_access::Admission,PathBuf,remote_fs::Root)>{
        let local=self.local.lock().expect("local projects");
        let kind=if webui{super::webui_session::webui_node(api)}else{valid_api_id(api)};
        if !kind||!local.registry.entries.iter().any(|e|e.id==project&&e.enabled&&e.api_grants.contains(api)&&(!webui||e.webui_work_grant.as_deref()==Some(api))){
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

    /// Text-only external authorization; never issue a filesystem capability.
    pub(super) fn webui_access(&self,project:&str,node:&str)->io::Result<super::node_access::Admission>{
        let local=self.local.lock().expect("local projects");
        if !super::webui_session::webui_node(node)||!local.registry.entries.iter().any(|e|e.id==project&&e.enabled&&e.api_grants.contains(node)){
            return Err(invalid("Open WebUI session is not authorized for this project"))
        }
        let admission=super::node_access::Admission::capture_optional()?.ok_or_else(||invalid("Workspace access is disabled"))?;
        self.check_approved(project)?;
        admission.check()?;Ok(admission)
    }
    pub(super) fn set_api_grant(&self,project:Option<&str>,api:&str,enabled:bool)->io::Result<()>{
        if !valid_external_id(api)||enabled&&project.is_none(){return Err(invalid("Invalid external API grant"))}
        let mut local=self.local.lock().expect("local projects");
        let mut next=local.registry.clone();
        if let Some(id)=project{
            let entry=next.entries.iter_mut().find(|p|p.id==id&&p.enabled).ok_or_else(||invalid("Unknown or disabled project"))?;
            if enabled{
                self.check_approved(id)?;
                // At most one native session grant per project. A fresh
                // sign-in never inherits authorization from an old session.
                if super::webui_session::webui_node(api){entry.api_grants.retain(|id|!super::webui_session::webui_node(id));}
                entry.api_grants.insert(api.into());
            }
            else{entry.api_grants.remove(api);}
        }else{for entry in &mut next.entries{entry.api_grants.remove(api);}}
        for entry in &mut next.entries{
            if entry.webui_work_grant.as_ref().is_some_and(|id|!entry.api_grants.contains(id)){entry.webui_work_grant=None;}
        }
        if next.entries.iter().zip(&local.registry.entries).all(|(a,b)|a.api_grants==b.api_grants&&a.webui_work_grant==b.webui_work_grant){return Ok(())}
        // Rotate before persisting, so previously captured sessions cannot
        // resume after revoke/regrant. No new Compute permissions are added.
        super::node_access::change_policy(||next.save(&self.data))?;
        local.registry=next;
        Ok(())
    }

    pub(super) fn set_webui_mode(&self,project:&str,node:&str,mode:&str)->io::Result<()>{
        if !super::webui_session::webui_node(node)||!matches!(mode,"none"|"chat"|"work"){return Err(invalid("Invalid WebUI project mode"))}
        let mut local=self.local.lock().expect("local projects");
        let mut next=local.registry.clone();
        let entry=next.entries.iter_mut().find(|e|e.id==project&&e.enabled).ok_or_else(||invalid("Unknown or disabled project"))?;
        if mode!="none"{self.check_approved(project)?;}
        apply_webui_mode(entry,node,mode);
        if next.entries.iter().zip(&local.registry.entries).all(|(a,b)|a.api_grants==b.api_grants&&a.webui_work_grant==b.webui_work_grant){return Ok(())}
        super::node_access::change_policy(||next.save(&self.data))?;
        local.registry=next;Ok(())
    }

    pub(super) fn set_webui_work_grant(&self,project:&str,node:&str,enabled:bool)->io::Result<()>{
        if !super::webui_session::webui_node(node){return Err(invalid("Invalid native session identity"))}
        let mut local=self.local.lock().expect("local projects");
        let mut next=local.registry.clone();
        let entry=next.entries.iter_mut().find(|e|e.id==project&&e.enabled).ok_or_else(||invalid("Unknown or disabled project"))?;
        if enabled{
            if !entry.api_grants.contains(node){return Err(invalid("Authorize Chat for this session first"))}
            self.check_approved(project)?;
            if entry.webui_work_grant.as_deref()==Some(node){return Ok(())}
            entry.webui_work_grant=Some(node.into());
        }else if entry.webui_work_grant.as_deref()==Some(node){entry.webui_work_grant=None;}else{return Ok(())}
        super::node_access::change_policy(||next.save(&self.data))?;
        local.registry=next;Ok(())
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
                Ok(guard)=>approved.push(Approved{project:old.project.clone(),profile:old.profile.clone(),guard,additional_roots:old.additional_roots.clone(),worker_nodes:entry.worker_nodes.clone()}),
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
        let approved=self.updates.borrow();
        if let Some(rows) = projects.as_array_mut() {
            for row in rows {
                if let Some(entry)=local.registry.entries.iter().find(|e|row["id"]==e.id){
                    let pinned=approved.iter().find(|p|p.project.id==entry.id);
                    row["named_folders"]=json!(entry.named_folders.iter().map(|f|folder_view(f,pinned)).collect::<Vec<_>>());
                }
                if let Some(issue) = row["id"].as_str().and_then(|id| local.unavailable.get(id)) {
                    row["issue"] = json!(issue);
                }
            }
        }
        (projects, json!(pending))
    }

    /// Metadata only: never changes the set of approved workspace roots.
    pub(super) fn set_named_folders(&self,id:&str,mut folders:Vec<FolderReference>)->io::Result<()>{
        validate_folders(&folders)?;
        let mut local=self.local.lock().expect("local projects");
        let mut next=local.registry.clone();
        if !next.entries.iter().any(|e|e.id==id&&e.enabled){return Err(invalid("Unknown or disabled project"));}
        let approved=self.updates.borrow();
        let pinned=approved.iter().find(|p|p.project.id==id).ok_or_else(||invalid("Project not approved"))?;
        for f in &mut folders{
            f.name=f.name.trim().into();f.purpose=f.purpose.trim().into();
            // The browser cannot supply a trusted identity. Re-capture only
            // the selected existing approved root, never an arbitrary path.
            f.root_identity=None;
            if let Some(root_id)=&f.root_id{
                let guard=folder_guard(pinned,root_id).ok_or_else(||invalid("Select a current approved root"))?;
                guard.check()?;
                if !f.path.is_empty()&&!guard.resolve(Path::new(&f.path),true)?.is_dir(){return Err(invalid("Named folder must already exist"));}
                f.root_identity=Some(guard.identity()?);
            }
        }
        next.entries.iter_mut().find(|e|e.id==id).expect("existing entry").named_folders=folders;
        drop(approved);
        next.save(&self.data)?;local.registry=next;Ok(())
    }
    pub(super) fn named_folder_context(&self,id:&str)->Value{
        let local=self.local.lock().expect("local projects");
        let approved=self.updates.borrow();
        let pinned=approved.iter().find(|p|p.project.id==id);
        json!(local.registry.entries.iter().find(|e|e.id==id&&e.enabled).into_iter().flat_map(|e|&e.named_folders)
            .filter(|f|folder_available(f,pinned)).map(|f|json!({"name":f.name,"purpose":f.purpose,"root_id":f.root_id,"path":f.path})).collect::<Vec<_>>())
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

    // A planning preference only: do not invalidate grants or rewrite queued work.
    pub(super) fn set_orchestration_strategy(&self,id:&str,strategy:OrchestrationStrategy)->io::Result<()>{
        let mut local=self.local.lock().expect("local projects");
        let mut next=local.registry.clone();
        let entry=next.entries.iter_mut().find(|e|e.id==id&&e.enabled).ok_or_else(||invalid("Unknown or disabled local project"))?;
        if entry.orchestration_strategy==strategy{return Ok(())}
        entry.orchestration_strategy=strategy;
        next.save(&self.data)?;
        local.registry=next;
        Ok(())
    }

    pub(super) fn set_settings(&self,id:&str,name:&str,native_checks:bool,terminal_mode:Option<TerminalMode>,file_mutation:Option<bool>,confirm_terminal_root:bool,terminal_long_commands:Option<bool>,terminal_network:Option<bool>,additional_roots:Option<Vec<PathBuf>>,primary_root:Option<PathBuf>)->io::Result<()>{
        let name=name.trim();
        if name.is_empty()||name.chars().count()>120||name.chars().any(char::is_control){return Err(invalid("Invalid project name"))}
        let mut local=self.local.lock().expect("local projects");
        let mut next=local.registry.clone();
        let entry=next.entries.iter_mut().find(|e|e.id==id&&e.enabled).ok_or_else(||invalid("Unknown or disabled project"))?;
        let previous=entry.permissions();
        let mode=terminal_mode.unwrap_or(if native_checks { if entry.native_checks { previous.terminal } else { TerminalMode::AskUser } } else { TerminalMode::Disabled });
        if native_checks!=mode.available(){return Err(invalid("Requested terminal mode is not available"))}
        let write=file_mutation.unwrap_or(entry.mutation_allowed());
        let root_approved=entry.terminal_root_approved||confirm_terminal_root&&native_checks&&write;
        let long_commands=terminal_long_commands.unwrap_or(entry.terminal_long_commands);
        let internet=terminal_network.unwrap_or(entry.terminal_network);
        if internet&&!entry.terminal_network&&!lyra_workspace::sandbox::host_network_available(){
            return Err(invalid("Full native network access unavailable on this device"))
        }
        let (root,identity,roots)=settings_roots(entry,primary_root,additional_roots)?;
        if entry.name==name&&root==entry.root&&roots==entry.additional_roots&&previous==(Permissions{terminal:mode,file_mutation:write,terminal_root_approved:root_approved,terminal_long_commands:long_commands,terminal_network:internet}){return Ok(())}
        self.check_approved(id)?;
        entry.root=root;entry.identity=identity;
        entry.name=name.into();entry.native_checks=native_checks;entry.terminal_mode=Some(mode);entry.terminal_root_approved=root_approved;entry.terminal_long_commands=long_commands;entry.terminal_network=internet;entry.additional_roots=roots;entry.set_mutation(write);
        let project=Registry::approve(entry)?;
        next.validate()?;
        // Compare retained directories by path against their original pins,
        // including both directions of a primary/additional role change.
        let current=self.updates.borrow();
        let old=current.iter().find(|p|p.project.id==id).ok_or_else(||invalid("Project not approved"))?;
        for (path,guard) in std::iter::once((&old.profile.root,&old.guard)).chain(old.additional_roots.iter().map(|r|(&r.root,&r.guard))){
            guard.check()?;
            let retained=if *path==project.profile.root{Some(&project.guard)}else{project.additional_roots.iter().find(|r|r.root==*path).map(|r|&r.guard)};
            if let Some(new)=retained{
                if guard.identity()?!=new.identity()?{return Err(invalid("Approved root changed"))}
            }
        }
        drop(current);
        let mut approved=self.surviving(id)?;
        approved.push(project);
        super::node_access::change_policy(||next.save(&self.data))?;
        local.registry=next;
        self.updates.send_replace(Arc::new(approved));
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
        if duties.is_empty(){entry.node_duties.remove(node_id);}else{entry.node_duties.insert(node_id.into(), duties.into());}
        next.save(&self.data)?;
        local.registry = next;
        Ok(duties.into())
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

    fn registered(id:String)->Value{
        json!({"status":"registered","client_project_id":id,"message":"Approved on Client. Check the project's saved node grants in list_execution_nodes."})
    }

    /// Called only by the authenticated local MCP adapter, never by the
    /// compute peer. A missing, explicitly requested directory can be created
    /// exclusively and registered without a separate confirmation.
    pub(super) fn request(&self, root: &Path, name: Option<String>, create: bool, defaults:&NewProjectDefaults) -> io::Result<Value> {
        if create {
            match fs::symlink_metadata(root) {
                Err(error) if error.kind() == io::ErrorKind::NotFound =>
                    return self.create_project(root, name, defaults),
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
                return Ok(json!({"status":"unavailable","client_project_id":id,
                    "message":"The owner must restore this registered directory and explicitly enable it in Lyra Client."}));
            }
            if let Some(approved) = self.updates.borrow().iter().find(|entry| entry.project.id == id) {
                approved.guard.check()?;
            }
            return Ok(Self::registered(id));
        }
        if local.registry.entries.iter().any(|e|e.root==root&&!e.enabled){return Err(invalid("Project is archived; restore it in Client first"))}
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

    fn create_project(&self, root: &Path, name: Option<String>, defaults:&NewProjectDefaults) -> io::Result<Value> {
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
        if local.registry.entries.iter().any(|entry| entry.roots().any(|old|overlap(old,&target))) {
            return Err(invalid("Choose a non-overlapping dedicated project directory"));
        }
        let parent = remote_fs::Root::capture(&parent)?;
        let guard = parent.create_child_exclusive(child)?;
        let id = self.register(&mut local, &target, name, default_native_checks(&target), &guard, defaults)?;
        // A newly registered project never has a compute-side numeric ID yet.
        Ok(Self::registered(id))
    }

    /// Preserve pinned identities for all surviving entries. Do not
    /// recapture unrelated roots during an owner action or silently grant
    /// previously unavailable projects.
    fn surviving(&self, excluding: &str) -> io::Result<Vec<Approved>> {
        self.updates.borrow().iter().filter(|entry| entry.project.id != excluding).map(|entry| {
            Ok(Approved { project: entry.project.clone(), profile: entry.profile.clone(),
                guard: entry.guard.duplicate(&entry.profile.root)?,additional_roots:entry.additional_roots.clone(),worker_nodes:entry.worker_nodes.clone() })
        }).collect()
    }

    fn register(&self, local: &mut Local, root: &Path, name: Option<String>, native_checks: bool, guard: &remote_fs::Root, defaults:&NewProjectDefaults) -> io::Result<String> {
        let identity = guard.identity()?;
        if let Some(id) = Self::existing(local, root, &identity)? {
            if !local.unavailable.contains_key(&id) { return Ok(id); }
        }
        let mut next = local.registry.clone();
        let name = next.entries.iter().find(|entry| entry.root == root).map(|entry| entry.name.clone()).or(name);
        let new_project=!next.entries.iter().any(|entry|entry.root==root);
        let id = next.prepare_add(root, name, native_checks)?;
        if new_project{defaults.apply(next.entries.iter_mut().find(|entry|entry.id==id).expect("new project"));}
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

    pub(super) fn export_portable(&self, ids: &[String]) -> io::Result<Vec<PortableProject>> {
        let local = self.local.lock().expect("local projects");
        let selected: BTreeSet<_> = ids.iter().collect();
        if selected.len()!=ids.len() || ids.len()>MAX_PROJECTS { return Err(invalid("Invalid project selection")); }
        let mut result = Vec::new();
        for entry in &local.registry.entries {
            if !selected.contains(&entry.id) { continue; }
            let preferences=entry.imported_preferences.clone().unwrap_or_else(||PortablePreferences::from_entry(entry));
            preferences.validate()?;
            result.push(PortableProject {
                id:entry.id.clone(), name:entry.name.clone(), root:entry.root.to_string_lossy().into_owned(),
                additional_roots:entry.additional_roots.iter().map(|r|r.root.to_string_lossy().into_owned()).collect(),
                named_folders:entry.named_folders.iter().map(|f|{
                    let root_index=match f.root_id.as_deref(){
                        Some("primary") if f.root_identity.as_ref()==Some(&entry.identity)=>Some(0),
                        Some(id)=>entry.additional_roots.iter().position(|r|r.id==id&&f.root_identity.as_ref()==Some(&r.identity)).map(|i|i+1),
                        None=>None,
                    };
                    PortableFolder{name:f.name.clone(),purpose:f.purpose.clone(),path:f.path.clone(),root_index}
                }).collect(),
                archived:!entry.enabled, parallel_allowed:entry.parallel_allowed, orchestration_strategy:entry.orchestration_strategy,
                preferences:Some(preferences),
            });
        }
        if result.len()!=ids.len() { return Err(invalid("Unknown selected project")); }
        Ok(result)
    }

    /// Publish all selected registrations in one registry write. No old node
    /// grants, file identities, terminal authority or active work is copied.
    pub(super) fn import_portable(&self, imports: Vec<ProjectImport>) -> io::Result<Vec<String>> {
        if imports.len()>MAX_PROJECTS { return Err(invalid("Too many projects")); }
        let mut local = self.local.lock().expect("local projects");
        let mut next = local.registry.clone();
        let mut approved = self.surviving("")?;
        let mut ids = Vec::new();
        let mut source_ids = BTreeSet::new();
        for input in imports {
            let project = input.project;
            if let Some(prefs)=&project.preferences{prefs.validate()?;}
            if project.id.len()!=32 || !project.id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)) || !source_ids.insert(project.id.clone()) || input.roots.is_empty() || project.additional_roots.len()>MAX_ADDITIONAL_ROOTS || input.roots.len()>project.additional_roots.len()+1 {
                return Err(invalid("Invalid imported project selection or roots"));
            }
            let indices=input.root_indices.unwrap_or_else(||if input.roots.len()==project.additional_roots.len()+1{(0..input.roots.len()).collect()}else{vec![0]});
            // Legacy compact imports can omit intermediate roots. Only map
            // additional folder references if explicit source indices exist.
            if indices.first()!=Some(&0)||indices.len()>input.roots.len()||indices.iter().any(|i|*i>project.additional_roots.len())||indices.windows(2).any(|p|p[0]>=p[1])||
                (indices.len()!=input.roots.len()&&indices!=[0]){
                return Err(invalid("Invalid imported root mapping"));
            }
            if project.named_folders.len()>MAX_NAMED_FOLDERS{return Err(invalid("Too many imported named folders"));}
            let name = project.name.trim();
            if name.is_empty() || name.chars().count()>120 || name.chars().any(char::is_control) { return Err(invalid("Invalid imported project name")); }
            let root = node::validate_root(&input.roots[0])?;
            if next.entries.iter().any(|e|e.roots().any(|old|overlap(old,&root))) {
                return Err(invalid("Imported folder overlaps an existing project"));
            }
            let id = next.prepare_add(&root, Some(name.to_owned()), false)?;
            let entry = next.entries.iter_mut().find(|e|e.id==id).expect("prepared project");
            entry.enabled = !project.archived;
            entry.parallel_allowed = project.parallel_allowed;
            entry.orchestration_strategy = project.orchestration_strategy;
            entry.set_mutation(false);
            entry.terminal_root_approved = false;
            entry.import_source=Some(project.id);
            if input.keep_preferences{entry.imported_preferences=project.preferences;}
            for path in input.roots.iter().skip(1) {
                let root = node::validate_root(path)?;
                let guard = remote_fs::Root::capture(&root)?;
                let mut random=[0u8;16];getrandom::fill(&mut random).map_err(|e|invalid(e.to_string()))?;
                entry.additional_roots.push(AdditionalRoot{id:random.iter().map(|b|format!("{b:02x}")).collect(),root,identity:guard.identity()?});
            }
            let pinned = Registry::approve(entry)?;
            for folder in project.named_folders{
                validate_folder_text(&folder.name,&folder.purpose,&folder.path)?;
                let target=folder.root_index.and_then(|i|indices.iter().position(|old|*old==i));
                let root_id=target.and_then(|i|if i==0{Some("primary".to_owned())}else{entry.additional_roots.get(i-1).map(|r|r.id.clone())});
                let mut reference=FolderReference{name:folder.name,purpose:folder.purpose,path:folder.path,root_id:None,root_identity:None};
                if let Some(id)=root_id{
                    if let Some(guard)=folder_guard(&pinned,&id){
                        if reference.path.is_empty()||guard.resolve(Path::new(&reference.path),true).is_ok_and(|p|p.is_dir()){
                            reference.root_id=Some(id);reference.root_identity=Some(guard.identity()?);
                        }
                    }
                }
                entry.named_folders.push(reference);
            }
            validate_folders(&entry.named_folders)?;
            if entry.enabled { approved.push(pinned); }
            ids.push(id);
        }
        next.save(&self.data)?;
        local.registry = next;
        self.updates.send_replace(Arc::new(approved));
        Ok(ids)
    }

    /// Owner-only restore into an already registered imported project. This
    /// never grants access or recaptures its filesystem identities.
    pub(super) fn check_import_source(&self,target:&str,source:&str)->io::Result<()>{
        let local=self.local.lock().expect("local projects");
        let entry=local.registry.entries.iter().find(|e|e.id==target&&e.import_source.as_deref()==Some(source)).ok_or_else(||invalid("Destination is not a matching imported project"))?;
        Registry::approve(entry)?;
        Ok(())
    }

    pub(super) fn dismiss_imported_preferences(&self,id:&str)->io::Result<()>{
        let mut local=self.local.lock().expect("local projects");
        let mut next=local.registry.clone();
        let entry=next.entries.iter_mut().find(|e|e.id==id).ok_or_else(||invalid("Unknown local project"))?;
        entry.imported_preferences=None;
        next.save(&self.data)?;local.registry=next;Ok(())
    }

    /// Direct local owner action, independent of the MCP credential.
    pub(super) fn add(&self, root: &Path, name: Option<String>, native_checks: bool, defaults:&NewProjectDefaults) -> io::Result<String> {
        let root = node::validate_root(root)?;
        let guard = remote_fs::Root::capture(&root)?;
        let mut local = self.local.lock().expect("local projects");
        if local.registry.entries.iter().any(|e|e.root==root&&!e.enabled){return Err(invalid("Restore the archived project in Client first"))}
        let id = self.register(&mut local, &root, name, native_checks, &guard, defaults)?;
        local.pending.retain(|request| request.root != root);
        Ok(id)
    }

    pub(super) fn decide(&self, id: &str, allow: bool, defaults:&NewProjectDefaults) -> io::Result<()> {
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
        self.register(&mut local, &request.root, request.name, default_native_checks(&request.root), &request.guard, defaults)?;
        Ok(())
    }

    pub(super) fn restore_archived(&self,id:&str)->io::Result<()>{
        let mut local=self.local.lock().expect("local projects");
        let entry=local.registry.entries.iter().find(|e|e.id==id&&!e.enabled).ok_or_else(||invalid("Project is not archived"))?.clone();
        let guard=remote_fs::Root::capture(&entry.root)?;
        self.register(&mut local,&entry.root,Some(entry.name),entry.native_checks,&guard,&NewProjectDefaults::default())?;
        Ok(())
    }
    pub(super) fn delete_archived(&self,id:&str)->io::Result<()>{
        let mut local=self.local.lock().expect("local projects");
        let mut next=local.registry.clone();
        let index=next.entries.iter().position(|e|e.id==id&&!e.enabled).ok_or_else(||invalid("Only archived projects may be deleted"))?;
        let root=next.entries.remove(index).root;
        next.save(&self.data)?;
        local.registry=next;local.unavailable.remove(id);local.pending.retain(|p|p.root!=root);
        Ok(())
    }
    pub(super) fn archive(&self, id: &str) -> io::Result<()> {
        let mut local = self.local.lock().expect("local projects");
        let mut next = local.registry.clone();
        let entry = next.entries.iter_mut().find(|entry| entry.id == id)
            .ok_or_else(|| invalid("Unknown client project ID"))?;
        entry.enabled = false;
        let root = entry.root.clone();
        // Revocation must succeed even if some OTHER approved root has
        // disappeared. Exclude all now-invalid roots, never recapture.
        let mut approved = Vec::new();
        let mut unavailable = local.unavailable.clone();
        for old in self.updates.borrow().iter().filter(|old| old.project.id != id) {
            match old.guard.duplicate(&old.profile.root) {
                Ok(guard) => approved.push(Approved { project: old.project.clone(), profile: old.profile.clone(), guard,additional_roots:old.additional_roots.clone(),worker_nodes:old.worker_nodes.clone() }),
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
    fn portable_project_remaps_selected_roots_without_old_authority(){
        let base=tempfile::tempdir().unwrap();
        let data=base.path().join("data");
        fs::create_dir_all(data.join("projects")).unwrap();
        let primary=base.path().join("new-primary");
        let extra=base.path().join("new-extra");
        fs::create_dir(&primary).unwrap();
        fs::create_dir(&extra).unwrap();
        let live=Live::open(data).unwrap();
        fs::create_dir(extra.join("refs")).unwrap();
        let source=PortableProject{id:"a".repeat(32),name:"Game".into(),root:"C:/old/game".into(),additional_roots:vec!["C:/old/assets".into()],named_folders:vec![
            PortableFolder{name:"References".into(),purpose:"Art style".into(),path:"refs".into(),root_index:Some(1)},
            PortableFolder{name:"Missing".into(),purpose:"Audio".into(),path:"missing".into(),root_index:Some(0)}
        ],archived:false,parallel_allowed:false,orchestration_strategy:OrchestrationStrategy::Speed,preferences:None};
        let result=live.import_portable(vec![ProjectImport{project:source.clone(),roots:vec![primary.clone(),extra.clone()],root_indices:None,keep_preferences:true}]).unwrap();
        assert_eq!(result.len(),1);
        assert_ne!(result[0],source.id);
        assert!(live.check_import_source(&result[0],&source.id).is_ok());
        assert!(live.check_import_source(&result[0],&"f".repeat(32)).is_err());
        let local=live.local.lock().unwrap();
        let e=&local.registry.entries[0];
        assert_eq!(e.root,primary.canonicalize().unwrap());
        assert_eq!(e.additional_roots[0].root,extra.canonicalize().unwrap());
        assert_eq!(e.named_folders[0].root_id.as_deref(),Some(e.additional_roots[0].id.as_str()));
        assert!(e.named_folders[1].root_id.is_none());
        assert!(validate_folder_text("Escape","Test","../outside").is_err());
        assert!(validate_folder_text("Escape","Test","C:/outside").is_err());
        assert!(!e.mutation_allowed()&&!e.native_checks&&!e.terminal_root_approved);
        assert!(e.worker_nodes.is_empty()&&e.api_grants.is_empty()&&!e.parallel_allowed);
        assert_eq!(e.orchestration_strategy,OrchestrationStrategy::Speed);
        drop(local);
        assert!(live.import_portable(vec![ProjectImport{project:source,roots:vec![primary],root_indices:None,keep_preferences:true}]).is_err());
        let exported=live.export_portable(&result).unwrap();
        assert_eq!(exported.len(),1);
        assert_eq!(exported[0].named_folders[0].root_index,Some(1));
        assert_eq!(exported[0].named_folders[1].root_index,None);
        assert_eq!(live.named_folder_context(&result[0]).as_array().unwrap().len(),1);
        assert!(live.export_portable(&[]).unwrap().is_empty());
    }
    #[test]
    fn portable_preferences_remain_inert_until_owner_review(){
        let base=tempfile::tempdir().unwrap();
        let data=base.path().join("data");
        fs::create_dir_all(data.join("projects")).unwrap();
        let root=base.path().join("new");fs::create_dir(&root).unwrap();
        let other=base.path().join("other");fs::create_dir(&other).unwrap();
        let live=Live::open(data.clone()).unwrap();
        let source:PortableProject=serde_json::from_value(json!({
            "id":"a".repeat(32),"name":"Game","root":"C:/old","additional_roots":[],"archived":false,
            "parallel_allowed":true,"orchestration_strategy":"balanced",
            "preferences":{"terminal_mode":"sandbox","file_write":true,"file_delete":true,
                "terminal_long_commands":true,"terminal_isolated_network":true,"terminal_publish_address":"127.0.0.1",
                "terminal_internet":true,"terminal_lan":null,"nodes":[{"source_id":format!("pc:{}","a".repeat(64)),
                    "name":"Source Compute","duties":"Build game","granted":true,"webui_work":false}]}
        })).unwrap();
        let mut malformed=source.clone();malformed.preferences.as_mut().unwrap().legacy_write=Some(false);
        assert!(live.import_portable(vec![ProjectImport{project:malformed,roots:vec![root.clone()],root_indices:None,keep_preferences:true}]).is_err());
        assert!(live.local.lock().unwrap().registry.entries.is_empty());
        let id=live.import_portable(vec![ProjectImport{project:source.clone(),roots:vec![root],root_indices:None,keep_preferences:true}]).unwrap().remove(0);
        let skipped=live.import_portable(vec![ProjectImport{project:source.clone(),roots:vec![other],root_indices:None,keep_preferences:false}]).unwrap().remove(0);
        {
            let local=live.local.lock().unwrap();
            let entry=local.registry.entries.iter().find(|e|e.id==id).unwrap();
            assert_eq!(entry.permissions().terminal,TerminalMode::Disabled);
            assert!(!entry.mutation_allowed()&&!entry.terminal_root_approved&&!entry.terminal_network);
            assert!(entry.worker_nodes.is_empty()&&entry.api_grants.is_empty()&&entry.node_duties.is_empty());
            assert_eq!(entry.imported_preferences,source.preferences);
            assert!(local.registry.entries.iter().find(|e|e.id==skipped).unwrap().imported_preferences.is_none());
        }
        assert_eq!(live.export_portable(&[id.clone()]).unwrap()[0].preferences,source.preferences);
        drop(live);
        let reopened=Live::open(data).unwrap();
        assert_eq!(reopened.local.lock().unwrap().registry.entries.iter().find(|e|e.id==id).unwrap().imported_preferences,source.preferences);
        reopened.dismiss_imported_preferences(&id).unwrap();
        let local=reopened.local.lock().unwrap();
        assert!(local.registry.entries.iter().find(|e|e.id==id).unwrap().imported_preferences.is_none());
    }
    #[test]
    fn old_network_and_split_file_permissions_do_not_expand_implicitly(){
        let entry:Entry=serde_json::from_value(json!({
            "id":"a".repeat(32),"name":"A","root":"/project","identity":"test","enabled":true,"native_checks":true,
            "terminal_internet":true,"terminal_isolated_network":true,"terminal_lan":"192.168.1.10:80",
            "file_write":true,"file_delete":false
        })).unwrap();
        let p=entry.permissions();
        assert!(!p.terminal_network);
        assert!(!p.file_mutation);
        // Use the registry decoder, exactly as on Client startup.
        let registry:Registry=serde_json::from_value(json!({"entries":[entry]})).unwrap();
        let mut entry=registry.entries[0].clone();
        let saved=serde_json::to_value(&entry).unwrap();
        assert_eq!(saved["file_mutation"],false);
        for key in ["file_write","file_delete","terminal_internet","terminal_isolated_network","terminal_publish_address","terminal_lan"]{
            assert!(saved.get(key).is_none());
        }
        let restored:Entry=serde_json::from_value(saved).unwrap();
        assert!(!restored.permissions().terminal_network&&!restored.permissions().file_mutation);
        entry.set_mutation(true);
        entry.terminal_network=true;
        let p=entry.permissions();
        assert!(p.file_mutation&&p.terminal_network);
        let fresh=PortablePreferences::from_entry(&entry);
        let fresh=serde_json::to_value(fresh).unwrap();
        assert_eq!(fresh["file_mutation"],true);
        assert!(fresh.get("file_write").is_none()&&fresh.get("file_delete").is_none());
    }
    #[test]
    fn registry_mutation_migration_never_overrides_an_explicit_denial(){
        let base=json!({"id":"a","name":"Project","root":"/project","identity":"test","enabled":true,"native_checks":false});
        for (fields,expected) in [
            (json!({}),true),
            (json!({"file_write":false}),false),
            (json!({"file_delete":false}),false),
            (json!({"file_write":true,"file_delete":true}),true),
            (json!({"file_mutation":false}),false),
            (json!({"file_mutation":true,"file_delete":false}),false),
            (json!({"file_mutation":false,"file_write":true,"file_delete":true}),false),
        ]{
            let mut item=base.clone();
            item.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
            let registry:Registry=serde_json::from_value(json!({"entries":[item]})).unwrap();
            assert_eq!(registry.entries[0].permissions().file_mutation,expected);
            let serialized=serde_json::to_value(&registry).unwrap();
            let entry=&serialized["entries"][0];
            assert_eq!(entry["file_mutation"],expected);
            assert!(entry.get("file_write").is_none()&&entry.get("file_delete").is_none());
        }
        for key in ["file_mutation","file_write","file_delete"]{
            let mut item=base.clone();
            item[key]=Value::Null;
            assert!(serde_json::from_value::<Registry>(json!({"entries":[item]})).is_err());
        }
    }
    #[test]
    fn changing_primary_keeps_identity_and_never_reuses_an_additional_root_id(){
        let d=tempfile::tempdir().unwrap();
        let base=d.path().canonicalize().unwrap();
        let primary=base.join("primary");let extra=base.join("extra");let other=base.join("other");
        for path in [&primary,&extra,&other]{fs::create_dir(path).unwrap();}
        let mut registry=Registry::default();
        registry.prepare_add(&primary,Some("Project".into()),false).unwrap();
        let entry=&mut registry.entries[0];
        let (_,_,roots)=settings_roots(entry,None,Some(vec![extra.clone(),other.clone()])).unwrap();
        entry.additional_roots=roots;
        let old_id=entry.id.clone();let extra_id=entry.additional_roots[0].id.clone();
        let old_identity=entry.identity.clone();let other_id=entry.additional_roots[1].id.clone();
        let promoted_identity=entry.additional_roots[0].identity.clone();
        assert!(settings_roots(entry,Some(extra.clone()),None).is_err());
        assert!(settings_roots(entry,Some(extra.clone()),Some(vec![extra.clone()])).is_err());
        let (root,identity,roots)=settings_roots(entry,Some(extra.clone()),Some(vec![primary.clone(),other.clone()])).unwrap();
        assert_eq!(root,extra);assert_eq!(identity,promoted_identity);
        assert_eq!(roots[0].identity,old_identity);assert_ne!(roots[0].id,extra_id);
        assert_eq!(roots[1].id,other_id);
        entry.root=root;entry.identity=identity;entry.additional_roots=roots;
        assert_eq!(entry.id,old_id);
        Registry::approve(entry).unwrap();
        registry.validate().unwrap();
    }
    #[test]
    fn settings_can_replace_children_with_parent_but_not_keep_overlapping_roots(){
        let d=tempfile::tempdir().unwrap();
        let base=d.path().canonicalize().unwrap();
        let parent=base.join("project");
        let primary=parent.join("code");
        let extra=parent.join("assets");
        let nested=primary.join("nested");
        let other=base.join("other");
        for path in [&nested,&extra,&other]{fs::create_dir_all(path).unwrap();}
        let mut registry=Registry::default();
        registry.prepare_add(&primary,Some("Project".into()),false).unwrap();
        let entry=&mut registry.entries[0];
        let (_,_,roots)=settings_roots(entry,None,Some(vec![extra.clone(),other.clone()])).unwrap();
        entry.additional_roots=roots;
        let other_id=entry.additional_roots[1].id.clone();
        assert!(settings_roots(entry,None,Some(vec![nested.clone()])).is_err());
        assert!(settings_roots(entry,None,Some(vec![parent.clone()])).is_err());
        assert!(settings_roots(entry,Some(parent.clone()),Some(vec![extra.clone()])).is_err());
        let (root,identity,roots)=settings_roots(entry,Some(parent.clone()),Some(vec![other.clone()])).unwrap();
        assert_eq!(root,parent);
        assert_eq!(roots.len(),1);
        assert_eq!(roots[0].id,other_id);
        entry.root=root;entry.identity=identity;entry.additional_roots=roots;
        Registry::approve(entry).unwrap();
        registry.validate().unwrap();
    }
    #[test]fn registry_additional_roots_reject_overlap_and_duplicate_identity(){
        let d=tempfile::tempdir().unwrap();
        let base=d.path().canonicalize().unwrap();
        let mut a:Entry=serde_json::from_value(json!({"id":"a".repeat(32),"name":"A","root":base.join("a"),"identity":"primary","enabled":true,"native_checks":false})).unwrap();
        let b:Entry=serde_json::from_value(json!({"id":"b".repeat(32),"name":"B","root":base.join("b"),"identity":"other","enabled":false,"native_checks":false})).unwrap();
        assert!(a.additional_roots.is_empty());
        let extra=AdditionalRoot{id:"c".repeat(32),root:base.join("c"),identity:"extra".into()};
        a.additional_roots.push(extra.clone());
        let mut registry=Registry{entries:vec![a,b],explicit_compute_grants:false};
        assert!(registry.validate().is_ok());
        let restored:Registry=serde_json::from_value(serde_json::to_value(&registry).unwrap()).unwrap();
        assert_eq!(restored.entries[0].additional_roots,vec![extra.clone()]);
        registry.entries[0].additional_roots[0].root=base.join("a").join("nested");
        assert!(registry.validate().is_err());
        registry.entries[0].additional_roots[0].root=base.join("b").join("nested");
        assert!(registry.validate().is_err());
        registry.entries[0].additional_roots[0]=extra.clone();
        let mut duplicate=extra;duplicate.root=base.join("different");
        registry.entries[0].additional_roots.push(duplicate);
        assert!(registry.validate().is_err());
    }
    #[test]fn legacy_projects_keep_existing_permissions(){
        let mut e:Entry=serde_json::from_value(json!({"id":"a","name":"Project","root":"/tmp/project","identity":"test","enabled":true,"native_checks":true})).unwrap();
        assert_eq!(e.permissions(),Permissions{terminal:TerminalMode::AskUser,file_mutation:true,terminal_root_approved:false,terminal_long_commands:false,terminal_network:false});
        assert!(!e.permissions().terminal_writable(false));
        e.native_checks=false;assert_eq!(e.permissions().terminal,TerminalMode::Disabled);
        e.set_mutation(false);assert!(!e.permissions().file_mutation);
    }
    #[test]
    fn new_project_defaults_are_explicit_node_snapshots(){
        let mut entry:Entry=serde_json::from_value(json!({"id":"a","name":"Project","root":"/tmp/project","identity":"test","enabled":true,"native_checks":false})).unwrap();
        let pc=format!("pc:{}","a".repeat(64));
        let api=format!("api:{}","b".repeat(32));
        let webui=format!("webui:{}","c".repeat(32));
        let defaults=NewProjectDefaults{worker_nodes:BTreeSet::from([pc.clone()]),api_grants:BTreeSet::from([api.clone()]),webui_work_grant:Some(webui.clone())};
        defaults.apply(&mut entry);
        assert_eq!(entry.worker_nodes,BTreeSet::from([pc]));
        assert_eq!(entry.api_grants,BTreeSet::from([api,webui.clone()]));
        assert_eq!(entry.webui_work_grant,Some(webui));
        assert!(entry.parallel_allowed);
    }
    #[test]
    fn legacy_entry_without_duties_loads() {
        let entry:Entry=serde_json::from_value(json!({"id":"a","name":"Project","root":"/tmp/project","identity":"test","enabled":true,"native_checks":false})).unwrap();
        assert!(entry.node_duties.is_empty());assert!(entry.parallel_allowed);assert_eq!(entry.orchestration_strategy,OrchestrationStrategy::Balanced);assert!(entry.api_grants.is_empty());assert!(entry.webui_work_grant.is_none());
    }
    #[test]
    fn orchestration_strategy_is_validated_and_roundtrips(){
        let mut entry:Entry=serde_json::from_value(json!({"id":"a","name":"Project","root":"/tmp/project","identity":"test","enabled":true,"native_checks":false})).unwrap();
        for (strategy,wire) in [(OrchestrationStrategy::Speed,"speed"),(OrchestrationStrategy::Balanced,"balanced"),(OrchestrationStrategy::LocalFirst,"local_first")]{
            entry.orchestration_strategy=strategy;
            let value=serde_json::to_value(&entry).unwrap();
            assert_eq!(value["orchestration_strategy"],wire);
            let restored:Entry=serde_json::from_value(value).unwrap();
            assert_eq!(restored.orchestration_strategy,strategy);
            assert!(restored.parallel_allowed);
            assert!(restored.worker_nodes.is_empty());
        }
        let mut value=serde_json::to_value(&entry).unwrap();
        value["orchestration_strategy"]=json!("invalid");
        assert!(serde_json::from_value::<Entry>(value).is_err());
    }
    #[test]
    fn webui_modes_preserve_other_grants_and_clear_work_on_downgrade() {
        let mut entry:Entry=serde_json::from_value(json!({"id":"a","name":"Project","root":"/tmp/project","identity":"test","enabled":true,"native_checks":false})).unwrap();
        let api=format!("api:{}", "a".repeat(32));
        let webui=format!("webui:{}", "b".repeat(32));
        let next=format!("webui:{}", "c".repeat(32));
        entry.api_grants.insert(api.clone());
        apply_webui_mode(&mut entry,&webui,"work");
        assert!(entry.api_grants.contains(&webui));
        assert_eq!(entry.webui_work_grant.as_deref(),Some(webui.as_str()));
        apply_webui_mode(&mut entry,&webui,"chat");
        assert!(entry.api_grants.contains(&webui));
        assert!(entry.webui_work_grant.is_none());
        apply_webui_mode(&mut entry,&next,"work");
        assert!(!entry.api_grants.contains(&webui));
        assert_eq!(entry.webui_work_grant.as_deref(),Some(next.as_str()));
        apply_webui_mode(&mut entry,&next,"none");
        assert_eq!(entry.api_grants,BTreeSet::from([api]));
        assert!(entry.webui_work_grant.is_none());
    }
    #[test]
    fn node_duties_identity_and_size_validation() {
        let node=format!("pc:{}", "a".repeat(64));
        assert!(validate_duties(&node,"").is_ok());
        assert!(validate_duties("compute","legacy").is_err());
        assert!(validate_duties(&format!("api:{}", "a".repeat(32)),"review").is_ok());
        assert!(validate_duties(&format!("webui:{}", "b".repeat(32)),"planning").is_ok());
        assert!(validate_duties("webui:unknown","review").is_err());
        assert!(validate_duties(&node,&"x".repeat(8001)).is_err());
    }
}
