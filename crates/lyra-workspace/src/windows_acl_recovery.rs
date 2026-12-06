//! Test-only write-ahead recovery for ONE protected, regular file DACL.
//! No recursive grants, integrity-label changes, or live project integration.
use std::{fs::{self,File,OpenOptions},io::{self,Read,Write},os::windows::{ffi::OsStrExt,fs::OpenOptionsExt,io::AsRawHandle},path::{Path,PathBuf},ptr};
use serde::{Deserialize,Serialize};
use windows_sys::Win32::{
    Foundation::LocalFree,
    System::SystemInformation::GetTickCount64,
    Security::{ACL,GetSecurityDescriptorControl,GetSecurityDescriptorDacl,IsValidAcl,PSID,SE_DACL_PROTECTED,DACL_SECURITY_INFORMATION,PROTECTED_DACL_SECURITY_INFORMATION,
        Authorization::{GetSecurityInfo,SetSecurityInfo,SetEntriesInAclW,SE_FILE_OBJECT,EXPLICIT_ACCESS_W,GRANT_ACCESS,TRUSTEE_IS_SID,TRUSTEE_IS_UNKNOWN,ConvertStringSidToSidW,ConvertStringSecurityDescriptorToSecurityDescriptorW}},
    Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION,GetFileInformationByHandle,FILE_FLAG_OPEN_REPARSE_POINT,FILE_FLAG_BACKUP_SEMANTICS,FILE_GENERIC_READ,FILE_GENERIC_EXECUTE,MoveFileExW,MOVEFILE_WRITE_THROUGH},
};
const MAX_JOURNAL:u64=1024*1024;
fn denied(s:&str)->io::Error{io::Error::new(io::ErrorKind::PermissionDenied,s)}
fn status(code:u32)->io::Result<()>{
    if code==0{Ok(())}else{Err(io::Error::from_raw_os_error(code as i32))}
}
struct Local(*mut std::ffi::c_void);
impl Drop for Local{fn drop(&mut self){if !self.0.is_null(){unsafe{LocalFree(self.0);}}}}

#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
struct Identity{volume:u32,high:u32,low:u32,birth_high:u32,birth_low:u32}
fn object_identity(file:&File,directory:bool)->io::Result<Identity>{
    let mut i=BY_HANDLE_FILE_INFORMATION::default();
    if unsafe{GetFileInformationByHandle(file.as_raw_handle(),&mut i)}==0{return Err(io::Error::last_os_error())}
    let meta=file.metadata()?;
    if i.dwFileAttributes&0x400!=0||meta.is_dir()!=directory||
        (!directory&&(!meta.is_file()||i.nNumberOfLinks!=1)){
        return Err(denied("Recovery object is a reparse point, linked file or unexpected type"))
    }
    Ok(Identity{volume:i.dwVolumeSerialNumber,high:i.nFileIndexHigh,low:i.nFileIndexLow,
        birth_high:i.ftCreationTime.dwHighDateTime,birth_low:i.ftCreationTime.dwLowDateTime})
}
fn identity(file:&File)->io::Result<Identity>{object_identity(file,false)}
fn open_object(path:&Path,directory:bool)->io::Result<File>{open_object_scoped(path,directory,false)}
fn open_object_scoped(path:&Path,directory:bool,nonpropagating:bool)->io::Result<File>{
    if path.canonicalize()?!=path{return Err(denied("Recovery target is not canonical"))}
    // Strict mode uses READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES.
    // In the inherited-tree experiment, use the documented MAXIMUM_ALLOWED
    // handle mode: SetSecurityInfo does not propagate ACEs to descendants
    // when the handle was opened with this mask. See Microsoft SetSecurityInfo
    // remarks. This broader host-only handle is never inherited or passed
    // to the sandbox; the experiment remains test-only.
    let access=if nonpropagating{0x02000000}else{0x00060080};
    let f=OpenOptions::new().access_mode(access).share_mode(3)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT|if directory{FILE_FLAG_BACKUP_SEMANTICS}else{0}).open(path)?;
    object_identity(&f,directory)?;
    Ok(f)
}
fn open(path:&Path)->io::Result<File>{open_object(path,false)}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
struct Acl(Vec<u8>);
impl Acl{
    // Keep an aligned backing buffer for native APIs. Strip only trailing
    // allocation slack, never ACE bytes/order. No NULL or invalid DACLs.
    fn aligned(&self)->io::Result<Vec<u32>>{
        let b=&self.0;
        if b.len()<8||b.len()>u16::MAX as usize||b.len()%4!=0||
            u16::from_le_bytes([b[2],b[3]]) as usize!=b.len(){
            return Err(denied("Invalid journal ACL length"))
        }
        let mut words=vec![0u32;b.len()/4];
        for (i,c) in b.chunks_exact(4).enumerate(){words[i]=u32::from_le_bytes(c.try_into().unwrap());}
        if unsafe{IsValidAcl(words.as_mut_ptr().cast())}==0{return Err(denied("Invalid journal ACL"))}
        Ok(words)
    }
    unsafe fn capture(acl:*mut ACL)->io::Result<Self>{
        if acl.is_null()||unsafe{IsValidAcl(acl)}==0{return Err(denied("Missing or invalid DACL"))}
        let len=unsafe{(*acl).AclSize as usize};
        let count=unsafe{(*acl).AceCount};
        let raw=unsafe{std::slice::from_raw_parts(acl.cast::<u8>(),len)};
        let mut end=8usize;
        for _ in 0..count{
            if end+4>len{return Err(denied("Invalid ACE header"))}
            let n=u16::from_le_bytes([raw[end+2],raw[end+3]]) as usize;
            if n<4||n%4!=0||end+n>len{return Err(denied("Invalid ACE length"))}
            end+=n;
        }
        let mut b=raw[..end].to_vec();
        b[2..4].copy_from_slice(&(end as u16).to_le_bytes());
        let acl=Self(b);
        acl.aligned()?;
        Ok(acl)
    }
    fn read(file:&File)->io::Result<Self>{Ok(Self::read_state(file,false)?.0)}
    fn read_state(file:&File,allow_inherited:bool)->io::Result<(Self,u16)>{
        let mut dacl=ptr::null_mut();
        let mut sd=ptr::null_mut();
        status(unsafe{GetSecurityInfo(file.as_raw_handle(),SE_FILE_OBJECT,DACL_SECURITY_INFORMATION,
            ptr::null_mut(),ptr::null_mut(),&mut dacl,ptr::null_mut(),&mut sd)})?;
        let _sd=Local(sd);
        let mut control=0u16;
        let mut rev=0u32;
        if unsafe{GetSecurityDescriptorControl(sd,&mut control,&mut rev)}==0{return Err(io::Error::last_os_error())}
        // No inheritance semantics to reconstruct in this limited fixture.
        if !allow_inherited&&control & (SE_DACL_PROTECTED as u16)==0{return Err(denied("Only protected file DACLs supported by recovery fixture"))}
        // Record protection, automatic inheritance and inheritance request
        // bits. Do not compare unrelated owner/SACL control bits.
        let inheritance=control&0x1500;
        Ok((unsafe{Self::capture(dacl)}?,inheritance))
    }
    fn grant_read(&self,sid:PSID)->io::Result<Self>{self.grant_access(sid,FILE_GENERIC_READ)}
    fn grant_access(&self,sid:PSID,mask:u32)->io::Result<Self>{
        let mut old=self.aligned()?;
        let mut access=EXPLICIT_ACCESS_W::default();
        access.grfAccessPermissions=mask;
        access.grfAccessMode=GRANT_ACCESS;
        access.grfInheritance=0;
        access.Trustee.TrusteeForm=TRUSTEE_IS_SID;
        access.Trustee.TrusteeType=TRUSTEE_IS_UNKNOWN;
        access.Trustee.ptstrName=sid.cast();
        let mut new=ptr::null_mut();
        status(unsafe{SetEntriesInAclW(1,&access,old.as_mut_ptr().cast(),&mut new)})?;
        let _new=Local(new.cast());
        unsafe{Self::capture(new)}
    }
    fn directory_is_noninheriting(&self)->io::Result<()>{
        // Refuse existing inheritable ACEs on directories: SetSecurityInfo
        // may otherwise propagate ACEs outside the explicit manifest.
        self.aligned()?;
        let mut offset=8;
        let count=u16::from_le_bytes([self.0[4],self.0[5]]);
        for _ in 0..count{
            if offset+4>self.0.len(){return Err(denied("Invalid ACE"))}
            let flags=self.0[offset+1];
            if flags&0x0b!=0{return Err(denied("Directory has inheritable or inherit-only ACEs"))}
            let size=u16::from_le_bytes([self.0[offset+2],self.0[offset+3]]) as usize;
            if size<4||offset+size>self.0.len(){return Err(denied("Invalid ACE size"))}
            offset+=size;
        }
        Ok(())
    }
    fn set(&self,file:&File)->io::Result<()>{
        self.write_dacl(file)?;
        if Self::read(file)?!=*self{return Err(denied("DACL verification after write failed"))}
        Ok(())
    }
    fn write_dacl(&self,file:&File)->io::Result<()>{
        let mut bytes=self.aligned()?;
        // Never set a NULL DACL; no SACL, owner, group or label change.
        status(unsafe{SetSecurityInfo(file.as_raw_handle(),SE_FILE_OBJECT,DACL_SECURITY_INFORMATION,
            ptr::null_mut(),ptr::null_mut(),bytes.as_mut_ptr().cast(),ptr::null_mut())})?;
        Ok(())
    }
    fn ace_bytes(&self)->io::Result<Vec<&[u8]>>{
        self.aligned()?;
        let mut offset=8;
        let mut aces=Vec::new();
        for _ in 0..u16::from_le_bytes([self.0[4],self.0[5]]){
            if offset+4>self.0.len(){return Err(denied("Invalid ACE header"))}
            let size=u16::from_le_bytes([self.0[offset+2],self.0[offset+3]]) as usize;
            if size<4||offset+size>self.0.len(){return Err(denied("Invalid ACE size"))}
            aces.push(&self.0[offset..offset+size]);offset+=size;
        }
        Ok(aces)
    }
    fn verify_single_explicit_grant(&self,after:&Self,mask:u32)->io::Result<()>{
        let original=self.ace_bytes()?;
        let updated=after.ace_bytes()?;
        // Never silently reorder, merge or alter existing entries. The
        // API is called with a fresh fixture SID and one explicit allow.
        if updated.len()!=original.len()+1{return Err(denied("Grant altered existing ACL entries"))}
        let mut index=0;
        let mut extra=false;
        for ace in updated{
            if original.get(index).is_some_and(|old|*old==ace){index+=1;continue}
            if extra||ace.len()<8||ace[0]!=0||ace[1]!=0||u32::from_le_bytes(ace[4..8].try_into().unwrap())!=mask{
                return Err(denied("Grant did not preserve original ACEs"))
            }
            extra=true;
        }
        if !extra||index!=original.len(){return Err(denied("Grant changed existing ACE order"))}
        Ok(())
    }
}
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Record{version:u32,identity:Identity,before:Acl,after:Acl}
// The journal lives in a dedicated, trusted host directory. The kernel
// share-mode lock is held for the complete grant/recovery transaction.
// Keep its file permanently: unlinking lock files can split lock identity.
struct JournalLock{_file:File,path:PathBuf}
impl JournalLock{
    fn acquire(path:&Path)->io::Result<Self>{
        let parent=path.parent().ok_or_else(||denied("Missing journal directory"))?.canonicalize()?;
        let name=path.file_name().and_then(|n|n.to_str()).ok_or_else(||denied("Invalid journal name"))?;
        if name.is_empty()||name.len()>100||!name.ends_with(".json")||
            !name.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'-'|b'_'|b'.')){
            return Err(denied("Invalid journal filename"))
        }
        let path=parent.join(name);
        let lock=parent.join(format!("{name}.lock"));
        let file=OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .share_mode(0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(lock)?;
        identity(&file)?;
        Ok(Self{_file:file,path})
    }
    fn staging(&self)->PathBuf{
        self.path.with_file_name(format!("{}.pending",self.path.file_name().unwrap().to_string_lossy()))
    }
    fn discard_unpublished(&self)->io::Result<()>{
        let staging=self.staging();
        match open_journal(&staging){
            Ok(file)=>{drop(file);fs::remove_file(staging)},
            Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(()),
            Err(e)=>Err(e),
        }
    }
    fn publish(&self,encoded:&[u8])->io::Result<()>{
        // A pre-existing published record is never replaced.
        match fs::symlink_metadata(&self.path){
            Ok(_)=>return Err(denied("Existing published recovery journal")),
            Err(e) if e.kind()==io::ErrorKind::NotFound=>{},
            Err(e)=>return Err(e),
        }
        self.discard_unpublished()?;
        let staging=self.staging();
        let mut out=OpenOptions::new().write(true).create_new(true).share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&staging)?;
        identity(&out)?;
        out.write_all(encoded)?;
        out.sync_all()?;
        drop(out);
        let wide=|p:&Path|p.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<_>>();
        let source=wide(&staging);let target=wide(&self.path);
        // Same-directory rename, without REPLACE_EXISTING. A complete
        // flushed record becomes visible before any target ACL mutation.
        if unsafe{MoveFileExW(source.as_ptr(),target.as_ptr(),MOVEFILE_WRITE_THROUGH)}==0{
            return Err(io::Error::last_os_error())
        }
        Ok(())
    }
}
fn open_journal(path:&Path)->io::Result<File>{
    let file=OpenOptions::new().read(true).share_mode(1)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    identity(&file)?;
    Ok(file)
}
fn load_data(path:&Path)->io::Result<Vec<u8>>{
    let mut data=Vec::new();
    open_journal(path)?.take(MAX_JOURNAL+1).read_to_end(&mut data)?;
    if data.len() as u64>MAX_JOURNAL{return Err(denied("Oversized recovery journal"))}
    Ok(data)
}
fn load(path:&Path)->io::Result<Record>{
    let r:Record=serde_json::from_slice(&load_data(path)?).map_err(io::Error::other)?;
    if r.version!=1{return Err(denied("Unknown recovery version"))}
    r.before.aligned()?;r.after.aligned()?;
    Ok(r)
}
pub(super) fn grant(path:&Path,journal:&Path,sid_text:&str)->io::Result<()>{
    let lock=JournalLock::acquire(journal)?;
    let file=open(path)?;
    let mut sid=ptr::null_mut();
    let mut wide=sid_text.encode_utf16().collect::<Vec<_>>();wide.push(0);
    if unsafe{ConvertStringSidToSidW(wide.as_ptr(),&mut sid)}==0{return Err(io::Error::last_os_error())}
    let _sid=Local(sid);
    let before=Acl::read(&file)?;
    let after=before.grant_read(sid)?;
    if before==after{return Err(denied("Fixture grant did not change DACL"))}
    let record=Record{version:1,identity:identity(&file)?,before,after};
    let encoded=serde_json::to_vec(&record).map_err(io::Error::other)?;
    if encoded.len() as u64>MAX_JOURNAL{return Err(denied("Oversized ACL journal"))}
    // Flush and publish a complete write-ahead record under the lock.
    lock.publish(&encoded)?;
    if identity(&file)?!=record.identity||Acl::read(&file)?!=record.before{return Err(denied("Target changed before grant"))}
    record.after.set(&file)
}
pub(super) fn recover(path:&Path,journal:&Path)->io::Result<()>{
    let lock=JournalLock::acquire(journal)?;
    let r=load(&lock.path)?;
    let file=open(path)?;
    if identity(&file)?!=r.identity{return Err(denied("Recovery target identity changed"))}
    let current=Acl::read(&file)?;
    if current==r.after{r.before.set(&file)?;}
    else if current!=r.before{return Err(denied("Recovery conflict: DACL was independently modified"))}
    if Acl::read(&file)?!=r.before{return Err(denied("Recovery verification failed"))}
    // A repeat after restoration but before removal is idempotent.
    fs::remove_file(&lock.path)
}
pub(super) fn snapshot(path:&Path)->io::Result<Vec<u8>>{Ok(Acl::read(&open(path)?)?.0)}


