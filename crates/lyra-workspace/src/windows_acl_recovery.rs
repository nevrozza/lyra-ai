//! Test-only write-ahead recovery for ONE protected, regular file DACL.
//! No recursive grants, integrity-label changes, or live project integration.
use std::{fs::{self,File,OpenOptions},io::{self,Read,Write},os::windows::{fs::OpenOptionsExt,io::AsRawHandle},path::Path,ptr};
use serde::{Deserialize,Serialize};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{ACL,GetSecurityDescriptorControl,IsValidAcl,PSID,SE_DACL_PROTECTED,DACL_SECURITY_INFORMATION,
        Authorization::{GetSecurityInfo,SetSecurityInfo,SetEntriesInAclW,SE_FILE_OBJECT,EXPLICIT_ACCESS_W,GRANT_ACCESS,TRUSTEE_IS_SID,TRUSTEE_IS_UNKNOWN,ConvertStringSidToSidW}},
    Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION,GetFileInformationByHandle,FILE_FLAG_OPEN_REPARSE_POINT,FILE_GENERIC_READ},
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
fn load(path:&Path)->io::Result<Record>{
    let mut data=Vec::new();
    File::open(path)?.take(MAX_JOURNAL+1).read_to_end(&mut data)?;
    if data.len() as u64>MAX_JOURNAL{return Err(denied("Oversized recovery journal"))}
    let r:Record=serde_json::from_slice(&data).map_err(io::Error::other)?;
    if r.version!=1{return Err(denied("Unknown recovery version"))}
    r.before.aligned()?;r.after.aligned()?;
    Ok(r)
}
pub(super) fn grant(path:&Path,journal:&Path,sid_text:&str)->io::Result<()>{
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
    // Write-ahead record is flushed before the first security mutation.
    // The test journal is outside the sandbox in a host-only directory.
    let mut out=OpenOptions::new().write(true).create_new(true).open(journal)?;
    out.write_all(&encoded)?;out.sync_all()?;drop(out);
    if identity(&file)?!=record.identity||Acl::read(&file)?!=record.before{return Err(denied("Target changed before grant"))}
    record.after.set(&file)
}
pub(super) fn recover(path:&Path,journal:&Path)->io::Result<()>{
    let r=load(journal)?;
    let file=open(path)?;
    if identity(&file)?!=r.identity{return Err(denied("Recovery target identity changed"))}
    let current=Acl::read(&file)?;
    if current==r.after{r.before.set(&file)?;}
    else if current!=r.before{return Err(denied("Recovery conflict: DACL was independently modified"))}
    if Acl::read(&file)?!=r.before{return Err(denied("Recovery verification failed"))}
    // A repeat after restoration but before removal is idempotent.
    fs::remove_file(journal)
}
pub(super) fn snapshot(path:&Path)->io::Result<Vec<u8>>{Ok(Acl::read(&open(path)?)?.0)}
