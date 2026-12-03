//! Imported conversations are snapshots, not executable assignments.
//! No archive operation may create a queue receipt or restore a worker.
use std::{collections::BTreeSet,fs,io::{self,Read},path::{Path,PathBuf},sync::Mutex,time::{SystemTime,UNIX_EPOCH}};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};

const MAX_BYTES:usize=64*1024*1024;
const MAX_RECORD:usize=12*1024*1024;
const MAX_CHATS:usize=256;
fn invalid(s:impl Into<String>)->io::Error{io::Error::other(s.into())}
fn hex(s:&str,n:usize)->bool{s.len()==n&&s.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))}
fn pinned(s:&str)->bool{s.strip_prefix("pc:").is_some_and(|s|hex(s,64))}
fn random_id()->io::Result<String>{
    let mut bytes=[0u8;16];getrandom::fill(&mut bytes).map_err(|e|invalid(e.to_string()))?;
    Ok(bytes.iter().map(|b|format!("{b:02x}")).collect())
}
#[derive(Clone,Debug,Deserialize,Serialize,PartialEq,Eq,PartialOrd,Ord)]
#[serde(deny_unknown_fields)]
pub(super) struct Source{
    pub project:String,pub node:String,pub remote_project:u64,pub session:u64,
}
impl Source{
    fn valid(&self)->bool{hex(&self.project,32)&&pinned(&self.node)&&self.remote_project!=0&&self.session!=0}
}
#[derive(Clone,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
struct Record{id:String,source:Source,captured_at:u64,session:Value,history:Vec<Value>}
impl Record{
    fn validate(&self)->io::Result<()>{
        if !hex(&self.id,32)||!self.source.valid()||self.session["id"].as_u64()!=Some(self.source.session)
            ||!self.session["name"].as_str().is_some_and(|n|!n.trim().is_empty()&&n.len()<=480)
            ||!matches!(self.session["mode"].as_str(),Some("chat"|"work"))
            ||self.history.iter().any(|m|!m.is_object()||!m["role"].is_string()||!m["text"].is_string())
            ||serde_json::to_vec(self)?.len()>MAX_RECORD{
            return Err(invalid("Invalid or oversized archived conversation"))
        }
        Ok(())
    }
    fn summary(&self)->Value{
        json!({"id":self.id,"name":self.session["name"],"mode":self.session["mode"],"archived":self.session["archived"]==true,
            "node_id":self.source.node,"remote_project_id":self.source.remote_project.to_string(),"session_id":self.source.session.to_string(),
            "captured_at":self.captured_at,"message_count":self.history.len()})
    }
}
#[derive(Default,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
struct Data{records:Vec<Record>}

pub(super) struct Archive{path:PathBuf,data:Mutex<Data>}
impl Archive{
    pub(super) fn open(base:&Path)->io::Result<Self>{
        let path=base.join("client-chat-archive.json");
        let data:Data=match fs::symlink_metadata(&path){
            Ok(meta)=>{
                if !meta.is_file()||meta.file_type().is_symlink()||meta.len()>MAX_BYTES as u64{return Err(invalid("Invalid chat archive file"))}
                #[cfg(unix)]{use std::os::unix::fs::MetadataExt;if meta.uid()!=unsafe{libc::geteuid()}||meta.nlink()!=1||meta.mode()&0o077!=0{return Err(invalid("Unsafe chat archive permissions"))}}
                #[cfg(windows)]{use std::os::windows::fs::MetadataExt;if meta.file_attributes()&0x400!=0{return Err(invalid("Unsafe chat archive reparse point"))}}
                let mut bytes=Vec::new();fs::File::open(&path)?.take((MAX_BYTES+1) as u64).read_to_end(&mut bytes)?;
                if bytes.len()>MAX_BYTES{return Err(invalid("Oversized chat archive"))}
                serde_json::from_slice(&bytes)?
            }
            Err(e) if e.kind()==io::ErrorKind::NotFound=>Data::default(),Err(e)=>return Err(e),
        };
        let mut ids=BTreeSet::new();let mut sources=BTreeSet::new();
        if data.records.len()>MAX_CHATS{return Err(invalid("Chat archive is full"))}
        for r in &data.records{
            r.validate()?;
            if !ids.insert(&r.id)||!sources.insert(&r.source){return Err(invalid("Duplicate archived conversation"))}
        }
        Ok(Self{path,data:Mutex::new(data)})
    }
    pub(super) fn list(&self,project:&str)->io::Result<Value>{
        let data=self.data.lock().map_err(|_|invalid("Chat archive unavailable"))?;
        Ok(json!(data.records.iter().filter(|r|r.source.project==project).map(Record::summary).collect::<Vec<_>>()))
    }
    pub(super) fn read(&self,project:&str,id:&str)->io::Result<Value>{
        let data=self.data.lock().map_err(|_|invalid("Chat archive unavailable"))?;
        let r=data.records.iter().find(|r|r.source.project==project&&r.id==id).ok_or_else(||invalid("Unknown archived conversation"))?;
        Ok(json!({"summary":r.summary(),"session":r.session,"history":r.history}))
    }
    pub(super) fn import(&self,source:Source,session:Value,history:Vec<Value>)->io::Result<Value>{
        let mut data=self.data.lock().map_err(|_|invalid("Chat archive unavailable"))?;
        let index=data.records.iter().position(|r|r.source==source);
        if index.is_none()&&data.records.len()>=MAX_CHATS{return Err(invalid("Chat archive is full"))}
        let id=match index{Some(i)=>data.records[i].id.clone(),None=>random_id()?};
        let captured_at=SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e|invalid(e.to_string()))?.as_secs();
        let record=Record{id,source,captured_at,session,history};
        record.validate()?;
        if let Some(i)=index{
            let old=&data.records[i];
            if old.session==record.session&&old.history==record.history{return Ok(old.summary())}
            // Never replace saved history with a shorter or rewritten history.
            // A changed source requires an explicit future versioning workflow.
            if !record.history.starts_with(&old.history){return Err(invalid("Source history changed or its visible window advanced; existing archive preserved"))}
        }else if data.records.iter().any(|r|r.id==record.id){return Err(invalid("Archive identity collision"))}
        let result=record.summary();
        // Roll back the in-memory change if durable persistence fails.
        let old=if let Some(i)=index{Some(std::mem::replace(&mut data.records[i],record))}else{data.records.push(record);None};
        let saved=(||->io::Result<()>{
            if serde_json::to_vec(&*data)?.len()>MAX_BYTES{return Err(invalid("Chat archive storage is full"))}
            crate::storage::write_json(&self.path,&*data)
        })();
        if let Err(e)=saved{
            if let Some(old)=old{data.records[index.expect("replaced record")]=old;}else{data.records.pop();}
            return Err(e)
        }
        Ok(result)
    }
}