#[test]
#[ignore="fixed host child for kernel journal lock test"]
fn windows_acl_journal_lock_child(){
    let path=PathBuf::from(std::env::var_os("LYRA_LOCK_TEST_PATH").unwrap());
    let expect_busy=std::env::var("LYRA_LOCK_TEST_BUSY").unwrap()=="1";
    match JournalLock::acquire(&path){
        Ok(_lock)=>{
            assert!(!expect_busy,"another process acquired the held journal lock");
            // Exit while the lock is live, bypassing its destructor.
            std::process::exit(42);
        }
        Err(e)=>{assert!(expect_busy,"released journal lock failed: {e}");assert_eq!(e.raw_os_error(),Some(32));}
    }
    std::process::exit(42);
}
#[test]
fn windows_appcontainer_foundation_journal_lock_and_publication(){
    let dir=tempfile::tempdir().unwrap();
    let journal=dir.path().join("test.json");
    let run=|busy:bool|{
        let result=std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored","--exact","windows_acl_recovery::windows_acl_journal_lock_child","--test-threads=1"])
            .env("LYRA_LOCK_TEST_PATH",&journal).env("LYRA_LOCK_TEST_BUSY",if busy{"1"}else{"0"})
            .output().unwrap();
        assert_eq!(result.status.code(),Some(42),"lock fixture: {}; {}",
            String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    };
    let lock=JournalLock::acquire(&journal).unwrap();
    run(true);
    // Simulate interruption during the staging write: no published record.
    fs::write(lock.staging(),b"{partial").unwrap();
    assert!(!journal.exists());
    lock.publish(b"complete").unwrap();
    assert_eq!(fs::read(&journal).unwrap(),b"complete");
    assert!(!lock.staging().exists());
    assert!(lock.publish(b"replacement").is_err());
    assert_eq!(fs::read(&journal).unwrap(),b"complete");
    drop(lock);
    run(false);
    // The child exits without destructors after acquiring the lock.
    let lock=JournalLock::acquire(&journal).unwrap();
    assert!(lock.path.is_file());
    drop(lock);
}


// Test-only, bounded read-only transaction. The original strict mode
// requires protected non-inheriting DACLs; the separate inherited mode
// verifies existing ACE order and inheritance control bits. Neither is
// authorized to operate on actual project directories.
const MAX_TREE_OBJECTS:usize=256;
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct TreeEntry{path:PathBuf,directory:bool,identity:Identity,before:Acl,after:Acl,inheritance:u16}
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct TreeRecord{version:u32,allow_inherited:bool,roots:Vec<PathBuf>,entries:Vec<TreeEntry>,grant_uptime_ms:u64}
// Candidate reboot gate for trusted local fixture storage. GetTickCount64
// measures time since system start, includes sleep/hibernation, and does
// not depend on the wall clock. A sufficiently lower value is a one-way
// indication of a reset under the same-machine, non-rollback assumption.
// A nondecreasing value is inconclusive, never proof of a restart.
fn boot_uptime_ms()->u64{unsafe{GetTickCount64()}}
fn require_uptime_reset(saved:u64,current:u64)->io::Result<()>{
    const MIN_DROP_MS:u64=1000;
    if saved.checked_sub(current).is_none_or(|drop|drop<MIN_DROP_MS){
        return Err(denied("System restart not established; retain ACL journal"))
    }
    Ok(())
}
struct Pinned{path:PathBuf,directory:bool,file:File,identity:Identity,acl:Acl,inheritance:u16}

fn collect_tree(roots:&[PathBuf],journal:&Path,allow_inherited:bool)->io::Result<(Vec<PathBuf>,Vec<Pinned>)>{
    collect_tree_excluding_fixture_outputs(roots,journal,allow_inherited,&[])
}
fn collect_tree_excluding_fixture_outputs(roots:&[PathBuf],journal:&Path,allow_inherited:bool,outputs:&[PathBuf])->io::Result<(Vec<PathBuf>,Vec<Pinned>)>{
    if roots.is_empty()||roots.len()>8{return Err(denied("Expected one to eight roots"))}
    let mut roots=roots.to_vec();roots.sort();
    let journal_parent=journal.parent().ok_or_else(||denied("Missing journal parent"))?.canonicalize()?;
    let journal_key=crate::path_key(&journal_parent);
    let mut keys:Vec<PathBuf>=Vec::new();
    for root in &roots{
        if root.canonicalize()?!=*root||root.parent().is_none(){return Err(denied("Tree root must be a dedicated canonical directory"))}
        let key=crate::path_key(root);
        if crate::paths_overlap(&key,&journal_key)||keys.iter().any(|k|crate::paths_overlap(k,&key)){
            return Err(denied("Overlapping tree roots or journal directory"))
        }
        keys.push(key);
    }
    let deadline=std::time::Instant::now()+std::time::Duration::from_secs(15);
    let mut pinned=Vec::new();
    for root in &roots{
        let guard=crate::remote_fs::Root::capture(root)?;
        let mut pending=vec![(root.clone(),true)];
        while let Some((path,directory))=pending.pop(){
            if pinned.len()>=MAX_TREE_OBJECTS||std::time::Instant::now()>=deadline{return Err(denied("Tree recovery inspection budget exceeded"))}
            guard.check()?;
            if path!=*root{
                let relative=path.strip_prefix(root).map_err(|_|denied("Tree path outside root"))?;
                guard.resolve(relative,directory)?;
            }
            let file=open_object_scoped(&path,directory,allow_inherited)?;
            let id=object_identity(&file,directory)?;
            // Reject volume crossings and duplicate identities, even if a
            // different spelling or root were supplied.
            if let Some(parent)=pinned.iter().find(|p:&&Pinned|p.path==*root){
                if parent.identity.volume!=id.volume{return Err(denied("Tree crosses volume"))}
            }
            if pinned.iter().any(|p:&Pinned|p.identity==id){return Err(denied("Duplicate tree object identity"))}
            let (acl,inheritance)=Acl::read_state(&file,allow_inherited)?;
            if directory&&!allow_inherited{acl.directory_is_noninheriting()?;}
            pinned.push(Pinned{path:path.clone(),directory,file,identity:id,acl,inheritance});
            if directory{
                for entry in fs::read_dir(&path)?{
                    if pending.len()+pinned.len()>=MAX_TREE_OBJECTS{return Err(denied("Tree recovery object budget exceeded"))}
                    let entry=entry?;
                    let meta=fs::symlink_metadata(entry.path())?;
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes()&0x400!=0||(!meta.is_dir()&&!meta.is_file()){
                        return Err(denied("Tree contains reparse point or special object"))
                    }
                    // Only the separate drained-job fixture finalizer can supply
                    // these exact roots of separately pinned and enumerated
                    // new output trees. Never exclude a reparse point.
                    let child=entry.path();
                    if outputs.iter().any(|output|*output==child){continue}
                    pending.push((child,meta.is_dir()));
                }
            }
        }
        guard.check()?;
    }
    pinned.sort_by(|a,b|a.path.cmp(&b.path));
    Ok((roots,pinned))
}

pub(super) fn grant_tree(roots:&[PathBuf],journal:&Path,sid_text:&str,allow_inherited:bool,after_apply:impl FnMut(usize))->io::Result<()>{
    let lock=JournalLock::acquire(journal)?;
    grant_tree_locked(roots,&lock,sid_text,allow_inherited,after_apply)
}
fn grant_tree_locked(roots:&[PathBuf],lock:&JournalLock,sid_text:&str,allow_inherited:bool,mut after_apply:impl FnMut(usize))->io::Result<()>{
    let (roots,pinned)=collect_tree(roots,&lock.path,allow_inherited)?;
    // SetSecurityInfo can upgrade a legacy descriptor to the automatic
    // inheritance model (0x0400) even without propagating child ACEs.
    // The documented API does not promise a reversible upgrade. Refuse
    // such objects BEFORE publishing a journal or changing any ACL.
    if allow_inherited{
        for p in &pinned{
            if p.inheritance&0x0500!=0x0400{
                return Err(io::Error::new(io::ErrorKind::PermissionDenied,format!(
                    "Unsupported inheritance control flags {:#06x} on {:?}; no grant applied",p.inheritance,p.path)))
            }
        }
    }
    let mut sid=ptr::null_mut();
    let mut wide=sid_text.encode_utf16().collect::<Vec<_>>();wide.push(0);
    if unsafe{ConvertStringSidToSidW(wide.as_ptr(),&mut sid)}==0{return Err(io::Error::last_os_error())}
    let _sid=Local(sid);
    let mut entries=Vec::new();
    for p in &pinned{
        let mask=FILE_GENERIC_READ|if p.directory{FILE_GENERIC_EXECUTE}else{0};
        let after=p.acl.grant_access(sid,mask)?;
        if p.directory&&!allow_inherited{after.directory_is_noninheriting()?;}
        if after==p.acl{return Err(denied("Tree read grant did not change DACL"))}
        if allow_inherited{p.acl.verify_single_explicit_grant(&after,mask)?;}
        entries.push(TreeEntry{path:p.path.clone(),directory:p.directory,identity:p.identity.clone(),before:p.acl.clone(),after,inheritance:p.inheritance});
    }
    let record=TreeRecord{version:4,allow_inherited,roots,entries,grant_uptime_ms:boot_uptime_ms()};
    let encoded=serde_json::to_vec(&record).map_err(io::Error::other)?;
    if encoded.len() as u64>MAX_JOURNAL{return Err(denied("Oversized tree journal"))}
    lock.publish(&encoded)?;
    for (i,(p,entry)) in pinned.iter().zip(&record.entries).enumerate(){
        if object_identity(&p.file,p.directory)?!=entry.identity||!tree_matches(p,entry,&entry.before,allow_inherited)?{
            return Err(denied("Tree object changed before grant"))
        }
        tree_set(p,entry,&entry.after,allow_inherited)?;
        // Windows may propagate existing inheritable rules when a directory
        // DACL is set. Verify the complete expected prefix before exposing
        // any success or simulating a crash. This is intentionally bounded.
        if allow_inherited{
            for (j,(object,expected)) in pinned.iter().zip(&record.entries).enumerate(){
                let desired=if j<=i{&expected.after}else{&expected.before};
                if !tree_matches(object,expected,desired,true)?{
                    return Err(tree_mismatch(object,expected,desired,"Unexpected DACL propagation during tree grant"))
                }
            }
        }
        after_apply(i+1);
    }
    Ok(())
}

fn tree_matches(p:&Pinned,e:&TreeEntry,expected:&Acl,allow_inherited:bool)->io::Result<bool>{
    let (acl,control)=Acl::read_state(&p.file,allow_inherited)?;
    Ok(acl==*expected&&if allow_inherited{control==e.inheritance}else{control&0x1000==e.inheritance&0x1000})
}
fn tree_mismatch(p:&Pinned,e:&TreeEntry,expected:&Acl,stage:&str)->io::Error{
    // Do not accept normalization blindly. Surface exact flags and ordered
    // ACE bytes in the disposable-fixture CI log so differences can be
    // diagnosed without weakening the restoration equality checks.
    match Acl::read_state(&p.file,true){
        Ok((actual,flags))=>io::Error::new(io::ErrorKind::PermissionDenied,format!(
            "{stage}: {:?}: inheritance expected {:#06x}, actual {:#06x}; ACL revision expected {}, actual {}; expected ACEs {:02x?}; actual ACEs {:02x?}",
            p.path,e.inheritance,flags,expected.0[0],actual.0[0],expected.ace_bytes(),actual.ace_bytes())),
        Err(error)=>io::Error::new(io::ErrorKind::PermissionDenied,format!("{stage}: {:?}: readback: {error}",p.path))
    }
}
fn tree_set(p:&Pinned,e:&TreeEntry,acl:&Acl,allow_inherited:bool)->io::Result<()>{
    if allow_inherited{
        // No PROTECTED/UNPROTECTED flag changes. Do not normalize the
        // directory's existing inheritance policy for the new grant.
        acl.write_dacl(&p.file)?;
        if !tree_matches(p,e,acl,true)?{return Err(tree_mismatch(p,e,acl,"Tree DACL or inheritance verification failed"))}
        Ok(())
    }else{acl.set(&p.file)}
}
pub(super) fn recover_tree(roots:&[PathBuf],journal:&Path,allow_inherited:bool)->io::Result<()>{
    let lock=JournalLock::acquire(journal)?;
    recover_tree_locked(roots,&lock,allow_inherited)
}
// Bind the independent test witness to the exact published journal.
// A byte-identical replacement is not the same recovery record.
pub(super) struct JournalWitness{path:PathBuf,identity:Identity,bytes:Vec<u8>}
impl JournalWitness{
    pub(super) fn capture(path:&Path)->io::Result<Self>{
        let path=path.canonicalize()?;
        let file=open_journal(&path)?;
        let identity=identity(&file)?;
        let mut bytes=Vec::new();
        file.take(MAX_JOURNAL+1).read_to_end(&mut bytes)?;
        if bytes.len() as u64>MAX_JOURNAL{return Err(denied("Oversized witnessed journal"))}
        Ok(Self{path,identity,bytes})
    }
    pub(super) fn recover(&self,roots:&[PathBuf],journal:&Path,allow_inherited:bool)->io::Result<()>{
        let lock=JournalLock::acquire(journal)?;
        let current=Self::capture(&lock.path)?;
        if self.path!=current.path||self.identity!=current.identity||self.bytes!=current.bytes{
            return Err(denied("Recovery witness belongs to a different journal"))
        }
        recover_tree_locked(roots,&lock,allow_inherited)
    }
}
fn load_tree(lock:&JournalLock,allow_inherited:bool)->io::Result<TreeRecord>{
    let record:TreeRecord=serde_json::from_slice(&load_data(&lock.path)?).map_err(io::Error::other)?;
    if record.version!=4||record.allow_inherited!=allow_inherited||record.entries.is_empty()||record.entries.len()>MAX_TREE_OBJECTS{return Err(denied("Invalid tree recovery record"))}
    Ok(record)
}
fn recover_tree_locked(roots:&[PathBuf],lock:&JournalLock,allow_inherited:bool)->io::Result<()>{
    let record=load_tree(lock,allow_inherited)?;
    recover_tree_record(roots,lock,allow_inherited,record)
}
// Test-only startup candidate. The same lock spans reading the record,
// checking the kernel uptime evidence and restoring that exact manifest.
// Merely obtaining the lock is not evidence that old processes are dead.
pub(super) fn recover_tree_after_restart(roots:&[PathBuf],journal:&Path,allow_inherited:bool)->io::Result<()>{
    recover_tree_after_restart_with(roots,journal,allow_inherited,boot_uptime_ms)
}
fn recover_tree_after_restart_with(roots:&[PathBuf],journal:&Path,allow_inherited:bool,read_uptime:impl FnOnce()->u64)->io::Result<()>{
    let lock=JournalLock::acquire(journal)?;
    let record=load_tree(&lock,allow_inherited)?;
    require_uptime_reset(record.grant_uptime_ms,read_uptime())?;
    recover_tree_record(roots,&lock,allow_inherited,record)
}
// Only used on disposable trees AFTER a known host fixture has exited,
// with no payload ever launched. This tests the positive branch without
// pretending that CI actually rebooted Windows.
pub(super) fn fixture_recover_simulated_restart(roots:&[PathBuf],journal:&Path,allow_inherited:bool)->io::Result<()>{
    recover_tree_after_restart_with(roots,journal,allow_inherited,||0)
}
fn recover_tree_record(roots:&[PathBuf],lock:&JournalLock,allow_inherited:bool,record:TreeRecord)->io::Result<()>{
    let (roots,pinned)=collect_tree(roots,&lock.path,allow_inherited)?;
    if roots!=record.roots||pinned.len()!=record.entries.len(){return Err(denied("Recovery tree manifest changed"))}
    // Validate the entire manifest before touching any object. A conflicting
    // object keeps the complete journal; never blindly overwrite its ACL.
    for (p,e) in pinned.iter().zip(&record.entries){
        e.before.aligned()?;e.after.aligned()?;
        if e.directory&&!allow_inherited{e.before.directory_is_noninheriting()?;e.after.directory_is_noninheriting()?;}
        if allow_inherited{
            if e.inheritance&0x0500!=0x0400{return Err(denied("Unsupported inheritance state in recovery journal"))}
            e.before.verify_single_explicit_grant(&e.after,FILE_GENERIC_READ|if e.directory{FILE_GENERIC_EXECUTE}else{0})?;
        }
        if p.path!=e.path||p.directory!=e.directory||p.identity!=e.identity||
            (allow_inherited&&p.inheritance!=e.inheritance)||(p.acl!=e.before&&p.acl!=e.after){
            return Err(denied("Tree recovery conflict: identity or DACL changed"))
        }
    }
    for (p,e) in pinned.iter().zip(&record.entries).rev(){
        if tree_matches(p,e,&e.after,allow_inherited)?{tree_set(p,e,&e.before,allow_inherited)?;}
        else if !tree_matches(p,e,&e.before,allow_inherited)?{return Err(denied("Tree DACL changed during recovery"))}
    }
    for (p,e) in pinned.iter().zip(&record.entries){
        if !tree_matches(p,e,&e.before,allow_inherited)?{return Err(tree_mismatch(p,e,&e.before,"Tree restoration verification failed"))}
    }
    fs::remove_file(&lock.path)
}

// A cooperating supervisor owns this lease for the complete job lifetime.
// Existing standalone recovery cannot open its journal lock while held.
// Deliberately no Drop recovery: unwinding or an uncertain stop must not
// mutate ACLs without first establishing that the job is empty.
// The caller must enforce that precondition before calling restore.
pub(super) struct TreeLease{
    lock:JournalLock,roots:Vec<PathBuf>,allow_inherited:bool,
}
impl TreeLease{
    pub(super) fn acquire(roots:&[PathBuf],journal:&Path,sid:&str,allow_inherited:bool)->io::Result<Self>{
        let lock=JournalLock::acquire(journal)?;
        grant_tree_locked(roots,&lock,sid,allow_inherited,|_|{})?;
        Ok(Self{lock,roots:roots.to_vec(),allow_inherited})
    }
    pub(super) fn restore(&self)->io::Result<()>{
        recover_tree_locked(&self.roots,&self.lock,self.allow_inherited)
    }
}

// Fixture preparation ONLY: explicitly construct a protected DACL with
// a single non-inheriting host ACE. icacls /grant:r can leave other ACEs
// or merge flags, so it cannot establish this test's exact precondition.
// Never invoke this helper on registered project trees.
pub(super) fn fixture_protect(path:&Path,user:&str)->io::Result<()>{
    if !user.starts_with("S-1-")||!user.bytes().all(|b|b.is_ascii_digit()||matches!(b,b'S'|b'-')){
        return Err(denied("Invalid fixture user SID"))
    }
    let file=open_object(&path.canonicalize()?,fs::metadata(path)?.is_dir())?;
    let text=format!("D:P(A;;FA;;;{user})");
    let wide=text.encode_utf16().chain(std::iter::once(0)).collect::<Vec<_>>();
    let mut sd=ptr::null_mut();
    if unsafe{ConvertStringSecurityDescriptorToSecurityDescriptorW(wide.as_ptr(),1,&mut sd,ptr::null_mut())}==0{
        return Err(io::Error::last_os_error())
    }
    let _sd=Local(sd);
    let mut present=0;
    let mut defaulted=0;
    let mut acl=ptr::null_mut();
    if unsafe{GetSecurityDescriptorDacl(sd,&mut present,&mut acl,&mut defaulted)}==0{
        return Err(io::Error::last_os_error())
    }
    if present==0{return Err(denied("Fixture DACL missing"))}
    let expected=unsafe{Acl::capture(acl)}?;
    expected.directory_is_noninheriting()?;
    status(unsafe{SetSecurityInfo(file.as_raw_handle(),SE_FILE_OBJECT,
        DACL_SECURITY_INFORMATION|PROTECTED_DACL_SECURITY_INFORMATION,
        ptr::null_mut(),ptr::null_mut(),acl,ptr::null_mut())})?;
    if Acl::read(&file)?!=expected{return Err(denied("Fixture protected DACL verification failed"))}
    Ok(())
}

pub(super) fn tree_snapshot(roots:&[PathBuf],journal:&Path,allow_inherited:bool)->io::Result<Vec<(PathBuf,u16,Vec<u8>)>>{
    let (_,pinned)=collect_tree(roots,journal,allow_inherited)?;
    Ok(pinned.into_iter().map(|p|(p.path,if allow_inherited{p.inheritance}else{p.inheritance&0x1000},p.acl.0)).collect())
}
// Disposable fixture only: demonstrate the documented one-way upgrade
// before taking the baseline. Do not normalize user projects to gain access.
pub(super) fn fixture_prepare_auto_inherited(path:&Path)->io::Result<()>{
    let path=path.canonicalize()?;
    let file=open_object_scoped(&path,fs::metadata(&path)?.is_dir(),true)?;
    let (before,flags)=Acl::read_state(&file,true)?;
    if flags&0x0500==0x0400{return Ok(())}
    before.write_dacl(&file)?;
    let (after,actual)=Acl::read_state(&file,true)?;
    if before!=after||flags&0x1000!=actual&0x1000||actual&0x0500!=0x0400{
        return Err(io::Error::new(io::ErrorKind::PermissionDenied,format!("Fixture auto-inheritance preparation changed ACEs/protection or did not stabilize: {path:?}, {flags:#06x} -> {actual:#06x}")))
    }
    Ok(())
}
pub(super) fn fixture_object_snapshot(path:&Path)->io::Result<(u16,Vec<u8>)>{
    let (acl,inheritance)=Acl::read_state(&open_object(&path.canonicalize()?,fs::metadata(path)?.is_dir())?,true)?;
    Ok((inheritance,acl.0))
}


#[test]
fn windows_appcontainer_foundation_restart_gate(){
    assert!(require_uptime_reset(100_000,100_000).is_err());
    assert!(require_uptime_reset(100_000,101_000).is_err());
    assert!(require_uptime_reset(100_000,99_001).is_err());
    assert!(require_uptime_reset(100_000,99_000).is_ok());
    assert!(require_uptime_reset(100_000,10_000).is_ok());
    assert!(require_uptime_reset(0,u64::MAX).is_err());
    // A long delay between reboot and startup can make the new uptime
    // exceed the old one; the gate must remain inconclusive.
    assert!(require_uptime_reset(10_000,100_000).is_err());
    let first=boot_uptime_ms();
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(boot_uptime_ms()>=first);
}


// Test-only mandatory-integrity recovery experiment. A label is separate
// from the DACL and must not be restored by guessing a default level.
// Restrict this experiment to one pinned regular file with an explicit
// simple medium/no-write-up label. No directory inheritance or workload
// is involved. Recovery is called only after the grant-only child exits.
fn open_label_fixture(path:&Path)->io::Result<File>{
    if path.canonicalize()?!=path{return Err(denied("Label fixture target is not canonical"))}
    // READ_CONTROL | WRITE_OWNER | FILE_READ_ATTRIBUTES.
    let f=OpenOptions::new().access_mode(0x000a0080).share_mode(3)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    identity(&f)?;
    Ok(f)
}
fn read_label_fixture(file:&File)->io::Result<Acl>{
    use windows_sys::Win32::Security::LABEL_SECURITY_INFORMATION;
    let mut label=ptr::null_mut();
    let mut sd=ptr::null_mut();
    status(unsafe{GetSecurityInfo(file.as_raw_handle(),SE_FILE_OBJECT,LABEL_SECURITY_INFORMATION,
        ptr::null_mut(),ptr::null_mut(),ptr::null_mut(),&mut label,&mut sd)})?;
    let _sd=Local(sd);
    unsafe{Acl::capture(label)}
}
fn label_fixture_sddl(text:&str)->io::Result<Acl>{
    use windows_sys::Win32::Security::GetSecurityDescriptorSacl;
    let wide=text.encode_utf16().chain(std::iter::once(0)).collect::<Vec<_>>();
    let mut sd=ptr::null_mut();
    if unsafe{ConvertStringSecurityDescriptorToSecurityDescriptorW(wide.as_ptr(),1,&mut sd,ptr::null_mut())}==0{
        return Err(io::Error::last_os_error())
    }
    let _sd=Local(sd);
    let mut present=0;
    let mut defaulted=0;
    let mut label=ptr::null_mut();
    if unsafe{GetSecurityDescriptorSacl(sd,&mut present,&mut label,&mut defaulted)}==0{
        return Err(io::Error::last_os_error())
    }
    if present==0{return Err(denied("Fixture label missing"))}
    unsafe{Acl::capture(label)}
}
fn write_label_fixture(file:&File,label:&Acl)->io::Result<()>{
    use windows_sys::Win32::Security::LABEL_SECURITY_INFORMATION;
    let mut words=label.aligned()?;
    // Only the label is requested. Never write the audit SACL, DACL, owner
    // or group in this experiment.
    status(unsafe{SetSecurityInfo(file.as_raw_handle(),SE_FILE_OBJECT,LABEL_SECURITY_INFORMATION,
        ptr::null_mut(),ptr::null_mut(),ptr::null_mut(),words.as_mut_ptr().cast())})?;
    if read_label_fixture(file)?!=*label{return Err(denied("Integrity label readback differs"))}
    Ok(())
}
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct LabelFixtureRecord{
    version:u32,identity:Identity,before:Acl,after:Acl,dacl:Acl,inheritance:u16,
}
fn grant_label_fixture(path:&Path,journal:&Path)->io::Result<()>{
    let lock=JournalLock::acquire(journal)?;
    let file=open_label_fixture(path)?;
    let before=read_label_fixture(&file)?;
    let expected=label_fixture_sddl("S:(ML;;NW;;;ME)")?;
    if before!=expected{return Err(denied("Unsupported original label; no mutation applied"))}
    let after=label_fixture_sddl("S:(ML;;NW;;;LW)")?;
    let (dacl,inheritance)=Acl::read_state(&file,true)?;
    let record=LabelFixtureRecord{version:1,identity:identity(&file)?,before,after,dacl,inheritance};
    let encoded=serde_json::to_vec(&record).map_err(io::Error::other)?;
    lock.publish(&encoded)?;
    if identity(&file)?!=record.identity||read_label_fixture(&file)?!=record.before||
        Acl::read_state(&file,true)?!=(record.dacl.clone(),record.inheritance){
        return Err(denied("Fixture changed before label write"))
    }
    write_label_fixture(&file,&record.after)?;
    if Acl::read_state(&file,true)?!=(record.dacl,record.inheritance){
        return Err(denied("Label write changed DACL"))
    }
    Ok(())
}
fn recover_label_fixture_after_grant_only_exit(path:&Path,journal:&Path)->io::Result<()>{
    let lock=JournalLock::acquire(journal)?;
    let record:LabelFixtureRecord=serde_json::from_slice(&load_data(&lock.path)?).map_err(io::Error::other)?;
    if record.version!=1||record.before!=label_fixture_sddl("S:(ML;;NW;;;ME)")?||
        record.after!=label_fixture_sddl("S:(ML;;NW;;;LW)")?{
        return Err(denied("Unsupported label journal"))
    }
    record.dacl.aligned()?;
    let file=open_label_fixture(path)?;
    if identity(&file)?!=record.identity||Acl::read_state(&file,true)?!=(record.dacl.clone(),record.inheritance){
        return Err(denied("Label recovery object or DACL changed"))
    }
    let current=read_label_fixture(&file)?;
    if current==record.after{write_label_fixture(&file,&record.before)?;}
    else if current!=record.before{return Err(denied("Integrity label independently changed"))}
    if read_label_fixture(&file)?!=record.before||Acl::read_state(&file,true)?!=(record.dacl,record.inheritance){
        return Err(denied("Label restoration verification failed"))
    }
    fs::remove_file(&lock.path)
}
#[test]
#[ignore="fixed grant-only host fixture; exits without destructors"]
fn windows_label_grant_only_child(){
    let path=PathBuf::from(std::env::var_os("LYRA_LABEL_TARGET").unwrap());
    let journal=PathBuf::from(std::env::var_os("LYRA_LABEL_JOURNAL").unwrap());
    grant_label_fixture(&path,&journal).unwrap();
    std::process::exit(77);
}
#[test]
fn windows_appcontainer_foundation_integrity_label_recovery(){
    let temp=tempfile::tempdir().unwrap();
    let path=temp.path().join("original.txt");
    let other=temp.path().join("outside.txt");
    let journal=temp.path().join("label.json");
    fs::write(&path,b"original").unwrap();
    fs::write(&other,b"outside").unwrap();
    let path=path.canonicalize().unwrap();
    let other=other.canonicalize().unwrap();
    let medium=label_fixture_sddl("S:(ML;;NW;;;ME)").unwrap();
    let low=label_fixture_sddl("S:(ML;;NW;;;LW)").unwrap();
    // Establish the exact explicit label only on disposable fixtures.
    for p in [&path,&other]{write_label_fixture(&open_label_fixture(p).unwrap(),&medium).unwrap();}
    let baseline=fixture_object_snapshot(&path).unwrap();
    let outside_baseline=fixture_object_snapshot(&other).unwrap();
    let result=std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored","--exact","windows_acl_recovery::windows_label_grant_only_child","--test-threads=1"])
        .env("LYRA_LABEL_TARGET",&path).env("LYRA_LABEL_JOURNAL",&journal).output().unwrap();
    assert_eq!(result.status.code(),Some(77),"label fixture: {}; {}",
        String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    assert!(journal.is_file());
    assert_eq!(read_label_fixture(&open_label_fixture(&path).unwrap()).unwrap(),low);
    assert_eq!(fixture_object_snapshot(&path).unwrap(),baseline);
    let saved=fs::read(&journal).unwrap();
    // An unsupported label or replaced object must not be overwritten.
    let different=label_fixture_sddl("S:(ML;;NWNR;;;LW)").unwrap();
    write_label_fixture(&open_label_fixture(&path).unwrap(),&different).unwrap();
    assert!(recover_label_fixture_after_grant_only_exit(&path,&journal).is_err());
    assert_eq!(fs::read(&journal).unwrap(),saved);
    assert_eq!(read_label_fixture(&open_label_fixture(&path).unwrap()).unwrap(),different);
    write_label_fixture(&open_label_fixture(&path).unwrap(),&low).unwrap();
    let moved=temp.path().join("moved.txt");
    fs::rename(&path,&moved).unwrap();
    fs::write(&path,b"replacement").unwrap();
    write_label_fixture(&open_label_fixture(&path).unwrap(),&medium).unwrap();
    assert!(recover_label_fixture_after_grant_only_exit(&path,&journal).is_err());
    assert_eq!(fs::read(&path).unwrap(),b"replacement");
    assert_eq!(fs::read(&journal).unwrap(),saved);
    fs::remove_file(&path).unwrap();
    fs::rename(&moved,&path).unwrap();
    recover_label_fixture_after_grant_only_exit(&path,&journal).unwrap();
    assert!(!journal.exists());
    assert_eq!(read_label_fixture(&open_label_fixture(&path).unwrap()).unwrap(),medium);
    assert_eq!(fixture_object_snapshot(&path).unwrap(),baseline);
    // Crash after restoration but before journal removal: repeat safely.
    fs::write(&journal,&saved).unwrap();
    recover_label_fixture_after_grant_only_exit(&path,&journal).unwrap();
    assert!(!journal.exists());
    assert_eq!(fs::read(&path).unwrap(),b"original");
    assert_eq!(fs::read(&other).unwrap(),b"outside");
    assert_eq!(read_label_fixture(&open_label_fixture(&other).unwrap()).unwrap(),medium);
    assert_eq!(fixture_object_snapshot(&other).unwrap(),outside_baseline);
}


// Test-only combined single-file grant. A single journal precedes both
// security writes. A crash after either write must remain recoverable.
// This deliberately excludes directory inheritance, deletion, replacement,
// implicit integrity labels and any live workload during crash recovery.
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct CombinedFixtureRecord{
    version:u32,identity:Identity,sid:String,
    dacl_before:Acl,dacl_after:Acl,inheritance:u16,
    label_before:Acl,label_after:Acl,
}
fn open_combined_fixture(path:&Path)->io::Result<File>{open_combined_object_fixture(path,false)}
fn open_combined_object_fixture(path:&Path,directory:bool)->io::Result<File>{
    if path.canonicalize()?!=path{return Err(denied("Combined fixture target is not canonical"))}
    // READ_CONTROL | WRITE_DAC | WRITE_OWNER | FILE_READ_ATTRIBUTES.
    let f=OpenOptions::new().access_mode(0x000e0080).share_mode(3)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT|if directory{FILE_FLAG_BACKUP_SEMANTICS}else{0}).open(path)?;
    object_identity(&f,directory)?;
    Ok(f)
}
fn combined_fixture_acl(before:&Acl,sid_text:&str)->io::Result<Acl>{combined_object_fixture_acl(before,sid_text,false)}
fn combined_object_fixture_acl(before:&Acl,sid_text:&str,directory:bool)->io::Result<Acl>{
    combined_object_fixture_acl_with_rename(before,sid_text,directory,false)
}
fn combined_object_fixture_acl_with_rename(before:&Acl,sid_text:&str,directory:bool,allow_file_rename:bool)->io::Result<Acl>{
    combined_object_fixture_acl_with_delete(before,sid_text,directory,!directory&&allow_file_rename)
}
fn combined_object_fixture_acl_with_delete(before:&Acl,sid_text:&str,directory:bool,allow_delete:bool)->io::Result<Acl>{
    use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_WRITE;
    // Only the fresh AppContainer SID is permitted in this experiment.
    if !sid_text.starts_with("S-1-15-2-")||sid_text=="S-1-15-2-1"||
        sid_text=="S-1-15-2-2"||sid_text.len()>184||
        !sid_text.bytes().all(|b|b.is_ascii_digit()||matches!(b,b'S'|b'-')){
        return Err(denied("Invalid fixture AppContainer SID"))
    }
    let mut sid=ptr::null_mut();
    let wide=sid_text.encode_utf16().chain(std::iter::once(0)).collect::<Vec<_>>();
    if unsafe{ConvertStringSidToSidW(wide.as_ptr(),&mut sid)}==0{return Err(io::Error::last_os_error())}
    let _sid=Local(sid);
    // Directory access includes traversal and add-file/add-subdirectory,
    // but no DELETE, FILE_DELETE_CHILD, WRITE_DAC or WRITE_OWNER. ACEs
    // are explicit and non-inheriting. This is not a runtime escape proof.
    // DELETE permits rename and deletion of the object itself. No
    // FILE_DELETE_CHILD or inheriting ACE is granted. Root grants must
    // never include DELETE; the journal derives this from original paths.
    let mask=FILE_GENERIC_READ|FILE_GENERIC_WRITE|
        (if directory{FILE_GENERIC_EXECUTE}else{0})|(if allow_delete{0x00010000}else{0});
    let after=before.grant_access(sid,mask)?;
    before.verify_single_explicit_grant(&after,mask)?;
    if directory{after.directory_is_noninheriting()?;}
    Ok(after)
}
fn combined_fixture_state(file:&File,r:&CombinedFixtureRecord)->io::Result<u8>{combined_object_fixture_state(file,r,false)}
fn combined_object_fixture_state(file:&File,r:&CombinedFixtureRecord,directory:bool)->io::Result<u8>{
    if object_identity(file,directory)?!=r.identity{return Err(denied("Combined recovery identity changed"))}
    let (dacl,flags)=Acl::read_state(file,false)?;
    if flags!=r.inheritance{return Err(denied("Combined recovery inheritance changed"))}
    let label=read_label_fixture(file)?;
    if dacl==r.dacl_before&&label==r.label_before{Ok(0)}
    else if dacl==r.dacl_after&&label==r.label_before{Ok(1)}
    else if dacl==r.dacl_after&&label==r.label_after{Ok(2)}
    else{Err(denied("Combined recovery security state independently changed"))}
}
fn require_combined_fixture_state(file:&File,r:&CombinedFixtureRecord,state:u8)->io::Result<()>{
    if combined_fixture_state(file,r)?!=state{return Err(denied("Unexpected combined grant phase"))}
    Ok(())
}
fn grant_combined_fixture(path:&Path,lock:&JournalLock,sid:&str,mut after_phase:impl FnMut(u8))->io::Result<()>{
    let file=open_combined_fixture(path)?;
    let (dacl_before,inheritance)=Acl::read_state(&file,false)?;
    let label_before=label_fixture_sddl("S:(ML;;NW;;;ME)")?;
    if read_label_fixture(&file)?!=label_before{return Err(denied("Unsupported original label; no grant applied"))}
    let dacl_after=combined_fixture_acl(&dacl_before,sid)?;
    let r=CombinedFixtureRecord{version:1,identity:identity(&file)?,sid:sid.to_owned(),
        dacl_before,dacl_after,inheritance,label_before,label_after:label_fixture_sddl("S:(ML;;NW;;;LW)")?};
    let encoded=serde_json::to_vec(&r).map_err(io::Error::other)?;
    if encoded.len() as u64>MAX_JOURNAL{return Err(denied("Oversized combined journal"))}
    lock.publish(&encoded)?;
    require_combined_fixture_state(&file,&r,0)?;
    after_phase(0);
    require_combined_fixture_state(&file,&r,0)?;
    r.dacl_after.set(&file)?;
    require_combined_fixture_state(&file,&r,1)?;
    after_phase(1);
    require_combined_fixture_state(&file,&r,1)?;
    write_label_fixture(&file,&r.label_after)?;
    require_combined_fixture_state(&file,&r,2)?;
    after_phase(2);
    Ok(())
}
// Fixture recovery may run only after the known grant-only child exits
// or after the exact sandbox job has been drained. No general crash
// recovery or untrusted journal support is implied by this entry point.
fn recover_combined_fixture(path:&Path,lock:&JournalLock,mut after_phase:impl FnMut(u8))->io::Result<()>{
    let r:CombinedFixtureRecord=serde_json::from_slice(&load_data(&lock.path)?).map_err(io::Error::other)?;
    if r.version!=1||r.label_before!=label_fixture_sddl("S:(ML;;NW;;;ME)")?||
        r.label_after!=label_fixture_sddl("S:(ML;;NW;;;LW)")?||
        r.dacl_after!=combined_fixture_acl(&r.dacl_before,&r.sid)?{
        return Err(denied("Invalid combined recovery journal"))
    }
    let file=open_combined_fixture(path)?;
    let state=combined_fixture_state(&file,&r)?;
    // Restore the integrity boundary before revoking the DACL entry.
    if state==2{
        write_label_fixture(&file,&r.label_before)?;
        require_combined_fixture_state(&file,&r,1)?;
        after_phase(1);
    }
    if state>=1{
        require_combined_fixture_state(&file,&r,1)?;
        r.dacl_before.set(&file)?;
        require_combined_fixture_state(&file,&r,0)?;
        after_phase(0);
    }
    require_combined_fixture_state(&file,&r,0)?;
    fs::remove_file(&lock.path)
}
#[test]
#[ignore="fixed grant-only or restore-only host subprocess, no sandbox launched"]
fn windows_combined_grant_crash_child(){
    let path=PathBuf::from(std::env::var_os("LYRA_COMBINED_TARGET").unwrap());
    let journal=PathBuf::from(std::env::var_os("LYRA_COMBINED_JOURNAL").unwrap());
    let phase=std::env::var("LYRA_COMBINED_PHASE").unwrap().parse::<u8>().unwrap();
    let lock=JournalLock::acquire(&journal).unwrap();
    let interrupt=|current:u8|{if current==phase{std::process::exit(77)}};
    if std::env::var("LYRA_COMBINED_MODE").unwrap()=="grant"{
        let sid=std::env::var("LYRA_COMBINED_SID").unwrap();
        grant_combined_fixture(&path,&lock,&sid,interrupt).unwrap();
    }else{
        recover_combined_fixture(&path,&lock,interrupt).unwrap();
    }
    panic!("Expected simulated interruption");
}
#[test]
fn windows_appcontainer_foundation_combined_grant_recovery(){
    let temp=tempfile::tempdir().unwrap();
    let path=temp.path().join("original.txt");
    let other=temp.path().join("outside.txt");
    let journal=temp.path().join("combined.json");
    fs::write(&path,b"original").unwrap();
    fs::write(&other,b"outside").unwrap();
    let path=path.canonicalize().unwrap();
    let other=other.canonicalize().unwrap();
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let result=std::process::Command::new(system.join(r"System32\whoami.exe")).args(["/user","/fo","csv","/nh"]).output().unwrap();
    assert!(result.status.success());
    let csv=String::from_utf8_lossy(&result.stdout);
    let user=csv.trim().rsplit(',').next().unwrap().trim_matches('"');
    fixture_protect(&path,user).unwrap();
    let medium=label_fixture_sddl("S:(ML;;NW;;;ME)").unwrap();
    write_label_fixture(&open_label_fixture(&path).unwrap(),&medium).unwrap();
    let before=fixture_object_snapshot(&path).unwrap();
    let outside_before=fixture_object_snapshot(&other).unwrap();
    // An unused synthetic package SID is sufficient for the grant-only
    // crash fixture: no process with this SID is ever started.
    let sid="S-1-15-2-184111239-282736421-384873293-489546521-578421311-689321547-781521337";
    let run=|mode:&str,phase:u8|{
        let result=std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored","--exact","windows_acl_recovery::windows_combined_grant_crash_child","--test-threads=1"])
            .env("LYRA_COMBINED_TARGET",&path).env("LYRA_COMBINED_JOURNAL",&journal)
            .env("LYRA_COMBINED_SID",sid).env("LYRA_COMBINED_PHASE",phase.to_string()).env("LYRA_COMBINED_MODE",mode)
            .output().unwrap();
        assert_eq!(result.status.code(),Some(77),"combined {mode} phase {phase}: {}; {}",
            String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
        assert!(journal.is_file());
    };
    let restore=||{
        let lock=JournalLock::acquire(&journal).unwrap();
        recover_combined_fixture(&path,&lock,|_|{}).unwrap();
        assert!(!journal.exists());
        assert_eq!(fixture_object_snapshot(&path).unwrap(),before);
        assert_eq!(read_label_fixture(&open_label_fixture(&path).unwrap()).unwrap(),medium);
    };
    for phase in 0..=2{
        run("grant",phase);
        {
            let lock=JournalLock::acquire(&journal).unwrap();
            let r:CombinedFixtureRecord=serde_json::from_slice(&load_data(&lock.path).unwrap()).unwrap();
            assert_eq!(combined_fixture_state(&open_combined_fixture(&path).unwrap(),&r).unwrap(),phase);
        }
        restore();
    }
    for phase in [1,0]{
        run("grant",2);
        run("restore",phase);
        restore();
    }
    // A foreign label change must preserve the journal and DACL, not
    // trigger a partial rollback of an unrecognized state.
    run("grant",2);
    let saved=fs::read(&journal).unwrap();
    let granted=fixture_object_snapshot(&path).unwrap();
    let different=label_fixture_sddl("S:(ML;;NWNR;;;LW)").unwrap();
    write_label_fixture(&open_label_fixture(&path).unwrap(),&different).unwrap();
    {
        let lock=JournalLock::acquire(&journal).unwrap();
        assert!(recover_combined_fixture(&path,&lock,|_|panic!("Conflict mutated security")).is_err());
    }
    assert_eq!(fs::read(&journal).unwrap(),saved);
    assert_eq!(fixture_object_snapshot(&path).unwrap(),granted);
    assert_eq!(read_label_fixture(&open_label_fixture(&path).unwrap()).unwrap(),different);
    write_label_fixture(&open_label_fixture(&path).unwrap(),&label_fixture_sddl("S:(ML;;NW;;;LW)").unwrap()).unwrap();
    restore();
    assert_eq!(fs::read(&path).unwrap(),b"original");
    assert_eq!(fs::read(&other).unwrap(),b"outside");
    assert_eq!(fixture_object_snapshot(&other).unwrap(),outside_before);
}


// Test-only multi-root manifest: existing regular files and optionally
// directories get explicit, non-inheriting combined grants.
// The whole tree is captured before publishing one journal. No sandbox
// workload runs, and recovery requires exactly the original tree.
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct CombinedTreeFixtureRecord{
    version:u32,roots:Vec<PathBuf>,sid:String,writable_directories:bool,
    #[serde(default)]
    allow_file_rename:bool,
    #[serde(default)]
    allow_directory_rename:bool,
    entries:Vec<CombinedTreeFixtureEntry>,
}
#[derive(Serialize,Deserialize)]
#[serde(tag="kind",rename_all="snake_case",deny_unknown_fields)]
enum CombinedTreeFixtureEntry{
    Directory{path:PathBuf,identity:Identity,dacl:Acl,inheritance:u16},
    Granted{path:PathBuf,directory:bool,grant:CombinedFixtureRecord},
}
impl CombinedTreeFixtureEntry{
    fn path(&self)->&Path{
        match self{Self::Directory{path,..}|Self::Granted{path,..}=>path}
    }
    fn identity(&self)->&Identity{
        match self{Self::Directory{identity,..}=>identity,Self::Granted{grant,..}=>&grant.identity}
    }
}
fn combined_tree_fixture_manifest(roots:&[PathBuf],lock:&JournalLock,sid:&str,writable_directories:bool,allow_file_rename:bool,allow_directory_rename:bool)->io::Result<CombinedTreeFixtureRecord>{
    let (roots,pinned)=collect_tree(roots,&lock.path,false)?;
    let medium=label_fixture_sddl("S:(ML;;NW;;;ME)")?;
    let low=label_fixture_sddl("S:(ML;;NW;;;LW)")?;
    let mut entries=Vec::new();
    for p in &pinned{
        if p.directory&&!writable_directories{
            entries.push(CombinedTreeFixtureEntry::Directory{path:p.path.clone(),identity:p.identity.clone(),
                dacl:p.acl.clone(),inheritance:p.inheritance});
        }else{
            let file=open_combined_object_fixture(&p.path,p.directory)?;
            if object_identity(&file,p.directory)?!=p.identity||Acl::read_state(&file,false)?!=(p.acl.clone(),p.inheritance)||
                read_label_fixture(&file)?!=medium{
                return Err(denied("Unsupported or changed file in combined tree manifest"))
            }
            let grant=CombinedFixtureRecord{version:1,identity:p.identity.clone(),sid:sid.to_owned(),
                dacl_before:p.acl.clone(),dacl_after:combined_object_fixture_acl_with_delete(&p.acl,sid,p.directory,
                    if p.directory{allow_directory_rename&&!roots.contains(&p.path)}else{allow_file_rename})?,inheritance:p.inheritance,
                label_before:medium.clone(),label_after:low.clone()};
            entries.push(CombinedTreeFixtureEntry::Granted{path:p.path.clone(),directory:p.directory,grant});
        }
    }
    if !entries.iter().any(|e|matches!(e,CombinedTreeFixtureEntry::Granted{directory:false,..})){
        return Err(denied("Combined tree fixture requires existing regular files"))
    }
    Ok(CombinedTreeFixtureRecord{version:2,roots,sid:sid.to_owned(),writable_directories,allow_file_rename,allow_directory_rename,entries})
}
struct CombinedTreeFixturePins{
    tree:Vec<Pinned>,
    files:Vec<Option<File>>,
}
impl CombinedTreeFixturePins{
    fn open(roots:&[PathBuf],lock:&JournalLock,r:&CombinedTreeFixtureRecord)->io::Result<Self>{
        Self::open_excluding_fixture_outputs(roots,lock,r,&[])
    }
    fn open_excluding_fixture_outputs(roots:&[PathBuf],lock:&JournalLock,r:&CombinedTreeFixtureRecord,outputs:&[PathBuf])->io::Result<Self>{
        Self::open_with_relocations(roots,lock,r,outputs,false)
    }
    fn open_with_relocations(roots:&[PathBuf],lock:&JournalLock,r:&CombinedTreeFixtureRecord,outputs:&[PathBuf],relocations:bool)->io::Result<Self>{
        let (actual,mut tree)=collect_tree_excluding_fixture_outputs(roots,&lock.path,false,outputs)?;
        if r.version!=2||r.roots!=actual||r.entries.len()!=tree.len(){
            return Err(denied("Combined recovery tree manifest changed"))
        }
        if relocations{
            if !r.allow_file_rename||!r.writable_directories{
                return Err(denied("Unsupported relocation recovery mode"))
            }
            // Preserve original journal order for the recovery phase
            // invariant. Every original identity must appear exactly once.
            // Missing/deleted objects, replacements and unlisted entries
            // are conflicts, not evidence that a grant can be discarded.
            for p in &tree{
                let e=r.entries.iter().find(|e|e.identity()==&p.identity)
                    .ok_or_else(||denied("Unknown object in relocation recovery"))?;
                if p.path.as_path()!=e.path()&&((p.directory&&(!r.allow_directory_rename||r.roots.iter().any(|root|root.as_path()==e.path())))||
                    r.entries.iter().any(|old|crate::path_key(old.path())==crate::path_key(&p.path))){
                    return Err(denied("Unsupported directory relocation or occupied original path"))
                }
                // Root identity and location must agree even if another
                // original directory was moved into an approved root.
                if r.roots.contains(&p.path)&&p.path.as_path()!=e.path(){
                    return Err(denied("Original fixture root replaced"))
                }
            }
            tree.sort_by_key(|p|r.entries.iter().position(|e|e.identity()==&p.identity).unwrap_or(usize::MAX));
        }
        let medium=label_fixture_sddl("S:(ML;;NW;;;ME)")?;
        let low=label_fixture_sddl("S:(ML;;NW;;;LW)")?;
        let mut files=Vec::new();
        for (p,e) in tree.iter().zip(&r.entries){
            if p.path.as_path()!=e.path()&&(!relocations||(p.directory&&!r.allow_directory_rename)){return Err(denied("Combined recovery tree paths changed"))}
            match e{
                CombinedTreeFixtureEntry::Directory{identity,dacl,inheritance,..}=>{
                    if r.writable_directories||!p.directory||p.identity!=*identity||p.acl!=*dacl||p.inheritance!=*inheritance{
                        return Err(denied("Combined recovery directory changed"))
                    }
                    files.push(None);
                }
                CombinedTreeFixtureEntry::Granted{directory,grant,..}=>{
                    if p.directory!=*directory||(*directory&&!r.writable_directories)||p.identity!=grant.identity||grant.version!=1||grant.sid!=r.sid||
                        grant.label_before!=medium||grant.label_after!=low||
                        grant.dacl_after!=combined_object_fixture_acl_with_delete(&grant.dacl_before,&r.sid,*directory,
                            if *directory{r.allow_directory_rename&&!r.roots.iter().any(|root|root.as_path()==e.path())}else{r.allow_file_rename})?{
                        return Err(denied("Invalid combined tree object record or replaced object"))
                    }
                    let file=open_combined_object_fixture(&p.path,*directory)?;
                    combined_object_fixture_state(&file,grant,*directory)?;
                    files.push(Some(file));
                }
            }
        }
        let pins=Self{tree,files};
        pins.states(r)?;
        Ok(pins)
    }
    fn states(&self,r:&CombinedTreeFixtureRecord)->io::Result<Vec<u8>>{
        let mut states=Vec::new();
        let mut last=2;
        let mut partial=false;
        for ((p,file),e) in self.tree.iter().zip(&self.files).zip(&r.entries){
            match (e,file){
                (CombinedTreeFixtureEntry::Directory{identity,dacl,inheritance,..},None)=>{
                    if object_identity(&p.file,true)?!=*identity||
                        Acl::read_state(&p.file,false)?!=(dacl.clone(),*inheritance){
                        return Err(denied("Combined tree directory independently changed"))
                    }
                }
                (CombinedTreeFixtureEntry::Granted{directory,grant,..},Some(file))=>{
                    let state=combined_object_fixture_state(file,grant,*directory)?;
                    // Both grant and reverse-order recovery produce a
                    // fully granted prefix, at most one partial file,
                    // and an unchanged suffix. Reject any other pattern.
                    if state>last||(state==1&&partial){return Err(denied("Invalid combined tree grant sequence"))}
                    partial|=state==1;
                    last=state;
                    states.push(state);
                }
                _=>return Err(denied("Invalid combined tree pin")),
            }
        }
        if states.is_empty(){return Err(denied("Empty combined tree file manifest"))}
        Ok(states)
    }
    fn require(&self,r:&CombinedTreeFixtureRecord,expected:&[u8])->io::Result<()>{
        if self.states(r)?!=expected{return Err(denied("Combined tree state changed"))}
        Ok(())
    }
}
fn grant_combined_tree_fixture(roots:&[PathBuf],lock:&JournalLock,sid:&str,writable_directories:bool,after_step:impl FnMut(usize))->io::Result<()>{
    grant_combined_tree_fixture_with_rename(roots,lock,sid,writable_directories,false,after_step)
}
fn grant_combined_tree_fixture_with_rename(roots:&[PathBuf],lock:&JournalLock,sid:&str,writable_directories:bool,allow_file_rename:bool,after_step:impl FnMut(usize))->io::Result<()>{
    grant_combined_tree_fixture_with_directory_rename(roots,lock,sid,writable_directories,allow_file_rename,false,after_step)
}
fn grant_combined_tree_fixture_with_directory_rename(roots:&[PathBuf],lock:&JournalLock,sid:&str,writable_directories:bool,allow_file_rename:bool,allow_directory_rename:bool,mut after_step:impl FnMut(usize))->io::Result<()>{
    let r=combined_tree_fixture_manifest(roots,lock,sid,writable_directories,allow_file_rename,allow_directory_rename)?;
    let pins=CombinedTreeFixturePins::open(roots,lock,&r)?;
    let mut states=vec![0;pins.states(&r)?.len()];
    pins.require(&r,&states)?;
    let encoded=serde_json::to_vec(&r).map_err(io::Error::other)?;
    if encoded.len() as u64>MAX_JOURNAL{return Err(denied("Oversized combined tree journal"))}
    lock.publish(&encoded)?;
    after_step(0);
    let mut index=0;
    for (entry,file) in r.entries.iter().zip(&pins.files){
        if let (CombinedTreeFixtureEntry::Granted{grant,..},Some(file))=(entry,file){
            pins.require(&r,&states)?;
            grant.dacl_after.set(file)?;
            states[index]=1;
            pins.require(&r,&states)?;
            after_step(index*2+1);
            pins.require(&r,&states)?;
            write_label_fixture(file,&grant.label_after)?;
            states[index]=2;
            pins.require(&r,&states)?;
            after_step(index*2+2);
            index+=1;
        }
    }
    Ok(())
}
fn recover_combined_tree_fixture(roots:&[PathBuf],lock:&JournalLock,after_step:impl FnMut(usize))->io::Result<()>{
    recover_combined_tree_excluding_fixture_outputs(roots,lock,&[],true,after_step)
}
fn recover_combined_tree_excluding_fixture_outputs(roots:&[PathBuf],lock:&JournalLock,outputs:&[PathBuf],remove_journal:bool,after_step:impl FnMut(usize))->io::Result<()>{
    recover_combined_tree_fixture_mode(roots,lock,outputs,remove_journal,false,after_step)
}
fn recover_combined_tree_fixture_mode(roots:&[PathBuf],lock:&JournalLock,outputs:&[PathBuf],remove_journal:bool,relocations:bool,after_step:impl FnMut(usize))->io::Result<()>{
    let r:CombinedTreeFixtureRecord=serde_json::from_slice(&load_data(&lock.path)?).map_err(io::Error::other)?;
    recover_combined_tree_record_fixture(roots,lock,&r,outputs,remove_journal,relocations,after_step)
}
fn recover_combined_tree_record_fixture(roots:&[PathBuf],lock:&JournalLock,r:&CombinedTreeFixtureRecord,outputs:&[PathBuf],remove_journal:bool,relocations:bool,mut after_step:impl FnMut(usize))->io::Result<()>{
    let pins=CombinedTreeFixturePins::open_with_relocations(roots,lock,r,outputs,relocations)?;
    // Validate every object before changing any of them. A conflict at
    // the end of the manifest cannot cause a partial rollback at its start.
    let mut states=pins.states(r)?;
    let mut index=states.len();
    let mut step=0;
    for (entry,file) in r.entries.iter().zip(&pins.files).rev(){
        if let (CombinedTreeFixtureEntry::Granted{grant,..},Some(file))=(entry,file){
            index-=1;
            if states[index]==2{
                pins.require(r,&states)?;
                write_label_fixture(file,&grant.label_before)?;
                states[index]=1;
                pins.require(r,&states)?;
                step+=1;
                after_step(step);
            }
            if states[index]==1{
                pins.require(r,&states)?;
                grant.dacl_before.set(file)?;
                states[index]=0;
                pins.require(r,&states)?;
                step+=1;
                after_step(step);
            }
        }
    }
    pins.require(r,&states)?;
    if states.iter().any(|s|*s!=0){return Err(denied("Combined tree restoration incomplete"))}
    // Re-enumerate to catch a changed manifest before deleting the journal.
    // This is not a lock against independent directory insertions.
    drop(pins);
    let final_pins=CombinedTreeFixturePins::open_with_relocations(roots,lock,r,outputs,relocations)?;
    final_pins.require(r,&states)?;
    if remove_journal{fs::remove_file(&lock.path)?;}
    Ok(())
}
#[test]
#[ignore="fixed grant-only/restore-only multi-root host subprocess"]
fn windows_combined_tree_fixture_crash_child(){
    let roots=[PathBuf::from(std::env::var_os("LYRA_COMBINED_ROOT_A").unwrap()),
        PathBuf::from(std::env::var_os("LYRA_COMBINED_ROOT_B").unwrap())];
    let journal=PathBuf::from(std::env::var_os("LYRA_COMBINED_TREE_JOURNAL").unwrap());
    let phase=std::env::var("LYRA_COMBINED_TREE_PHASE").unwrap().parse::<usize>().unwrap();
    let lock=JournalLock::acquire(&journal).unwrap();
    let interrupt=|current:usize|{if current==phase{std::process::exit(77)}};
    if std::env::var("LYRA_COMBINED_TREE_MODE").unwrap()=="grant"{
        let sid=std::env::var("LYRA_COMBINED_TREE_SID").unwrap();
        let writable_directories=std::env::var("LYRA_COMBINED_TREE_DIRECTORIES").unwrap()=="1";
        grant_combined_tree_fixture(&roots,&lock,&sid,writable_directories,interrupt).unwrap();
    }else{
        recover_combined_tree_fixture(&roots,&lock,interrupt).unwrap();
    }
    panic!("Expected simulated interruption");
}
#[test]
fn windows_appcontainer_foundation_combined_multi_root_recovery(){
    combined_multi_root_recovery_fixture(false);
}
#[test]
fn windows_appcontainer_foundation_combined_directory_recovery(){
    combined_multi_root_recovery_fixture(true);
}
fn combined_multi_root_recovery_fixture(writable_directories:bool){
    let temp=tempfile::tempdir().unwrap();
    let first=temp.path().join("first");
    let second=temp.path().join("second");
    let nested=second.join("nested");
    for dir in [&first,&second,&nested]{fs::create_dir(dir).unwrap();}
    let paths=[first.join("a.txt"),second.join("b.txt"),nested.join("c.txt")];
    for (i,p) in paths.iter().enumerate(){fs::write(p,format!("original {i}")).unwrap();}
    let other=temp.path().join("outside.txt");
    fs::write(&other,b"outside").unwrap();
    // The host journal must be in a disjoint directory, not an ancestor
    // of either approved root. Keep the existing overlap guard intact.
    let journal_dir=temp.path().join("host-journal");
    fs::create_dir(&journal_dir).unwrap();
    let journal=journal_dir.join("combined-tree.json");
    let system=PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let result=std::process::Command::new(system.join(r"System32\whoami.exe")).args(["/user","/fo","csv","/nh"]).output().unwrap();
    assert!(result.status.success());
    let csv=String::from_utf8_lossy(&result.stdout);
    let user=csv.trim().rsplit(',').next().unwrap().trim_matches('"');
    // Protect descendants before their parents, as in the existing strict
    // tree fixture. Removing a parent's inheritable ACEs first can revoke
    // the host's inherited access to children before they are prepared.
    let paths=paths.map(|p|p.canonicalize().unwrap());
    let roots=[first.canonicalize().unwrap(),second.canonicalize().unwrap()];
    let medium=label_fixture_sddl("S:(ML;;NW;;;ME)").unwrap();
    let low=label_fixture_sddl("S:(ML;;NW;;;LW)").unwrap();
    for p in &paths{
        fixture_protect(p,user).unwrap_or_else(|e|panic!("Prepare protected fixture file {p:?}: {e}"));
        write_label_fixture(&open_label_fixture(p).unwrap(),&medium).unwrap();
    }
    for dir in [&nested,&first,&second]{
        fixture_protect(dir,user).unwrap_or_else(|e|panic!("Prepare protected fixture directory {dir:?}: {e}"));
        if writable_directories{
            let file=open_combined_object_fixture(&dir.canonicalize().unwrap(),true).unwrap();
            write_label_fixture(&file,&medium).unwrap_or_else(|e|panic!("Prepare directory label {dir:?}: {e}"));
        }
    }
    let directories=[first.canonicalize().unwrap(),second.canonicalize().unwrap(),nested.canonicalize().unwrap()];
    let count=if writable_directories{6}else{3};
    let max_phase=count*2;
    let before=tree_snapshot(&roots,&journal,false).unwrap();
    let outside_before=fixture_object_snapshot(&other).unwrap();
    let sid="S-1-15-2-184111239-282736421-384873293-489546521-578421311-689321547-781521337";
    let run=|mode:&str,phase:usize|{
        let result=std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored","--exact","windows_acl_recovery::windows_combined_tree_fixture_crash_child","--test-threads=1"])
            .env("LYRA_COMBINED_ROOT_A",&roots[0]).env("LYRA_COMBINED_ROOT_B",&roots[1])
            .env("LYRA_COMBINED_TREE_JOURNAL",&journal).env("LYRA_COMBINED_TREE_MODE",mode)
            .env("LYRA_COMBINED_TREE_PHASE",phase.to_string()).env("LYRA_COMBINED_TREE_SID",sid)
            .env("LYRA_COMBINED_TREE_DIRECTORIES",if writable_directories{"1"}else{"0"})
            .output().unwrap();
        assert_eq!(result.status.code(),Some(77),"combined tree {mode} phase {phase}: {}; {}",
            String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
        assert!(journal.is_file());
    };
    let restore=||{
        let lock=JournalLock::acquire(&journal).unwrap();
        recover_combined_tree_fixture(&roots,&lock,|_|{}).unwrap();
        assert!(!journal.exists());
        assert_eq!(tree_snapshot(&roots,&journal,false).unwrap(),before);
        for p in &paths{assert_eq!(read_label_fixture(&open_label_fixture(p).unwrap()).unwrap(),medium);}
        if writable_directories{
            for p in &directories{assert_eq!(read_label_fixture(&open_combined_object_fixture(p,true).unwrap()).unwrap(),medium);}
        }
    };
    for phase in 0..=max_phase{
        run("grant",phase);
        {
            let lock=JournalLock::acquire(&journal).unwrap();
            let r:CombinedTreeFixtureRecord=serde_json::from_slice(&load_data(&lock.path).unwrap()).unwrap();
            let pins=CombinedTreeFixturePins::open(&roots,&lock,&r).unwrap();
            let expected:Vec<u8>=(0..count).map(|i|phase.saturating_sub(i*2).min(2) as u8).collect();
            assert_eq!(pins.states(&r).unwrap(),expected);
        }
        restore();
    }
    for phase in [1,3,max_phase]{
        run("grant",max_phase);
        run("restore",phase);
        restore();
    }
    run("grant",max_phase);
    if writable_directories{
        for p in &directories{assert_eq!(read_label_fixture(&open_combined_object_fixture(p,true).unwrap()).unwrap(),low);}
    }
    let saved=fs::read(&journal).unwrap();
    let granted=tree_snapshot(&roots,&journal,false).unwrap();
    let different=label_fixture_sddl("S:(ML;;NWNR;;;LW)").unwrap();
    write_label_fixture(&open_label_fixture(&paths[2]).unwrap(),&different).unwrap();
    let reject=||{
        let lock=JournalLock::acquire(&journal).unwrap();
        assert!(recover_combined_tree_fixture(&roots,&lock,|_|panic!("Conflict caused partial restoration")).is_err());
        assert_eq!(fs::read(&journal).unwrap(),saved);
    };
    reject();
    assert_eq!(tree_snapshot(&roots,&journal,false).unwrap(),granted);
    for p in &paths[..2]{assert_eq!(read_label_fixture(&open_label_fixture(p).unwrap()).unwrap(),low);}
    assert_eq!(read_label_fixture(&open_label_fixture(&paths[2]).unwrap()).unwrap(),different);
    write_label_fixture(&open_label_fixture(&paths[2]).unwrap(),&low).unwrap();
    // An inserted file must retain the journal, even when it is a
    // valid protected file, rather than silently restoring a subset.
    let extra=roots[1].join("extra.txt");
    fs::write(&extra,b"external").unwrap();
    fixture_protect(&extra,user).unwrap();
    reject();
    fs::remove_file(&extra).unwrap();
    assert_eq!(tree_snapshot(&roots,&journal,false).unwrap(),granted);
    // Replacing an original file with the same contents is a conflict.
    let moved=temp.path().join("moved.txt");
    fs::rename(&paths[1],&moved).unwrap();
    fs::write(&paths[1],b"original 1").unwrap();
    fixture_protect(&paths[1],user).unwrap();
    write_label_fixture(&open_label_fixture(&paths[1]).unwrap(),&medium).unwrap();
    reject();
    fs::remove_file(&paths[1]).unwrap();
    fs::rename(&moved,&paths[1]).unwrap();
    restore();
    for (i,p) in paths.iter().enumerate(){assert_eq!(fs::read(p).unwrap(),format!("original {i}").as_bytes());}
    assert_eq!(fs::read(&other).unwrap(),b"outside");
    assert_eq!(fixture_object_snapshot(&other).unwrap(),outside_before);
}


// Fixture only: the journal lock remains owned by the supervising job
// session until the whole job has drained and recovery has been checked.
// Like TreeLease, Drop deliberately does not attempt recovery.
pub(super) struct CombinedTreeFixtureLease{
    lock:JournalLock,roots:Vec<PathBuf>,
    // Automatic file mode captures all regular files; directory mutation
    // mode captures only supported empty direct-child directories.
    witnesses:Option<Vec<FixtureDeletionWitness>>,
}
impl CombinedTreeFixtureLease{
    pub(super) fn acquire(roots:&[PathBuf],journal:&Path,sid:&str)->io::Result<Self>{
        let lock=JournalLock::acquire(journal)?;
        grant_combined_tree_fixture(roots,&lock,sid,true,|_|{})?;
        Ok(Self{lock,roots:roots.to_vec(),witnesses:None})
    }
    // The test supervisor must establish that its job is empty first.
    pub(super) fn restore_after_job_empty(&self)->io::Result<()>{
        recover_combined_tree_fixture(&self.roots,&self.lock,|_|{})
    }
    // Dedicated fixture only. DELETE on existing files is needed for
    // rename; it is not enabled for ordinary combined job fixtures.
    pub(super) fn acquire_relocation_fixture(roots:&[PathBuf],journal:&Path,sid:&str)->io::Result<Self>{
        let lock=JournalLock::acquire(journal)?;
        grant_combined_tree_fixture_with_rename(roots,&lock,sid,true,true,|_|{})?;
        Ok(Self{lock,roots:roots.to_vec(),witnesses:None})
    }
    pub(super) fn restore_relocated_fixture_after_job_empty(&self)->io::Result<()>{
        recover_combined_tree_fixture_mode(&self.roots,&self.lock,&[],true,true,|_|{})
    }
    // Exclusive disposable fixture only: no independent host writer.
    // Capture all original regular-file identities before launching the job.
    // No model-supplied output paths or deletion claims are trusted.
    pub(super) fn acquire_automatic_fixture(roots:&[PathBuf],journal:&Path,sid:&str)->io::Result<Self>{
        Self::acquire_automatic_fixture_mode(roots,journal,sid,false,false,false)
    }
    pub(super) fn acquire_directory_mutation_fixture(roots:&[PathBuf],journal:&Path,sid:&str)->io::Result<Self>{
        Self::acquire_automatic_fixture_mode(roots,journal,sid,true,false,false)
    }
    // Experimental: use ID-opened, non-inheritable metadata witnesses for
    // regular files. Do not retain path-opened handles beneath movable
    // directories. The existing proven modes are unchanged.
    pub(super) fn acquire_file_id_witness_fixture(roots:&[PathBuf],journal:&Path,sid:&str)->io::Result<Self>{
        Self::acquire_automatic_fixture_mode(roots,journal,sid,true,true,false)
    }
    // Recursive deletion experiment: retain ID-opened witnesses for
    // every original non-root object, including nonempty directories.
    pub(super) fn acquire_recursive_mutation_fixture(roots:&[PathBuf],journal:&Path,sid:&str)->io::Result<Self>{
        Self::acquire_automatic_fixture_mode(roots,journal,sid,true,true,true)
    }
    fn acquire_automatic_fixture_mode(roots:&[PathBuf],journal:&Path,sid:&str,directory_mutations:bool,id_witnesses:bool,id_directory_witnesses:bool)->io::Result<Self>{
        let lock=JournalLock::acquire(journal)?;
        grant_combined_tree_fixture_with_directory_rename(roots,&lock,sid,true,true,directory_mutations,|_|{})?;
        let mut lease=Self{lock,roots:roots.to_vec(),witnesses:None};
        let r:CombinedTreeFixtureRecord=serde_json::from_slice(&load_data(&lease.lock.path)?).map_err(io::Error::other)?;
        let pins=CombinedTreeFixturePins::open(roots,&lease.lock,&r)?;
        if pins.states(&r)?.iter().any(|s|*s!=2){return Err(denied("Automatic fixture not fully granted"))}
        let mut witnesses=Vec::new();
        for entry in &r.entries{
            if let CombinedTreeFixtureEntry::Granted{path,directory,grant}=entry{
                if id_witnesses&&(!*directory||(id_directory_witnesses&&!roots.contains(path))){
                    let root=roots.iter().find(|root|path.starts_with(root))
                        .ok_or_else(||denied("Missing original witness root"))?;
                    let witness=FixtureDeletionWitness::capture_by_id(path,root,&grant.identity,*directory)?;
                    witnesses.push(witness);
                    continue
                }
                if directory_mutations{
                    // NTFS can refuse a directory rename while any handle
                    // below it remains open, even with FILE_SHARE_DELETE.
                    // This fixture tests directory relocation separately
                    // from file deletion. Retain witnesses only for empty
                    // direct children of roots; never pin a descendant of
                    // a potentially relocated nonempty directory.
                    if !*directory||!path.parent().is_some_and(|parent|roots.iter().any(|root|root.as_path()==parent)){
                        continue
                    }
                    if fs::read_dir(path)?.next().is_some(){continue}
                }else if *directory{
                    continue
                }
                let witness=FixtureDeletionWitness::capture_object(path,*directory)?;
                if witness.identity!=grant.identity{return Err(denied("Original witness identity changed"))}
                witnesses.push(witness);
            }
        }
        drop(pins);
        lease.witnesses=Some(witnesses);
        Ok(lease)
    }
}
pub(super) fn fixture_prepare_combined_object(path:&Path,user:&str)->io::Result<()>{
    fixture_protect(path,user)?;
    let path=path.canonicalize()?;
    let file=open_combined_object_fixture(&path,fs::metadata(&path)?.is_dir())?;
    write_label_fixture(&file,&label_fixture_sddl("S:(ML;;NW;;;ME)")?)
}
pub(super) fn fixture_combined_object_snapshot(path:&Path)->io::Result<(u16,Vec<u8>,Vec<u8>)>{
    let path=path.canonicalize()?;
    let file=open_combined_object_fixture(&path,fs::metadata(&path)?.is_dir())?;
    let (acl,flags)=Acl::read_state(&file,false)?;
    Ok((flags,acl.0,read_label_fixture(&file)?.0))
}


// Deliberately limited to known newly created subtrees under an original
// protected fixture directory. These objects have no original descriptor
// to restore. The fixture's declared output policy is its nearest original
// parent's explicit host-only DACL and medium/no-write-up label.
// Never generalize that policy to real projects.
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct NewOutputFixtureEntry{
    path:PathBuf,directory:bool,identity:Identity,
    before:Acl,before_flags:u16,before_label:Option<Acl>,
    desired:Acl,desired_label:Acl,
}
fn read_optional_label_fixture(file:&File)->io::Result<Option<Acl>>{
    use windows_sys::Win32::Security::LABEL_SECURITY_INFORMATION;
    let mut label=ptr::null_mut();
    let mut sd=ptr::null_mut();
    status(unsafe{GetSecurityInfo(file.as_raw_handle(),SE_FILE_OBJECT,LABEL_SECURITY_INFORMATION,
        ptr::null_mut(),ptr::null_mut(),ptr::null_mut(),&mut label,&mut sd)})?;
    let _sd=Local(sd);
    if label.is_null(){return Ok(None)}
    Ok(Some(unsafe{Acl::capture(label)}?))
}
fn verify_output_fixture_identity(file:&File,e:&NewOutputFixtureEntry)->io::Result<()>{
    if object_identity(file,e.directory)?!=e.identity{return Err(denied("New output identity changed"))}
    if e.path.canonicalize()?!=e.path{return Err(denied("New output path changed"))}
    Ok(())
}
// Validate the full new subtree, not just the excluded top-level path.
// No directory may contain an unrecorded child, and all objects remain pinned.
fn verify_output_fixture_manifest(entries:&[NewOutputFixtureEntry],files:&[File])->io::Result<()>{
    if entries.len()!=files.len(){return Err(denied("Invalid new output pins"))}
    for (e,file) in entries.iter().zip(files){
        verify_output_fixture_identity(file,e)?;
        if e.directory{
            let mut expected:Vec<&Path>=entries.iter().filter(|child|child.path.parent()==Some(e.path.as_path()))
                .map(|child|child.path.as_path()).collect();
            expected.sort();
            let mut actual=Vec::new();
            for child in fs::read_dir(&e.path)?{
                if actual.len()>=expected.len(){return Err(denied("New output directory gained an unrecorded child"))}
                actual.push(child?.path());
            }
            actual.sort();
            if !actual.iter().map(|p|p.as_path()).eq(expected.into_iter()){
                return Err(denied("New output subtree changed"))
            }
        }
    }
    Ok(())
}
fn verify_finalized_output_fixture(file:&File,e:&NewOutputFixtureEntry)->io::Result<()>{
    verify_output_fixture_identity(file,e)?;
    if Acl::read(file)?!=e.desired||read_label_fixture(file)?!=e.desired_label{
        return Err(denied("New output permission finalization verification failed"))
    }
    Ok(())
}
impl CombinedTreeFixtureLease{
    // Called only by the fixture session after job accounting reaches zero.
    // The companion journal is diagnostic/write-ahead evidence on failure;
    // a general crash-resume path for new outputs is NOT implemented here.
    // No contents are removed, rewritten, copied or moved.
    pub(super) fn restore_preserving_known_fixture_outputs(&self,paths:&[PathBuf])->io::Result<()>{
        self.restore_fixture_outputs_mode(paths,&[],false)
    }
    // Mixed drained-job fixture: keep known new subtrees, reconcile
    // relocated originals and omit only witnessed zero-link deletions.
    // New subtrees containing moved originals and reused original paths
    // remain conflicts. No crash-resume protocol is claimed.
    pub(super) fn restore_mixed_fixture_after_job_empty(&self,paths:&[PathBuf],deleted:&[&FixtureDeletionWitness])->io::Result<()>{
        self.restore_fixture_outputs_mode(paths,deleted,true)
    }
    fn restore_fixture_outputs_mode(&self,paths:&[PathBuf],deleted:&[&FixtureDeletionWitness],relocations:bool)->io::Result<()>{
        if (!relocations&&paths.is_empty())||paths.len()>8||deleted.len()>8{return Err(denied("Unsupported fixture output/deletion count"))}
        let mut r:CombinedTreeFixtureRecord=serde_json::from_slice(&load_data(&self.lock.path)?).map_err(io::Error::other)?;
        if !r.writable_directories||r.allow_file_rename!=relocations||(!relocations&&!deleted.is_empty()){
            return Err(denied("Fixture journal does not match requested recovery mode"))
        }
        // Keep the published record intact. Validate every deletion
        // witness before considering any output security changes.
        for witness in deleted{
            let index=validate_fixture_deletion(&r,witness)?;
            r.entries.remove(index);
        }
        if paths.is_empty(){
            // The same automatic finalizer also handles no new outputs,
            // including an unchanged tree or a rename/deletion-only job.
            recover_combined_tree_record_fixture(&self.roots,&self.lock,&r,&[],false,relocations,|_|{})?;
            for witness in deleted{witness.require_unlinked()?;}
            return fs::remove_file(&self.lock.path)
        }
        let mut entries:Vec<NewOutputFixtureEntry>=Vec::new();
        let mut files=Vec::new();
        let mut excluded=Vec::new();
        let deadline=std::time::Instant::now()+std::time::Duration::from_secs(15);
        for path in paths{
            // Exact spelling, original parent, and disjoint output roots
            // are mandatory. Never accept an arbitrary path or alias.
            let key=crate::path_key(path);
            if path.canonicalize()?!=*path||r.entries.iter().any(|e|crate::path_key(e.path())==key)||
                deleted.iter().any(|w|crate::paths_overlap(&crate::path_key(&w.path),&key))||
                excluded.iter().any(|p:&PathBuf|crate::paths_overlap(&crate::path_key(p),&key)){
                return Err(denied("Invalid, duplicate or overlapping new output path"))
            }
            let parent=path.parent().ok_or_else(||denied("Missing output parent"))?;
            let desired=r.entries.iter().find_map(|e|match e{
                CombinedTreeFixtureEntry::Granted{path,directory:true,grant} if path.as_path()==parent=>Some(grant.dacl_before.clone()),
                _=>None,
            }).ok_or_else(||denied("Missing original output parent policy"))?;
            let root=self.roots.iter().find(|root|path.starts_with(root)).ok_or_else(||denied("Output outside fixture roots"))?;
            let guard=crate::remote_fs::Root::capture(root)?;
            desired.directory_is_noninheriting()?;
            let mut pending=vec![path.clone()];
            // Collect the entire new subtree before allowing its root to be
            // omitted from the original-object scan. Bound the total count.
            while let Some(p)=pending.pop(){
                if entries.len()+r.entries.len()>=MAX_TREE_OBJECTS||std::time::Instant::now()>=deadline{
                    return Err(denied("New output inspection budget exceeded"))
                }
                let meta=fs::symlink_metadata(&p)?;
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes()&0x400!=0||(!meta.is_dir()&&!meta.is_file()){
                    return Err(denied("New output contains a reparse point or special object"))
                }
                let directory=meta.is_dir();
                let relative=p.strip_prefix(root).map_err(|_|denied("Output outside fixture root"))?;
                guard.check()?;
                guard.resolve(relative,directory)?;
                let file=open_combined_object_fixture(&p,directory)?;
                let identity=object_identity(&file,directory)?;
                if entries.iter().any(|e|e.identity==identity)||r.entries.iter().any(|e|e.identity()==&identity)||
                    deleted.iter().any(|w|w.identity==identity){
                    return Err(denied("New output aliases an original or already recorded object"))
                }
                let (before,before_flags)=Acl::read_state(&file,true)?;
                let e=NewOutputFixtureEntry{path:p.clone(),directory,identity,
                    before,before_flags,before_label:read_optional_label_fixture(&file)?,
                    desired:desired.clone(),desired_label:label_fixture_sddl("S:(ML;;NW;;;ME)")?};
                verify_output_fixture_identity(&file,&e)?;
                entries.push(e);
                files.push(file);
                if directory{
                    for child in fs::read_dir(&p)?{
                        if entries.len()+r.entries.len()+pending.len()>=MAX_TREE_OBJECTS{
                            return Err(denied("New output inspection budget exceeded"))
                        }
                        pending.push(child?.path());
                    }
                }
            }
            guard.check()?;
            excluded.push(path.clone());
        }
        // Children must be protected before changing their parent's
        // descriptor; otherwise Windows could propagate inherited ACEs.
        let mut ordered:Vec<_>=entries.into_iter().zip(files).collect();
        ordered.sort_by(|(a,_),(b,_)|b.path.components().count().cmp(&a.path.components().count())
            .then_with(||a.path.cmp(&b.path)));
        let (entries,files):(Vec<_>,Vec<_>)=ordered.into_iter().unzip();
        verify_output_fixture_manifest(&entries,&files)?;
        // Confirm ALL original objects and all remaining paths before
        // making any security changes to the new outputs.
        let pins=CombinedTreeFixturePins::open_with_relocations(&self.roots,&self.lock,&r,&excluded,relocations)?;
        let states=pins.states(&r)?;
        if states.iter().any(|s|*s!=2){return Err(denied("Expected fully granted original manifest"))}
        let output_journal=self.lock.path.with_file_name("new-outputs.json");
        let output_lock=JournalLock::acquire(&output_journal)?;
        let encoded=serde_json::to_vec(&entries).map_err(io::Error::other)?;
        if encoded.len() as u64>MAX_JOURNAL{return Err(denied("Oversized new output journal"))}
        output_lock.publish(&encoded)?;
        for (file,e) in files.iter().zip(&entries){
            for witness in deleted{witness.require_unlinked()?;}
            pins.require(&r,&states)?;
            verify_output_fixture_manifest(&entries,&files)?;
            if Acl::read_state(file,true)?!=(e.before.clone(),e.before_flags)||
                read_optional_label_fixture(file)?!=e.before_label{
                return Err(denied("New output descriptor changed before finalization"))
            }
            // The new object is a fixture-created output, not an original
            // file whose inheritance may be silently altered. The protected
            // target ACL is an explicit test policy, not a production default.
            let mut acl=e.desired.aligned()?;
            status(unsafe{SetSecurityInfo(file.as_raw_handle(),SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION|PROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),ptr::null_mut(),acl.as_mut_ptr().cast(),ptr::null_mut())})?;
            write_label_fixture(file,&e.desired_label)?;
            verify_finalized_output_fixture(file,e)?;
        }
        pins.require(&r,&states)?;
        verify_output_fixture_manifest(&entries,&files)?;
        drop(pins);
        // Keep both journals until the original and new objects have
        // been checked. Keep new output handles pinned throughout.
        for witness in deleted{witness.require_unlinked()?;}
        recover_combined_tree_record_fixture(&self.roots,&self.lock,&r,&excluded,false,relocations,|_|{})?;
        verify_output_fixture_manifest(&entries,&files)?;
        for (file,e) in files.iter().zip(&entries){verify_finalized_output_fixture(file,e)?;}
        for witness in deleted{witness.require_unlinked()?;}
        fs::remove_file(&self.lock.path)?;
        fs::remove_file(&output_lock.path)
    }
}


// Test-only, non-inheritable host witness for one known original regular
// file. FILE_SHARE_DELETE permits a real sandbox deletion while this
// read-attributes-only handle remains open. Unlike a path lookup, the
// handle continues to refer to the original object after a rename/delete.
// The witness is deliberately not serializable: a host crash loses it.
pub(super) struct FixtureDeletionWitness{
    path:PathBuf,identity:Identity,file:File,directory:bool,
}
impl FixtureDeletionWitness{
    pub(super) fn capture(path:&Path)->io::Result<Self>{Self::capture_object(path,false)}
    fn capture_object(path:&Path,directory:bool)->io::Result<Self>{
        let path=path.canonicalize()?;
        let file=OpenOptions::new().access_mode(0x80).share_mode(7)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT|if directory{FILE_FLAG_BACKUP_SEMANTICS}else{0}).open(&path)?;
        let identity=object_identity(&file,directory)?;
        let witness=Self{path,identity,file,directory};
        if witness.link_count()?!=1{return Err(denied("Expected exactly one original file link"))}
        Ok(witness)
    }
    // Open by the captured file ID while the manifest is pinned and
    // compare the entire original identity before releasing any pins.
    // No volume-wide enumeration, elevation, or inherited host handles.
    fn capture_by_id(path:&Path,root:&Path,expected:&Identity,directory:bool)->io::Result<Self>{
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::{Foundation::INVALID_HANDLE_VALUE,
            Storage::FileSystem::{OpenFileById,FILE_ID_DESCRIPTOR,FileIdType}};
        if path.canonicalize()?!=path{return Err(denied("Noncanonical ID witness path"))}
        let hint=OpenOptions::new().access_mode(0x80).share_mode(7)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS|FILE_FLAG_OPEN_REPARSE_POINT).open(root)?;
        if object_identity(&hint,true)?.volume!=expected.volume{return Err(denied("ID witness volume mismatch"))}
        let mut descriptor=FILE_ID_DESCRIPTOR::default();
        descriptor.dwSize=std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32;
        descriptor.Type=FileIdType;
        descriptor.Anonymous.FileId=(((expected.high as u64)<<32)|expected.low as u64) as i64;
        let handle=unsafe{OpenFileById(hint.as_raw_handle(),&descriptor,0x80,7,ptr::null(),
            FILE_FLAG_OPEN_REPARSE_POINT|FILE_FLAG_BACKUP_SEMANTICS)};
        if handle==INVALID_HANDLE_VALUE{return Err(io::Error::last_os_error())}
        let file=unsafe{File::from_raw_handle(handle)};
        let identity=object_identity(&file,directory)?;
        if &identity!=expected{return Err(denied("ID-open witness did not match original object"))}
        let witness=Self{path:path.to_path_buf(),identity,file,directory};
        if witness.link_count()?!=1{return Err(denied("Expected one link for ID-opened witness"))}
        Ok(witness)
    }
    fn link_count(&self)->io::Result<u32>{
        use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandleEx,FileStandardInfo,FILE_STANDARD_INFO};
        let mut info:FILE_STANDARD_INFO=unsafe{std::mem::zeroed()};
        if unsafe{GetFileInformationByHandleEx(self.file.as_raw_handle(),FileStandardInfo,
            ptr::from_mut(&mut info).cast(),std::mem::size_of::<FILE_STANDARD_INFO>() as u32)}==0{
            return Err(io::Error::last_os_error())
        }
        Ok(info.NumberOfLinks)
    }
    fn require_unlinked(&self)->io::Result<()>{
        // A missing path, a rename or a delete-pending flag alone is
        // insufficient. Require zero remaining links to the pinned file.
        let links=self.link_count()?;
        if links!=0{return Err(io::Error::new(io::ErrorKind::PermissionDenied,format!("Original object still has {links} link(s)")))}
        match fs::symlink_metadata(&self.path){
            Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(()),
            Ok(_)=>Err(denied("Original deletion path was reused")),
            Err(e)=>Err(e),
        }
    }
}
impl CombinedTreeFixtureLease{
    // Only the dedicated live-job fixture calls this after verified job
    // drain. The original journal is never edited to erase a missing
    // entry. The live witness must remain held through final verification.
    pub(super) fn restore_deleted_fixture_after_job_empty(&self,witness:&FixtureDeletionWitness)->io::Result<()>{
        let mut r:CombinedTreeFixtureRecord=serde_json::from_slice(&load_data(&self.lock.path)?).map_err(io::Error::other)?;
        let index=validate_fixture_deletion(&r,witness)?;
        // Filter only the proven unlinked file in memory. All surviving
        // original identities, root locations and ACLs must still match.
        // On any error the unmodified published journal remains.
        r.entries.remove(index);
        recover_combined_tree_record_fixture(&self.roots,&self.lock,&r,&[],false,true,|_|{})?;
        witness.require_unlinked()?;
        fs::remove_file(&self.lock.path)
    }
}

