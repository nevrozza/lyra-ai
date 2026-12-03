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
    Ok(data.parent().ok_or_else(||invalid("Missing Client data parent"))?.join("LyraClient-runtime"))
}
fn generation_ok(value:&str)->bool{
    value.starts_with("pi-")&&value.len()>3&&value.len()<=128
        &&!value.ends_with('.')
        &&value.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'-'||b==b'.'||b==b'_')
}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection{generation:String,entry:PathBuf}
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
    Runtime::new(root,selection.entry.clone(),&data)
}
fn selection(data:&Path)->io::Result<Option<Selection>>{
    let path=data.join("pi-runtime.json");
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

/// Only the local CLI can change the selection, under the Client process
/// lock. Failed validation never replaces a previously selected generation.
pub(super) fn select(data:&Path,generation:String,entry:PathBuf)->io::Result<()>{
    let selection=Selection{generation,entry};
    resolve(data,&selection)?;
    crate::storage::write_json(&data.join("pi-runtime.json"),&selection)
}

pub(super) fn status(data:&Path)->io::Result<Value>{
    let base=directory(data)?;
    let Some(selection)=selection(data)? else{return Ok(json!({"selected":false,"directory":base}))};
    let runtime=resolve(data,&selection)?;
    Ok(json!({"selected":true,"directory":base,"generation":selection.generation,
        "entry":selection.entry,"sandbox":runtime.backend()}))
}

#[allow(dead_code)] // Used by the subsequent client-owned Pi runner.
pub(super) fn selected(data:&Path)->io::Result<Runtime>{
    let selection=selection(data)?.ok_or_else(||invalid("No local Client Pi runtime selected"))?;
    resolve(data,&selection)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn generation_is_a_single_fixed_directory_name(){
        for value in ["pi-1.2.3-abc","pi-test"]{assert!(generation_ok(value))}
        for value in ["pi-","../pi-test","pi-a/b","pi-a\\b","pi-a:stream","other","pi-💥"]{
            assert!(!generation_ok(value));
        }
    }
    #[test]fn runtime_directory_is_separate_from_private_state(){
        let base=tempfile::tempdir().unwrap();
        let data=base.path().join("client");
        assert_eq!(directory(&data).unwrap(),base.path().join("LyraClient-runtime"));
        assert!(!lyra_workspace::paths_overlap(&data,&directory(&data).unwrap()));
    }
}
