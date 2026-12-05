//! Client-owned MCP admission. Only a successful owner-initiated probe
//! publishes capabilities. Each invocation is approved for the exact saved
//! server, discovered tool and arguments; nothing grants a shell to a node.
use std::{collections::{BTreeMap,BTreeSet},io,path::Path,sync::{Mutex,MutexGuard}};
use lyra_workspace::mcp_settings::{self,Exposure,Server,Store};
use serde_json::{Value,json};
use crate::{mcp_transport,node_approval};

const MAX_SERVERS:usize=16;
const MAX_CONTEXT:usize=32*1024;
const MAX_ARGS:usize=8*1024;
const MAX_CALLS:usize=8;
fn invalid(s:&str)->io::Error{io::Error::other(s)}
#[derive(Clone)]
struct Verified{revision:String,tools:Vec<Value>,summary:Value}
#[derive(Default)]
struct State{epoch:u64,servers:BTreeMap<String,Verified>}
#[derive(Default)]
pub(super) struct Broker{state:Mutex<State>,operation:Mutex<()>}
fn load(store:&Store)->io::Result<mcp_settings::Config>{
    store.load_blocking()
}
fn server_name(name:&str)->bool{
    !name.is_empty()&&name.len()<=128&&name.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'_'|b'-'))
}
fn exposed(server:&Server,name:&str)->bool{
    server.enabled&&matches!(server.tool_exposure.get(name).unwrap_or(&server.exposure),Exposure::Direct)
}
fn selected(store:&Store,revision:&str,name:&str)->io::Result<Server>{
    let config=load(store)?;
    if mcp_settings::revision(&config)!=revision{return Err(invalid("MCP configuration changed; test the server again"))}
    config.mcp_servers.get(name).filter(|s|s.enabled).cloned().ok_or_else(||invalid("MCP server is disabled or unavailable"))
}
impl Broker{
    pub(super) fn invalidate(&self){
        let mut state=self.state.lock().expect("MCP catalog lock");
        state.epoch=state.epoch.checked_add(1).expect("MCP generation exhausted");
        state.servers.clear();
    }
    fn current(&self,epoch:u64)->bool{self.state.lock().expect("MCP catalog lock").epoch==epoch}
    fn reserve(&self)->io::Result<MutexGuard<'_,()>>{
        self.operation.try_lock().map_err(|_|invalid("Another Client MCP connection is active"))
    }
    pub(super) fn probe(&self,store:&Store,name:&str,revision:&str)->io::Result<Value>{
        if !server_name(name){return Err(invalid("Invalid MCP server name"))}
        let _operation=self.reserve()?;
        let server=selected(store,revision,name)?;
        let epoch={
            let mut state=self.state.lock().expect("MCP catalog lock");
            if state.servers.len()>=MAX_SERVERS&&!state.servers.contains_key(name){return Err(invalid("Verified MCP server limit reached"))}
            state.epoch=state.epoch.checked_add(1).ok_or_else(||invalid("MCP generation exhausted"))?;
            state.servers.remove(name);
            state.epoch
        };
        let tools=mcp_transport::discover(&server,&||!self.current(epoch))?;
        selected(store,revision,name)?;
        let direct=tools.iter().filter(|tool|exposed(&server,tool["name"].as_str().unwrap_or_default())).cloned().collect::<Vec<_>>();
        let mut state=self.state.lock().expect("MCP catalog lock");
        if state.epoch!=epoch{return Err(invalid("MCP configuration changed during verification"))}
        let summary=json!({"name":name,"tools":tools.iter().map(|tool|json!({"name":tool["name"],"exposed":exposed(&server,tool["name"].as_str().unwrap_or_default())})).collect::<Vec<_>>(),
            "exposed":direct.len(),"note":"Verified on Client; calls require separate owner approval. Retest after configuration changes or restart."});
        state.servers.insert(name.to_owned(),Verified{revision:revision.into(),tools:direct,summary:summary.clone()});
        Ok(summary)
    }
    pub(super) fn view(&self,revision:&str)->Vec<Value>{
        self.state.lock().expect("MCP catalog lock").servers.values().filter(|v|v.revision==revision).map(|v|v.summary.clone()).collect()
    }
    pub(super) fn snapshot(&self,store:&Store)->io::Result<Run>{
        let revision=mcp_settings::revision(&load(store)?);
        let state=self.state.lock().expect("MCP catalog lock");
        let mut entries=BTreeMap::new();let mut size=0usize;let mut omitted=false;
        for (name,verified) in &state.servers{
            if verified.revision!=revision||verified.tools.is_empty(){continue}
            // Include complete schemas or omit the tool; never truncate a schema.
            let mut tools=Vec::new();
            for tool in &verified.tools{
                let bytes=serde_json::to_vec(tool)?.len()+name.len()+64;
                if size+bytes>MAX_CONTEXT{omitted=true;continue}
                size+=bytes;tools.push(tool.clone());
            }
            if !tools.is_empty(){entries.insert(name.clone(),tools);}
        }
        Ok(Run{epoch:state.epoch,revision,entries,omitted,seen:BTreeSet::new(),closed:false})
    }
}
pub(super) struct Run{
    epoch:u64,revision:String,entries:BTreeMap<String,Vec<Value>>,omitted:bool,seen:BTreeSet<String>,closed:bool,
}
impl Run{
    pub(super) fn available(&self)->bool{!self.entries.is_empty()&&!self.closed}
    fn check(&self,broker:&Broker,store:&Store)->io::Result<()>{
        if self.closed||!broker.current(self.epoch)||mcp_settings::revision(&load(store)?)!=self.revision{
            return Err(invalid("MCP run is closed or configuration changed; start a new Work run after verification"))
        }
        Ok(())
    }
    pub(super) fn catalog(&self,broker:&Broker,store:&Store)->io::Result<Value>{
        self.check(broker,store)?;
        Ok(json!({"servers":self.entries.iter().map(|(name,tools)|json!({"name":name,"tools":tools})).collect::<Vec<_>>(),
            "omitted":self.omitted,"note":"Every exact call requires Client owner approval. Tools are external to the guarded filesystem. Never replay a denied, uncertain or completed call."}))
    }
    pub(super) fn call(&mut self,broker:&Broker,store:&Store,root:&Path,request:&Value,check_access:&dyn Fn()->io::Result<()>)->io::Result<Value>{
        check_access()?;self.check(broker,store)?;
        let name=request["server"].as_str().filter(|s|server_name(s)).ok_or_else(||invalid("Invalid MCP server name"))?;
        let tool=request["name"].as_str().filter(|s|!s.is_empty()&&s.len()<=128).ok_or_else(||invalid("Invalid MCP tool name"))?;
        let args=request.get("arguments").filter(|v|v.is_object()).cloned().ok_or_else(||invalid("Expected MCP arguments object"))?;
        if serde_json::to_vec(&args)?.len()>MAX_ARGS{return Err(invalid("MCP arguments exceed 8 KiB"))}
        let expected=self.entries.get(name).and_then(|tools|tools.iter().find(|t|t["name"]==tool)).cloned().ok_or_else(||invalid("MCP tool not in this run's verified catalog"))?;
        let key=serde_json::to_string(&json!([name,tool,args]))?;
        if self.seen.len()>=MAX_CALLS||!self.seen.insert(key){return Err(invalid("MCP call limit or repeated call; do not retry"))}
        let result=self.invoke(broker,store,root,name,tool,&expected,args,check_access);
        // Any interrupted or refused invocation closes this run's MCP capability.
        // This is intentional: the model cannot rephrase a denied/uncertain call.
        if result.is_err(){self.closed=true;}
        result
    }
    fn invoke(&self,broker:&Broker,store:&Store,root:&Path,name:&str,tool:&str,expected:&Value,args:Value,check_access:&dyn Fn()->io::Result<()>)->io::Result<Value>{
        let server=selected(store,&self.revision,name)?;
        if !exposed(&server,tool){return Err(invalid("MCP tool is not exposed"))}
        let summary=serde_json::to_string_pretty(&json!({"server":name,"tool":tool,"arguments":args}))?;
        // Reuse the private, one-use owner mailbox, not the native shell.
        // The entire exact invocation is displayed; no credential config is included.
        if summary.len()>12*1024{return Err(invalid("MCP approval payload exceeds limit"))}
        let authorize=||{
            check_access()?;
            if !broker.current(self.epoch){return Err(invalid("MCP configuration changed"))}
            Ok(())
        };
        let pending=node_approval::begin(root,&summary,"mcp",&[],false,&authorize)?;
        let _operation=broker.reserve()?;
        let check=||{
            authorize()?;
            if pending.stopped(){return Err(invalid("MCP call stopped"))}
            selected(store,&self.revision,name).and_then(|current|{
                if !exposed(&current,tool)||serde_json::to_vec(&current)?!=serde_json::to_vec(&server)?{
                    return Err(invalid("MCP configuration changed"))
                }
                Ok(())
            })?;
            authorize()
        };
        check()?;
        let result=mcp_transport::invoke(&server,expected,args,&||pending.stopped()||authorize().is_err(),&check)?;
        check().map_err(|_|invalid("MCP_CALL_UNCERTAIN: call returned after cancellation or permission change; inspect external state, do not replay"))?;
        Ok(json!({"server":name,"name":tool,"result":result}))
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[tokio::test]
    async fn catalog_is_safe_inside_pi_reactor(){
        tokio::task::spawn_blocking(||{
            let dir=tempfile::tempdir().unwrap();
            let store=Store::new(dir.path().join("mcp.json"));
            let broker=Broker::default();
            let run=broker.snapshot(&store).unwrap();
            // The exact production boundary: synchronous guarded tool inside
            // Handle::block_on on a blocking worker, not a Tokio worker.
            tokio::runtime::Handle::current().block_on(async{
                let result=run.catalog(&broker,&store).unwrap();
                assert_eq!(result["servers"],json!([]));
                std::fs::write(dir.path().join("mcp.json"),b"invalid").unwrap();
                assert!(run.catalog(&broker,&store).is_err());
            });
        }).await.unwrap();
    }
    #[test]fn exposure_uses_exact_override_and_disabled_denies_all(){
        let mut server:Server=serde_json::from_value(json!({"command":"test","exposure":"hidden","toolExposure":{"visible":"direct"}})).unwrap();
        assert!(exposed(&server,"visible"));assert!(!exposed(&server,"other"));
        server.enabled=false;assert!(!exposed(&server,"visible"));
    }
    #[test]fn invalidation_revokes_prior_catalog(){
        let broker=Broker::default();
        assert!(broker.current(0));broker.invalidate();assert!(!broker.current(0));assert!(broker.current(1));
    }
}