// Shared validation for deletion-only and mixed fixture reconciliation.
fn validate_fixture_deletion(r:&CombinedTreeFixtureRecord,witness:&FixtureDeletionWitness)->io::Result<usize>{
    if r.version!=2||!r.allow_file_rename||!r.writable_directories{
        return Err(denied("Expected a relocation-enabled fixture journal"))
    }
    let index=r.entries.iter().position(|e|e.path()==witness.path.as_path()&&e.identity()==&witness.identity)
        .ok_or_else(||denied("Deletion witness is not an original journal object"))?;
    match &r.entries[index]{
        CombinedTreeFixtureEntry::Granted{directory,grant,..} if *directory==witness.directory=>{
            if *directory&&(!r.allow_directory_rename||r.roots.contains(&witness.path)){
                return Err(denied("Directory deletion not permitted by fixture journal"))
            }
            if grant.version!=1||grant.sid!=r.sid||
                grant.dacl_after!=combined_object_fixture_acl_with_delete(&grant.dacl_before,&r.sid,*directory,true)?||
                grant.label_before!=label_fixture_sddl("S:(ML;;NW;;;ME)")?||
                grant.label_after!=label_fixture_sddl("S:(ML;;NW;;;LW)")?{
                return Err(denied("Invalid deleted fixture journal entry"))
            }
        }
        _=>return Err(denied("Unsupported original deletion witness")),
    }
    witness.require_unlinked()?;
    Ok(index)
}


