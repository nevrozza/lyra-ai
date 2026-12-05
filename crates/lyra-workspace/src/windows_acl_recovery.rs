//! Test-only write-ahead recovery for ONE protected, regular file DACL.
//! No recursive grants, integrity-label changes, or live project integration.
use std::{fs::{self,File,OpenOptions},io::{self,Read,Write},os::windows::{ffi::OsStrExt,fs::OpenOptionsExt,io::AsRawHandle},path::{Path,PathBuf},ptr};
use serde::{Deserialize,Serialize};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{ACL,GetSecurityDescriptorControl,IsValidAcl,PSID,SE_DACL_PROTECTED,DACL_SECURITY_INFORMATION,
        Authorization::{GetSecurityInfo,SetSecurityInfo,SetEntriesInAclW,SE_FILE_OBJECT,EXPLICIT_ACCESS_W,GRANT_ACCESS,TRUSTEE_IS_SID,TRUSTEE_IS_UNKNOWN,ConvertStringSidToSidW}},
    Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION,GetFileInformationByHandle,FILE_FLAG_OPEN_REPARSE_POINT,FILE_GENERIC_READ,MoveFileExW,MOVEFILE_WRITE_THROUGH},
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
fn identity(file:&File)->io::Result<Identity>{
    let mut i=BY_HANDLE_FILE_INFORMATION::default();
    if unsafe{GetFileInformationByHandle(file.as_raw_handle(),&mut i)}==0{return Err(io::Error::last_os_error())}
    if i.dwFileAttributes&0x410!=0||i.nNumberOfLinks!=1||!file.metadata()?.is_file(){
        return Err(denied("Recovery target must be an unlinked regular file, not a reparse point"))
    }
    Ok(Identity{volume:i.dwVolumeSerialNumber,high:i.nFileIndexHigh,low:i.nFileIndexLow,
        birth_high:i.ftCreationTime.dwHighDateTime,birth_low:i.ftCreationTime.dwLowDateTime})
}
fn open(path:&Path)->io::Result<File>{
    if path.canonicalize()?!=path{return Err(denied("Recovery target is not canonical"))}
    // READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES; no data write, no
    // DELETE, no share-delete. All ACL operations use this exact handle.
    let f=OpenOptions::new().access_mode(0x00060080).share_mode(3)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    identity(&f)?;
    Ok(f)
}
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
    fn read(file:&File)->io::Result<Self>{
        let mut dacl=ptr::null_mut();
        let mut sd=ptr::null_mut();
        status(unsafe{GetSecurityInfo(file.as_raw_handle(),SE_FILE_OBJECT,DACL_SECURITY_INFORMATION,
            ptr::null_mut(),ptr::null_mut(),&mut dacl,ptr::null_mut(),&mut sd)})?;
        let _sd=Local(sd);
        let mut control=0u16;
        let mut rev=0u32;
        if unsafe{GetSecurityDescriptorControl(sd,&mut control,&mut rev)}==0{return Err(io::Error::last_os_error())}
        // No inheritance semantics to reconstruct in this limited fixture.
        if control & (SE_DACL_PROTECTED as u16)==0{return Err(denied("Only protected file DACLs supported by recovery fixture"))}
        unsafe{Self::capture(dacl)}
    }
    fn grant_read(&self,sid:PSID)->io::Result<Self>{
        let mut old=self.aligned()?;
        let mut access=EXPLICIT_ACCESS_W::default();
        access.grfAccessPermissions=FILE_GENERIC_READ;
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
    fn set(&self,file:&File)->io::Result<()>{
        let mut bytes=self.aligned()?;
        // Never set a NULL DACL; no SACL, owner, group or label change.
        status(unsafe{SetSecurityInfo(file.as_raw_handle(),SE_FILE_OBJECT,DACL_SECURITY_INFORMATION,
            ptr::null_mut(),ptr::null_mut(),bytes.as_mut_ptr().cast(),ptr::null_mut())})?;
        if Self::read(file)?!=*self{return Err(denied("DACL verification after write failed"))}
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
fn load(path:&Path)->io::Result<Record>{
    let mut data=Vec::new();
    open_journal(path)?.take(MAX_JOURNAL+1).read_to_end(&mut data)?;
    if data.len() as u64>MAX_JOURNAL{return Err(denied("Oversized recovery journal"))}
    let r:Record=serde_json::from_slice(&data).map_err(io::Error::other)?;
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
