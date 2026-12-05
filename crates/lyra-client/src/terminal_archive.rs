//! Private, bounded, owner-only terminal history. A single atomic file per
//! completed launch contains both original byte streams, independent of Pi.
use std::{collections::BTreeSet,fs,io::{self,Read,Write,Seek,SeekFrom},path::{Path,PathBuf}};
use lyra_workspace::terminal::{Snapshot,Status,Stream};
use serde_json::{Value,json};

const MAGIC:&[u8;8]=b"LYRALOG1";
const HEADER:u64=26;
const STREAM_LIMIT:u64=64*1024*1024;
const TOTAL_LIMIT:u64=2*1024*1024*1024;
const ENTRY_LIMIT:usize=4096;
const PAGE_LIMIT:usize=16*1024;
fn invalid(s:&str)->io::Error{io::Error::other(s)}
fn valid_id(id:&str)->bool{id.len()==32&&id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))}
fn directory(history:&Path)->io::Result<PathBuf>{
    let path=history.join("terminal-archives");
    let mut builder=fs::DirBuilder::new();
    #[cfg(unix)] {use std::os::unix::fs::DirBuilderExt;builder.mode(0o700);}
    match builder.create(&path){Ok(())=>{},Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>{},Err(e)=>return Err(e)}
    let m=fs::symlink_metadata(&path)?;
    if !m.is_dir()||m.file_type().is_symlink(){return Err(invalid("Unsafe terminal archive directory"))}
    #[cfg(unix)] {use std::os::unix::fs::MetadataExt;if m.uid()!=unsafe{libc::geteuid()}||m.mode()&0o077!=0{return Err(invalid("Terminal archive directory is not owner-private"))}}
    #[cfg(windows)] {use std::os::windows::fs::MetadataExt;if m.file_attributes()&0x400!=0{return Err(invalid("Unsafe terminal archive reparse point"))}}
    Ok(path)
}
fn archive_path(dir:&Path,task:&str,launch:&str)->io::Result<PathBuf>{
    if !valid_id(task)||!valid_id(launch){return Err(invalid("Invalid terminal archive identity"))}
    Ok(dir.join(format!("{task}.{launch}.log")))
}
fn archive_identity(name:&str)->Option<(&str,&str)>{
    let (task,launch)=name.strip_suffix(".log")?.split_once('.')?;
    (valid_id(task)&&valid_id(launch)).then_some((task,launch))
}
fn private_file(path:&Path)->io::Result<fs::Metadata>{
    let m=fs::symlink_metadata(path)?;
    if !m.is_file()||m.file_type().is_symlink(){return Err(invalid("Unsafe terminal archive file"))}
    #[cfg(unix)] {use std::os::unix::fs::MetadataExt;if m.uid()!=unsafe{libc::geteuid()}||m.mode()&0o077!=0||m.nlink()!=1{return Err(invalid("Unsafe terminal archive permissions"))}}
    #[cfg(windows)] {use std::os::windows::fs::MetadataExt;if m.file_attributes()&0x400!=0{return Err(invalid("Unsafe terminal archive reparse point"))}}
    Ok(m)
}
fn check_quota(dir:&Path,needed:u64,limit:u64)->io::Result<()>{
    let mut bytes=needed;let mut count=0usize;
    for entry in fs::read_dir(dir)?{
        let entry=entry?;
        // Never follow a link or silently ignore occupied space.
        let m=private_file(&entry.path())?;
        bytes=bytes.checked_add(m.len()).ok_or_else(||invalid("Terminal archive quota exceeded"))?;
        count+=1;
        if bytes>limit||count>=ENTRY_LIMIT{return Err(invalid("Terminal archive is full; delete unneeded chat history"))}
    }
    if bytes>limit{return Err(invalid("Terminal archive is full; delete unneeded chat history"))}
    Ok(())
}
/// Caller serializes archive writes and history deletion with the queue lock.
pub(super) fn save(history:&Path,task:&str,launch:&str,s:&Snapshot,mut copy:impl FnMut(Stream,&mut fs::File)->io::Result<()>)->io::Result<()>{
    if s.status==Status::Running||s.stdout.bytes>STREAM_LIMIT||s.stderr.bytes>STREAM_LIMIT{return Err(invalid("Invalid completed terminal snapshot"))}
    let dir=directory(history)?;
    let path=archive_path(&dir,task,launch)?;
    let total=HEADER+s.stdout.bytes+s.stderr.bytes;
    check_quota(&dir,total,TOTAL_LIMIT)?;
    let mut tmp=tempfile::Builder::new().prefix("pending-").tempfile_in(&dir)?;
    let file=tmp.as_file_mut();
    file.write_all(MAGIC)?;
    file.write_all(&s.stdout.bytes.to_le_bytes())?;
    file.write_all(&s.stderr.bytes.to_le_bytes())?;
    file.write_all(&[u8::from(s.stdout.truncated),u8::from(s.stderr.truncated)])?;
    copy(Stream::Stdout,file)?;
    if file.stream_position()?!=HEADER+s.stdout.bytes{return Err(invalid("Invalid archived stdout length"))}
    copy(Stream::Stderr,file)?;
    if file.stream_position()?!=total{return Err(invalid("Invalid archived stderr length"))}
    file.sync_all()?;
    tmp.persist_noclobber(&path).map_err(|e|e.error)?;
    #[cfg(unix)] fs::File::open(&dir)?.sync_all()?;
    Ok(())
}
pub(super) fn read(history:&Path,task:&str,launch:&str,stream:Stream,offset:u64)->io::Result<Value>{
    let dir=directory(history)?;
    let path=archive_path(&dir,task,launch)?;
    let meta=private_file(&path)?;
    if !(HEADER..=HEADER+2*STREAM_LIMIT).contains(&meta.len()){return Err(invalid("Invalid terminal archive length"))}
    let mut file=fs::File::open(path)?;
    let mut header=[0u8;HEADER as usize];file.read_exact(&mut header)?;
    if &header[..8]!=MAGIC{return Err(invalid("Invalid terminal archive format"))}
    let stdout=u64::from_le_bytes(header[8..16].try_into().unwrap());
    let stderr=u64::from_le_bytes(header[16..24].try_into().unwrap());
    if stdout>STREAM_LIMIT||stderr>STREAM_LIMIT||HEADER+stdout+stderr!=meta.len()||header[24]>1||header[25]>1{return Err(invalid("Invalid terminal archive metadata"))}
    let (start,total,truncated)=match stream{Stream::Stdout=>(HEADER,stdout,header[24]==1),Stream::Stderr=>(HEADER+stdout,stderr,header[25]==1)};
    if offset>total{return Err(invalid("Invalid terminal archive offset"))}
    let size=(total-offset).min(PAGE_LIMIT as u64) as usize;
    file.seek(SeekFrom::Start(start+offset))?;
    let mut bytes=vec![0;size];file.read_exact(&mut bytes)?;
    let next=offset+size as u64;
    Ok(json!({"offset":offset,"next_offset":next,"total":total,"more":next<total,"truncated":truncated,
        "text":crate::terminal_session::display_text(&String::from_utf8_lossy(&bytes))}))
}
/// Only remove recognized owner-private files for tasks no longer present.
/// Called after the durable queue commit; startup retries interrupted cleanup.
pub(super) fn prune(history:&Path,retained:&BTreeSet<&str>,startup:bool)->io::Result<()>{
    let path=history.join("terminal-archives");
    match fs::symlink_metadata(&path){Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(()),Err(e)=>return Err(e),Ok(_)=>{}}
    let dir=directory(history)?;
    for item in fs::read_dir(&dir)?{
        let item=item?;let name=item.file_name();let Some(name)=name.to_str()else{continue};
        let remove=archive_identity(name).is_some_and(|(task,_)|!retained.contains(task))||startup&&name.starts_with("pending-");
        if remove{private_file(&item.path())?;fs::remove_file(item.path())?;}
    }
    #[cfg(unix)] fs::File::open(&dir)?.sync_all()?;
    Ok(())
}
#[cfg(test)]
mod tests{
    use super::*;
    use lyra_workspace::terminal::LogState;
    #[test]fn archive_roundtrip_quota_and_scoped_cleanup(){
        let dir=tempfile::tempdir().unwrap();let task="a".repeat(32);let other="b".repeat(32);let launch="c".repeat(32);
        let out=vec![b'x';PAGE_LIMIT+3];let err=b"err";
        let snapshot=Snapshot{id:1,status:Status::Exited,exit_code:Some(0),stdout:LogState{bytes:out.len() as u64,truncated:true},
            stderr:LogState{bytes:3,truncated:false},error:None,stdin_allowed:false};
        for id in [&task,&other]{save(dir.path(),id,&launch,&snapshot,|s,f|f.write_all(match s{Stream::Stdout=>&out,Stream::Stderr=>err})).unwrap();}
        let first=read(dir.path(),&task,&launch,Stream::Stdout,0).unwrap();
        assert_eq!(first["text"].as_str().unwrap().len(),PAGE_LIMIT);assert_eq!(first["more"],true);assert_eq!(first["truncated"],true);
        let next=read(dir.path(),&task,&launch,Stream::Stdout,PAGE_LIMIT as u64).unwrap();
        assert_eq!(next["text"],"xxx");assert_eq!(next["more"],false);
        assert_eq!(read(dir.path(),&task,&launch,Stream::Stderr,0).unwrap()["text"],"err");
        assert!(read(dir.path(),&task,"../secret",Stream::Stderr,0).is_err());
        assert!(read(dir.path(),&task,&launch,Stream::Stderr,4).is_err());
        assert!(check_quota(&directory(dir.path()).unwrap(),1,1).is_err());
        prune(dir.path(),&BTreeSet::from([other.as_str()]),false).unwrap();
        assert!(read(dir.path(),&task,&launch,Stream::Stdout,0).is_err());
        assert!(read(dir.path(),&other,&launch,Stream::Stdout,0).is_ok());
    }
}
