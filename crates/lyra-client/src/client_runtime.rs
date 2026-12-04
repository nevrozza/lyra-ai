//! Owner-local selection of a trusted Pi generation. The private runtime
//! directory is never a project, and the selection is never supplied by a
//! Compute peer, model, MCP tool or project. Provisioning publishes a new generation.
use std::{fs,io::{self,Read},path::{Path,PathBuf}};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use lyra_workspace::pi_runtime::Runtime;

fn invalid(message:impl Into<String>)->io::Error{io::Error::other(message.into())}

/// A fixed sibling, deliberately outside private Client state so that the
/// OS-confined Pi process can read its runtime without reading credentials.
pub(super) fn directory(data:&Path)->io::Result<PathBuf>{
    Ok(data.parent().ok_or_else(||invalid("Missing Client data parent"))?.join(if cfg!(any(windows,target_os="macos")) { "runtime" } else { "LyraClient-runtime" }))
}
fn generation_ok(value:&str)->bool{
    value.starts_with("pi-")&&value.len()>3&&value.len()<=128
        &&!value.ends_with('.')
        &&value.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'-'||b==b'.'||b==b'_')
}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection{generation:String,entry:PathBuf,#[serde(default,skip_serializing_if="Option::is_none")] node_version:Option<String>}
fn plain(path:&Path,dir:bool)->io::Result<()>{
    let meta=fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink()||if dir{!meta.is_dir()}else{!meta.is_file()}{
        return Err(invalid("Unsafe Client Pi runtime path"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes()&0x400!=0{return Err(invalid("Reparse-point Client Pi runtime refused"))}
    }
    Ok(())
}
fn resolve(data:&Path,selection:&Selection)->io::Result<Runtime>{
    if !generation_ok(&selection.generation){return Err(invalid("Invalid Client Pi generation name"))}
    let data=data.canonicalize()?;
    let base=directory(&data)?;
    plain(&base,true)?;
    let base=base.canonicalize()?;
    if base.parent()!=data.parent(){return Err(invalid("Client Pi runtime directory redirected"))}
    let root=base.join(&selection.generation);
    plain(&root,true)?;
    let root=root.canonicalize()?;
    if root.parent()!=Some(base.as_path()){return Err(invalid("Client Pi generation redirected"))}
    match &selection.node_version{Some(version)=>Runtime::new_managed(root,selection.entry.clone(),&data,version),None=>Runtime::new(root,selection.entry.clone(),&data)}
}
fn selection(data:&Path)->io::Result<Option<Selection>>{
    let path=data.join("pi/pi-runtime.json");
    match fs::symlink_metadata(&path){
        Err(error) if error.kind()==io::ErrorKind::NotFound=>return Ok(None),
        Err(error)=>return Err(error),
        Ok(meta)=>{
            if !meta.is_file()||meta.file_type().is_symlink()||meta.len()>8192{
                return Err(invalid("Invalid Client Pi selection"));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.uid()!=unsafe{libc::geteuid()}||meta.nlink()!=1||meta.mode()&0o077!=0{
                    return Err(invalid("Client Pi selection is not owner-private"));
                }
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes()&0x400!=0{return Err(invalid("Reparse-point Client Pi selection refused"))}
            }
        }
    }
    let mut bytes=Vec::new();
    fs::File::open(path)?.take(8193).read_to_end(&mut bytes)?;
    if bytes.len()>8192{return Err(invalid("Oversized Client Pi selection"))}
    Ok(Some(serde_json::from_slice(&bytes)?))
}

/// Only the local owner installer or CLI can change the selection, under
/// the Client process lock. Failed validation never replaces the previous selection.
pub(super) fn select(data:&Path,generation:String,entry:PathBuf)->io::Result<()>{
    select_generation(data,generation,entry,None)
}
pub(super) fn select_generation(data:&Path,generation:String,entry:PathBuf,node_version:Option<String>)->io::Result<()>{
    let selection=Selection{generation,entry,node_version};
    resolve(data,&selection)?;
    crate::storage::write_json(&data.join("pi/pi-runtime.json"),&selection)
}

#[cfg(any(unix,windows))]
pub(super) fn is_current(data:&Path,pi_version:&str,node_version:&str)->bool{
    selection(data).ok().flatten().is_some_and(|s|s.generation.starts_with(&format!("pi-{pi_version}-"))&&s.node_version.as_deref()==Some(node_version)&&resolve(data,&s).is_ok())
}

pub(super) fn status(data:&Path)->io::Result<Value>{
    let base=directory(data)?;
    let Some(selection)=selection(data)? else{return Ok(json!({"selected":false,"directory":base}))};
    let runtime=resolve(data,&selection)?;
    Ok(json!({"selected":true,"directory":base,"generation":selection.generation,
        "entry":selection.entry,"node_version":selection.node_version,"sandbox":runtime.backend()}))
}

pub(super) fn selected(data:&Path)->io::Result<Runtime>{
    let selection=selection(data)?.ok_or_else(||invalid("No local Client Pi runtime selected"))?;
    resolve(data,&selection)
}

#[derive(Clone,Default,Serialize)]
struct InstallState{
    busy:bool,
    phase:Option<&'static str>,
    requested_version:Option<String>,
    error:Option<String>,
}
static INSTALL:std::sync::Mutex<InstallState>=std::sync::Mutex::new(InstallState{busy:false,phase:None,requested_version:None,error:None});

pub(super) fn owner_status(data:&Path)->Value{
    let mut value=status(data).unwrap_or_else(|error|json!({"selected":false,"error":error.to_string()}));
    value["install_supported"]=json!(cfg!(any(unix,windows)));
    value["install"]=json!(INSTALL.lock().unwrap_or_else(|e|e.into_inner()).clone());

    value
}

#[cfg(any(unix,windows))]
pub(super) fn start_install(data:PathBuf,version:String)->io::Result<()>{
    let mut state=INSTALL.lock().map_err(|_|invalid("Pi installer state unavailable"))?;
    if state.busy{return Err(invalid("Pi installation already in progress"))}
    *state=InstallState{busy:true,phase:Some("validating"),requested_version:Some(version.clone()),error:None};
    drop(state);
    // Detached from the HTTP request, not from the owning Client process.
    // Use a dedicated blocking worker and reactor for installation and the
    // OS-confined smoke checks. Existing sessions keep their own generation.
    tokio::spawn(async move{
        let result=tokio::task::spawn_blocking(move||{
            let reactor=tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            reactor.block_on(super::runtime_install::install_with_progress(&data,&version,|phase|{
                INSTALL.lock().unwrap_or_else(|e|e.into_inner()).phase=Some(phase);
            }))
        }).await;
        let mut state=INSTALL.lock().unwrap_or_else(|e|e.into_inner());
        state.busy=false;
        match result{
            Ok(Ok(()))=>state.phase=Some("completed"),
            Ok(Err(error))=>{state.phase=Some("failed");state.error=Some(error.to_string());}
            Err(_)=>{state.phase=Some("failed");state.error=Some("Pi installer worker terminated".into());}
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn managed_selection_records_node_version_and_keeps_old_selection_readable(){
        let old:Selection=serde_json::from_value(json!({"generation":"pi-old","entry":"cli.js"})).unwrap();
        assert!(old.node_version.is_none());
        let new:Selection=serde_json::from_value(json!({"generation":"pi-new","entry":"cli.js","node_version":"24.10.0"})).unwrap();
        assert_eq!(new.node_version.as_deref(),Some("24.10.0"));
    }
    #[test]fn generation_is_a_single_fixed_directory_name(){
        for value in ["pi-1.2.3-abc","pi-test"]{assert!(generation_ok(value))}
        for value in ["pi-","../pi-test","pi-a/b","pi-a\\b","pi-a:stream","other","pi-💥"]{
            assert!(!generation_ok(value));
        }
    }
    #[test]fn runtime_directory_is_separate_from_private_state(){
        let base=tempfile::tempdir().unwrap();
        let data=base.path().join("client");
        assert_eq!(directory(&data).unwrap(),base.path().join(if cfg!(any(windows,target_os="macos")) { "runtime" } else { "LyraClient-runtime" }));
        assert!(!lyra_workspace::paths_overlap(&data,&directory(&data).unwrap()));
    }
}