/// A host response must match the exact mapped project and session. A
/// catalog cannot be used as evidence that the selected history was read.
pub(super) fn extract(source:&Source,data:&Value)->io::Result<(Value,Vec<Value>)>{
    if data["project_id"].as_u64()!=Some(source.remote_project)||data["session_id"].as_u64()!=Some(source.session){
        return Err(invalid("History response identity mismatch"))
    }
    let project=data["projects"].as_array().and_then(|rows|rows.iter().find(|p|p["id"].as_u64()==Some(source.remote_project))).ok_or_else(||invalid("Missing source project"))?;
    let sessions=project["sessions"].as_array().ok_or_else(||invalid("Invalid source catalog"))?;
    let session=sessions.iter().find(|s|s["id"].as_u64()==Some(source.session)).ok_or_else(||invalid("Missing source conversation"))?;
    // The host may represent an active Work delegation through an owning job.
    let related=|s:&Value|s["id"].as_u64()==Some(source.session)||s["job"]["chat_session_id"].as_u64()==Some(source.session);
    let active_job=sessions.iter().filter(|s|related(s)).any(|s|matches!(s["job"]["status"].as_str(),Some("queued"|"running")));
    let active=data["delegations"].as_object().ok_or_else(||invalid("Missing source delegation snapshot"))?
        .values().any(|d|sessions.iter().filter(|s|related(s)).any(|s|s["id"].as_u64()==d["project_session_id"].as_u64()));
    if active_job||active{return Err(invalid("Source conversation is active; finish or stop it before importing"))}
    let history=data["history"].as_array().ok_or_else(||invalid("Missing source history"))?.clone();
    Ok((session.clone(),history))
}

#[cfg(test)]
mod tests{
    use super::*;
    fn source(node:char)->Source{Source{project:"a".repeat(32),node:format!("pc:{}",node.to_string().repeat(64)),remote_project:7,session:9}}
    fn session()->Value{json!({"id":9,"name":"Old chat","mode":"work","archived":true,"job":{"status":"completed"}})}
    #[test]
    fn hub_archive_is_local_idempotent_and_never_overwrites_history(){
        let dir=tempfile::tempdir().unwrap();
        let archive=Archive::open(dir.path()).unwrap();
        let first=json!({"role":"user","text":"old","timestamp":123});
        let answer=json!({"role":"assistant","text":"done","thinking":"reason","usage":{"input_tokens":10},"tool":{"name":"read"}});
        let original=archive.import(source('b'),session(),vec![first.clone()]).unwrap();
        assert_eq!(archive.import(source('b'),session(),vec![first.clone()]).unwrap(),original);
        let id=original["id"].as_str().unwrap();
        archive.import(source('b'),session(),vec![first.clone(),answer.clone()]).unwrap();
        assert!(archive.import(source('b'),session(),vec![answer.clone()]).is_err());
        let other=archive.import(source('c'),session(),vec![answer.clone()]).unwrap();
        assert_ne!(other["id"],id);
        drop(archive);
        let archive=Archive::open(dir.path()).unwrap();
        assert_eq!(archive.read(&"a".repeat(32),id).unwrap()["history"],json!([first,answer]));
        assert!(archive.read(&"d".repeat(32),id).is_err());
        assert_eq!(archive.list(&"a".repeat(32)).unwrap().as_array().unwrap().len(),2);
    }
    #[test]
    fn hub_archive_rejects_mismatched_and_active_history(){
        let s=source('b');
        let mut data=json!({"project_id":7,"session_id":9,"projects":[{"id":7,"sessions":[session(),{"id":10,"job":{"chat_session_id":9,"status":"running"}}]}],"delegations":{},"history":[]});
        assert!(extract(&s,&data).is_err());
        data["projects"][0]["sessions"][1]["job"]["status"]=json!("completed");
        assert!(extract(&s,&data).is_ok());
        data["delegations"]=json!({"4":{"project_session_id":10}});
        assert!(extract(&s,&data).is_err());
        data["delegations"]=json!({});data["session_id"]=json!(11);
        assert!(extract(&s,&data).is_err());
    }
}
