//! One OS-exclusive project lease per Client process; opt-in graph sessions
//! share it only inside that process. The guard outlives every session.
use std::{collections::{BTreeMap,BTreeSet},fs::{self,OpenOptions},io,path::{Path,PathBuf},sync::{Arc,Mutex,OnceLock,RwLock,Weak}};

fn busy(message:&str)->io::Error{io::Error::new(io::ErrorKind::WouldBlock,message)}
fn unavailable()->io::Error{io::Error::other("Workspace lock state unavailable")}
type Registry=Mutex<BTreeMap<String,Weak<ProjectLease>>>;
static PROJECTS:OnceLock<Registry>=OnceLock::new();

pub(super) struct ProjectLease{
    _os:fs::File,
    shared:bool,
    pub(super) native:RwLock<()>,
    pub(super) mutation:Mutex<()>,
    files:Mutex<BTreeSet<PathBuf>>,
}
fn acquire(registry:&Registry,directory:&Path,id:&str,shared:bool)->io::Result<Arc<ProjectLease>>{
    if id.len()!=32||!id.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase()){
        return Err(io::Error::other("Invalid project lease identity"))
    }
    let mut projects=registry.lock().map_err(|_|unavailable())?;
    if let Some(active)=projects.get(id).and_then(Weak::upgrade){
        return if shared&&active.shared{Ok(active)}else{Err(busy("Project already has an exclusive guarded session"))};
    }
    projects.retain(|_,lease|lease.strong_count()!=0);
    let os=OpenOptions::new().read(true).write(true).create(true).truncate(false).open(directory.join(format!("project-session-{id}.lock")))?;
    os.try_lock().map_err(|_|busy("Project already has an active guarded session in another Client"))?;
    let lease=Arc::new(ProjectLease{_os:os,shared,native:RwLock::new(()),mutation:Mutex::new(()),files:Mutex::new(BTreeSet::new())});
    projects.insert(id.to_owned(),Arc::downgrade(&lease));Ok(lease)
}
pub(super) fn project_lease(id:&str,shared:bool)->io::Result<Arc<ProjectLease>>{
    acquire(PROJECTS.get_or_init(Registry::default),&crate::data_directory().join("projects").canonicalize()?,id,shared)
}

impl ProjectLease {
    /// Caller holds native's exclusive write lock, so no guarded mutation
    /// can acquire another claim until this native process is reaped.
    pub(super) fn check_native_write_claims(&self,owned:&BTreeSet<PathBuf>)->io::Result<()>{
        let files=self.files.lock().map_err(|_|unavailable())?;
        if files.iter().any(|path|!owned.contains(path)){
            return Err(busy("WORKSPACE_BUSY: another worker holds file reservations; use a read-only check or wait for that worker"));
        }
        Ok(())
    }
}

// Claims are session-owned, never node-owned: reconnect cannot inherit them.
pub(super) struct FileClaims{lease:Arc<ProjectLease>,owned:BTreeSet<PathBuf>}
impl FileClaims{
    pub(super) fn new(lease:Arc<ProjectLease>)->Self{Self{lease,owned:BTreeSet::new()}}
    pub(super) fn owned_paths(&self)->BTreeSet<PathBuf>{self.owned.clone()}
    pub(super) fn claim(&mut self,path:&Path)->io::Result<bool>{
        let key=lyra_workspace::path_key(path);
        if self.owned.contains(&key){return Ok(false)}
        let mut files=self.lease.files.lock().map_err(|_|unavailable())?;
        if files.iter().any(|other|lyra_workspace::paths_overlap(other,&key)){
            return Err(busy("FILE_LOCKED: another session reserved this file or an overlapping path; work elsewhere or report the dependency"))
        }
        files.insert(key.clone());self.owned.insert(key);Ok(true)
    }
    pub(super) fn release(&mut self,path:&Path){
        let key=lyra_workspace::path_key(path);
        if self.owned.remove(&key){
            self.lease.files.lock().unwrap_or_else(|e|e.into_inner()).remove(&key);
        }
    }
    pub(super) fn check_directory(&self,path:&Path)->io::Result<()>{
        let key=lyra_workspace::path_key(path);
        let files=self.lease.files.lock().map_err(|_|unavailable())?;
        if files.iter().any(|other|key.starts_with(other)){
            return Err(busy("FILE_LOCKED: directory overlaps a reserved file"))
        }
        Ok(())
    }
}
impl Drop for FileClaims{
    fn drop(&mut self){
        let mut files=self.lease.files.lock().unwrap_or_else(|e|e.into_inner());
        for key in &self.owned{files.remove(key);}
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn hub_shared_project_leases_and_file_claims(){
        let d=tempfile::tempdir().unwrap();let registry=Registry::default();let other=Registry::default();let id="a".repeat(32);
        let serial=acquire(&registry,d.path(),&id,false).unwrap();
        assert!(acquire(&registry,d.path(),&id,true).is_err());drop(serial);
        let a=acquire(&registry,d.path(),&id,true).unwrap();let b=acquire(&registry,d.path(),&id,true).unwrap();
        assert!(Arc::ptr_eq(&a,&b));assert!(acquire(&other,d.path(),&id,true).is_err());
        assert!(acquire(&registry,d.path(),&id,false).is_err());
        let mut x=FileClaims::new(a.clone());let mut y=FileClaims::new(b.clone());
        assert!(x.claim(Path::new("src/A.rs")).unwrap());assert!(!x.claim(Path::new("src/A.rs")).unwrap());
        assert!(y.claim(Path::new("src/a.rs")).is_err());assert!(y.claim(Path::new("src/A.rs/child")).is_err());
        assert!(y.claim(Path::new("src/B.rs")).unwrap());assert!(y.check_directory(Path::new("src")).is_ok());
        let check=a.native.write().unwrap();assert!(b.native.try_read().is_err());
        assert!(a.check_native_write_claims(&x.owned_paths()).is_err());
        drop(check);
        drop(x);assert!(y.claim(Path::new("src/A.rs")).unwrap());
        let check=b.native.write().unwrap();assert!(b.check_native_write_claims(&y.owned_paths()).is_ok());drop(check);
        drop(y);drop(a);drop(b);
        assert!(acquire(&other,d.path(),&id,false).is_ok());
    }
}
