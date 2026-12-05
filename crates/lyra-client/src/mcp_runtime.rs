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
const MAX_CALLS:usize=64;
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
        let entries=state.servers.iter().filter(|(_,v)|v.revision==revision&&!v.tools.is_empty()).map(|(name,v)|(name.clone(),v.tools.clone())).collect();
        Ok(Run{epoch:state.epoch,revision,entries,connections:BTreeMap::new(),dirty:true,seen:BTreeSet::new(),closed:false})
    }
}
pub(super) struct Run{
    epoch:u64,revision:String,entries:BTreeMap<String,Vec<Value>>,
    connections:BTreeMap<String,mcp_transport::Connection>,dirty:bool,seen:BTreeSet<String>,closed:bool,
}
impl Run{
    pub(super) fn available(&self)->bool{!self.entries.is_empty()&&!self.closed}
    fn check(&self,broker:&Broker,store:&Store)->io::Result<()>{
        if self.closed||!broker.current(self.epoch)||mcp_settings::revision(&load(store)?)!=self.revision{
            return Err(invalid("MCP run is closed or configuration changed; start a new Work run after verification"))
        }
        Ok(())
    }
    pub(super) fn catalog(&mut self,broker:&Broker,store:&Store,request:&Value,check_access:&dyn Fn()->io::Result<()>)->io::Result<Value>{
        self.check(broker,store)?;check_access()?;
        let filter=request["server"].as_str();
        if filter.is_some_and(|name|!self.entries.contains_key(name)){return Err(invalid("MCP server is not verified for this run"))}
        let offset=request["offset"].as_u64().unwrap_or(0) as usize;
        // A fresh list starts a new discovery snapshot. Pagination reads
        // that same snapshot; each call also invalidates it.
        if self.dirty||offset==0{
            let _operation=broker.reserve()?;
            let epoch=self.epoch;
            let cancelled=||!broker.current(epoch)||check_access().is_err();
            for name in self.entries.keys().filter(|n|filter.is_none_or(|f|f==n.as_str())).cloned().collect::<Vec<_>>(){
                let server=selected(store,&self.revision,&name)?;
                let end=mcp_transport::deadline(&server);
                let result=(||{
                    if !self.connections.contains_key(&name){
                        self.connections.insert(name.clone(),mcp_transport::Connection::open(&server,end,&cancelled)?);
                    }
                    self.connections.get_mut(&name).ok_or_else(||invalid("MCP connection unavailable"))?.tools(end,&cancelled)
                })();
                let tools=match result{Ok(tools)=>tools,Err(error)=>{self.closed=true;self.connections.clear();return Err(error)}};
                self.entries.insert(name,tools.into_iter().filter(|tool|exposed(&server,tool["name"].as_str().unwrap_or_default())).collect());
            }
            self.dirty=false;
        }
        check_access()?;self.check(broker,store)?;
        let all=self.entries.iter().filter(|(n,_)|filter.is_none_or(|f|f==n.as_str())).flat_map(|(n,tools)|tools.iter().map(move|t|(n,t))).collect::<Vec<_>>();
        let mut rows:BTreeMap<&str,Vec<&Value>>=BTreeMap::new();let mut size=0usize;let mut next=offset;
        for (name,tool) in all.iter().skip(offset){
            let bytes=serde_json::to_vec(tool)?.len()+name.len()+64;
            if size+bytes>MAX_CONTEXT{break}
            rows.entry(name.as_str()).or_default().push(tool);
            size+=bytes;next+=1;
        }
        Ok(json!({"servers":rows.iter().map(|(name,tools)|json!({"name":name,"tools":tools})).collect::<Vec<_>>(),
            "next_offset":(next<all.len()).then_some(next),"omitted":next<all.len(),"total":all.len(),
            "note":"Live session catalog. After any tool call, list again to discover enabled/disabled tools. Use server and next_offset to page complete schemas. Every exact invocation requires owner approval. Never replay denied or uncertain calls."}))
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
        self.dirty=true;
        // Any interrupted or refused invocation closes this run's MCP capability.
        // This is intentional: the model cannot rephrase a denied/uncertain call.
        if result.is_err(){self.closed=true;self.connections.clear();}
        result
    }
    fn invoke(&mut self,broker:&Broker,store:&Store,root:&Path,name:&str,tool:&str,expected:&Value,args:Value,check_access:&dyn Fn()->io::Result<()>)->io::Result<Value>{
        let server=selected(store,&self.revision,name)?;
        if !exposed(&server,tool){return Err(invalid("MCP tool is not exposed"))}
        let summary=serde_json::to_string_pretty(&json!({"server":name,"tool":tool,"arguments":args}))?;
        // Reuse the private, one-use owner mailbox, not the native shell.
        // The entire exact invocation is displayed; no credential config is included.
        if summary.len()>12*1024{return Err(invalid("MCP approval payload exceeds limit"))}
        let epoch=self.epoch;
        let revision=self.revision.clone();
        let authorize=||{
            check_access()?;
            if !broker.current(epoch){return Err(invalid("MCP configuration changed"))}
            Ok(())
        };
        let pending=node_approval::begin(root,&summary,"mcp",&[],false,&authorize)?;
        let _operation=broker.reserve()?;
        let check=||{
            authorize()?;
            if pending.stopped(){return Err(invalid("MCP call stopped"))}
            selected(store,&revision,name).and_then(|current|{
                if !exposed(&current,tool)||serde_json::to_vec(&current)?!=serde_json::to_vec(&server)?{
                    return Err(invalid("MCP configuration changed"))
                }
                Ok(())
            })?;
            authorize()
        };
        check()?;
        let cancelled=||pending.stopped()||authorize().is_err();
        let end=mcp_transport::deadline(&server);
        if !self.connections.contains_key(name){
            self.connections.insert(name.to_owned(),mcp_transport::Connection::open(&server,end,&cancelled)?);
        }
        let connection=self.connections.get_mut(name).ok_or_else(||invalid("MCP connection unavailable"))?;
        let result=mcp_transport::invoke_connected(connection,expected,args,end,&cancelled,&check)?;
        check().map_err(|_|invalid("MCP_CALL_UNCERTAIN: call returned after cancellation or permission change; inspect external state, do not replay"))?;
        Ok(json!({"server":name,"name":tool,"result":result,"catalog_refresh_required":true}))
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
            let mut run=broker.snapshot(&store).unwrap();
            // The exact production boundary: synchronous guarded tool inside
            // Handle::block_on on a blocking worker, not a Tokio worker.
            tokio::runtime::Handle::current().block_on(async{
                let result=run.catalog(&broker,&store,&json!({}),&||Ok(())).unwrap();
                assert_eq!(result["servers"],json!([]));
                std::fs::write(dir.path().join("mcp.json"),b"invalid").unwrap();
                assert!(run.catalog(&broker,&store,&json!({}),&||Ok(())).is_err());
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