// Discovery is intentionally a bounded, test-only post-job inventory.
// It observes all reachable objects without trusting output ACLs. The
// existing finalizer reopens and pins every object before changing rights.
// No inference about provenance is valid if an independent host writer
// can modify these disposable roots; production must solve that separately.
struct FixtureObservedObject{
    path:PathBuf,directory:bool,identity:Identity,
}
fn inventory_automatic_fixture(roots:&[PathBuf],r:&CombinedTreeFixtureRecord)->io::Result<Vec<FixtureObservedObject>>{
    let mut sorted=roots.to_vec();sorted.sort();
    if r.version!=2||!r.allow_file_rename||!r.writable_directories||sorted!=r.roots{
        return Err(denied("Invalid automatic fixture manifest"))
    }
    let deadline=std::time::Instant::now()+std::time::Duration::from_secs(15);
    let mut observed:Vec<FixtureObservedObject>=Vec::new();
    let mut handles=Vec::new();
    for root in &sorted{
        let guard=crate::remote_fs::Root::capture(root)?;
        let original_root=r.entries.iter().find(|e|e.path()==root.as_path())
            .ok_or_else(||denied("Original fixture root missing"))?;
        let mut pending=vec![root.clone()];
        while let Some(path)=pending.pop(){
            if observed.len()>=MAX_TREE_OBJECTS||std::time::Instant::now()>=deadline{
                return Err(denied("Automatic inventory inspection budget exceeded"))
            }
            guard.check()?;
            let meta=fs::symlink_metadata(&path)?;
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes()&0x400!=0||(!meta.is_dir()&&!meta.is_file()){
                return Err(denied("Automatic inventory encountered a reparse point or special object"))
            }
            let directory=meta.is_dir();
            if path!=*root{
                guard.resolve(path.strip_prefix(root).map_err(|_|denied("Inventory outside root"))?,directory)?;
            }
            let file=open_combined_object_fixture(&path,directory)?;
            let identity=object_identity(&file,directory)?;
            if identity.volume!=original_root.identity().volume||observed.iter().any(|p|p.identity==identity){
                return Err(denied("Automatic inventory volume crossing or duplicate identity"))
            }
            if path==*root&&(!directory||&identity!=original_root.identity()){
                return Err(denied("Automatic fixture root replaced"))
            }
            if directory{
                for child in fs::read_dir(&path)?{
                    if observed.len()+pending.len()+1>=MAX_TREE_OBJECTS{
                        return Err(denied("Automatic inventory inspection budget exceeded"))
                    }
                    pending.push(child?.path());
                }
            }
            observed.push(FixtureObservedObject{path,directory,identity});
            handles.push(file);
        }
        guard.check()?;
    }
    // Check handle identity and canonical path again before handing the
    // inventory to the independently validating existing finalizer.
    for (p,file) in observed.iter().zip(&handles){
        if p.path.canonicalize()?!=p.path||object_identity(file,p.directory)?!=p.identity{
            return Err(denied("Automatic inventory object changed"))
        }
    }
    Ok(observed)
}
impl CombinedTreeFixtureLease{
    pub(super) fn restore_automatic_fixture_after_job_empty(&self)->io::Result<()>{
        let witnesses=self.witnesses.as_ref().ok_or_else(||denied("No automatic fixture witnesses"))?;
        let r:CombinedTreeFixtureRecord=serde_json::from_slice(&load_data(&self.lock.path)?).map_err(io::Error::other)?;
        let observed=inventory_automatic_fixture(&self.roots,&r)?;
        let mut deleted=Vec::new();
        for entry in &r.entries{
            if observed.iter().any(|p|&p.identity==entry.identity()){continue}
            // Root deletions are never accepted. Any missing object must
            // have an original live witness with zero remaining links.
            let witness=witnesses.iter().find(|w|&w.identity==entry.identity()&&w.path.as_path()==entry.path())
                .ok_or_else(||denied("Missing original object without deletion witness"))?;
            validate_fixture_deletion(&r,witness)?;
            deleted.push(witness);
        }
        let mut outputs=Vec::new();
        for p in &observed{
            if r.entries.iter().any(|e|e.identity()==&p.identity){continue}
            if r.entries.iter().any(|e|crate::path_key(e.path())==crate::path_key(&p.path)){
                return Err(denied("Automatic fixture original path reused"))
            }
            let parent=p.path.parent().ok_or_else(||denied("Missing output parent"))?;
            let parent=observed.iter().find(|q|q.path.as_path()==parent&&q.directory)
                .ok_or_else(||denied("Missing observed parent"))?;
            // Only top-level unknown objects under surviving original
            // directories are passed to the subtree finalizer. It rejects
            // mixed original/new subtrees and independently checks all pins.
            if r.entries.iter().any(|e|e.identity()==&parent.identity){
                outputs.push(p.path.clone());
            }
        }
        outputs.sort();
        self.restore_mixed_fixture_after_job_empty(&outputs,&deleted)
    }
}
