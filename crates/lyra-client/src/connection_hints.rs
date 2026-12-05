//! Imported connection suggestions are not credentials, grants or active nodes.
use std::{io::{self,Read},fs,path::Path,sync::Mutex,net::SocketAddr};
use serde::{Deserialize,Serialize};
use crate::webui_session::PortableWebui;
static LOCK:Mutex<()>=Mutex::new(());
const MAX:usize=1024*1024;
#[derive(Clone,Default,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Hints{
    pub(super) compute:Vec<SocketAddr>,
    pub(super) webui:Option<PortableWebui>,
}
impl Hints{
    pub(super) fn validate(&self)->io::Result<()>{
        let mut seen=std::collections::BTreeSet::new();
        if self.compute.len()>8||self.compute.iter().any(|a|!matches!(a.ip(),std::net::IpAddr::V4(ip) if ip.octets()[0]>=1&&ip.octets()[0]<=223&&!ip.is_link_local())||a.port()==0||!seen.insert(a)){
            return Err(io::Error::other("Invalid portable Compute endpoints"))
        }
        if let Some(w)=&self.webui{w.validate()?;}
        if serde_json::to_vec(self)?.len()>MAX{return Err(io::Error::other("Connection hints exceed limit"))}
        Ok(())
    }
}
fn load(base:&Path)->io::Result<Hints>{
    let path=base.join("agents/connection-hints.json");
    let meta=match fs::symlink_metadata(&path){Ok(m)=>m,Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(Hints::default()),Err(e)=>return Err(e)};
    if !meta.is_file()||meta.file_type().is_symlink()||meta.len()>MAX as u64{return Err(io::Error::other("Invalid connection hints file"))}
    #[cfg(windows)] {use std::os::windows::fs::MetadataExt;if meta.file_attributes()&0x400!=0{return Err(io::Error::other("Unsafe connection hints file"))}}
    let mut bytes=Vec::new();fs::File::open(path)?.take(MAX as u64+1).read_to_end(&mut bytes)?;
    if bytes.len()>MAX{return Err(io::Error::other("Connection hints exceed limit"))}
    let hints:Hints=serde_json::from_slice(&bytes)?;hints.validate()?;Ok(hints)
}
pub(super) fn read(base:&Path)->io::Result<Hints>{
    let _guard=LOCK.lock().map_err(|_|io::Error::other("Connection hints unavailable"))?;load(base)
}
pub(super) fn merge(base:&Path,incoming:Hints)->io::Result<usize>{
    incoming.validate()?;
    let _guard=LOCK.lock().map_err(|_|io::Error::other("Connection hints unavailable"))?;
    let mut next=load(base)?;let mut count=0;
    for endpoint in incoming.compute{if !next.compute.contains(&endpoint){next.compute.push(endpoint);count+=1;}}
    if next.webui.is_none()&&incoming.webui.is_some(){next.webui=incoming.webui;count+=1;}
    next.validate()?;
    let dir=crate::private_child(base,"agents")?;crate::storage::write_json(&dir.join("connection-hints.json"),&next)?;Ok(count)
}
pub(super) fn dismiss_compute(base:&Path,endpoint:SocketAddr)->io::Result<()>{
    let _guard=LOCK.lock().map_err(|_|io::Error::other("Connection hints unavailable"))?;
    let mut next=load(base)?;next.compute.retain(|a|*a!=endpoint);
    crate::storage::write_json(&crate::private_child(base,"agents")?.join("connection-hints.json"),&next)
}
pub(super) fn dismiss_webui(base:&Path)->io::Result<()>{
    let _guard=LOCK.lock().map_err(|_|io::Error::other("Connection hints unavailable"))?;
    let mut next=load(base)?;next.webui=None;
    crate::storage::write_json(&crate::private_child(base,"agents")?.join("connection-hints.json"),&next)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn imported_endpoints_are_inert_and_persist_without_duplicates(){
        let base=tempfile::tempdir().unwrap();
        let addr="192.168.1.10:8789".parse().unwrap();
        assert_eq!(merge(base.path(),Hints{compute:vec![addr],webui:None}).unwrap(),1);
        assert_eq!(merge(base.path(),Hints{compute:vec![addr],webui:None}).unwrap(),0);
        assert_eq!(read(base.path()).unwrap().compute,vec![addr]);
        assert!(merge(base.path(),Hints{compute:vec!["0.0.0.0:8789".parse().unwrap()],webui:None}).is_err());
        dismiss_compute(base.path(),addr).unwrap();
        assert!(read(base.path()).unwrap().compute.is_empty());
    }
}
