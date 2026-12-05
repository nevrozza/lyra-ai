//! Client-owned MCP admission. Only a successful probe
//! publishes capabilities. Each invocation is approved for the exact saved
//! server, discovered tool and arguments; nothing grants a shell to a node.
use std::{collections::{BTreeMap,BTreeSet},io,path::Path,sync::Mutex};
use lyra_workspace::mcp_settings::{self,AccessMode,Exposure,Server,Store};
use serde_json::{Value,json};
use crate::{mcp_transport,node_approval,workspace_policy::TerminalScope};

const MAX_SERVERS:usize=16;
const MAX_CONTEXT:usize=32*1024;
const MAX_TOTAL_CALLS:usize=1024;
fn invalid(s:&str)->io::Error{io::Error::other(s)}
#[derive(Clone)]
struct Verified{revision:String,tools:Vec<Value>,summary:Value}
#[derive(Default)]
struct State{epoch:u64,servers:BTreeMap<String,Verified>}
#[derive(Default)]
pub(super) struct Broker{state:Mutex<State>}
fn load(store:&Store)->io::Result<mcp_settings::Config>{
    store.load_blocking()
}
fn server_name(name:&str)->bool{
    !name.is_empty()&&name.len()<=128&&name.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'_'|b'-'))
}
fn exposed(server:&Server,name:&str)->bool{
    server.enabled&&server.access!=AccessMode::Disabled&&matches!(server.tool_exposure.get(name).unwrap_or(&server.exposure),Exposure::Direct)
}
fn selected(store:&Store,revision:&str,name:&str)->io::Result<Server>{
    let config=load(store)?;
    if mcp_settings::revision(&config)!=revision{return Err(invalid("MCP configuration changed; test the server again"))}
    config.mcp_servers.get(name).filter(|s|s.enabled&&s.access!=AccessMode::Disabled).cloned().ok_or_else(||invalid("MCP server is disabled or unavailable"))
}
impl Broker{
    pub(super) fn invalidate(&self){
        let mut state=self.state.lock().expect("MCP catalog lock");
        state.epoch=state.epoch.checked_add(1).expect("MCP generation exhausted");
        state.servers.clear();
    }
    fn current(&self,epoch:u64)->bool{self.state.lock().expect("MCP catalog lock").epoch==epoch}
    pub(super) fn probe(&self,store:&Store,name:&str,revision:&str)->io::Result<Value>{
        self.probe_with_stop(store,name,revision,&||false)
    }
    fn probe_with_stop(&self,store:&Store,name:&str,revision:&str,stopped:&dyn Fn()->bool)->io::Result<Value>{
        if !server_name(name){return Err(invalid("Invalid MCP server name"))}
        let server=selected(store,revision,name)?;
        let epoch={
            let mut state=self.state.lock().expect("MCP catalog lock");
            if state.servers.len()>=MAX_SERVERS&&!state.servers.contains_key(name){return Err(invalid("Verified MCP server limit reached"))}
            state.servers.remove(name);
            state.epoch
        };
        let tools=match mcp_transport::discover(&server,&||stopped()||!self.current(epoch)){
            Ok(tools)=>tools,
            Err(error)=>{
                let mut state=self.state.lock().expect("MCP catalog lock");
                if state.epoch==epoch&&!stopped()&&(state.servers.len()<MAX_SERVERS||state.servers.contains_key(name)){
                    state.servers.insert(name.to_owned(),Verified{revision:revision.into(),tools:Vec::new(),summary:json!({"name":name,"tools":[],"exposed":0,"error":error.to_string(),"note":"Verification failed"})});
                }
                return Err(error)
            }
        };
        selected(store,revision,name)?;
        let direct=tools.iter().filter(|tool|exposed(&server,tool["name"].as_str().unwrap_or_default())).cloned().collect::<Vec<_>>();
        let mut state=self.state.lock().expect("MCP catalog lock");
        if state.epoch!=epoch||stopped(){return Err(invalid("MCP configuration changed or verification stopped"))}
        if state.servers.len()>=MAX_SERVERS&&!state.servers.contains_key(name){return Err(invalid("Verified MCP server limit reached"))}
        let summary=json!({"name":name,"tools":tools.iter().map(|tool|json!({"name":tool["name"],"exposed":exposed(&server,tool["name"].as_str().unwrap_or_default())})).collect::<Vec<_>>(),
            "exposed":direct.len(),"access":server.access,"note":"Verified on Client; calls follow the owner-selected server access policy."});
        state.servers.insert(name.to_owned(),Verified{revision:revision.into(),tools:direct,summary:summary.clone()});
        Ok(summary)
    }
    pub(super) fn probe_all(&self,store:&Store,stopped:&(dyn Fn()->bool+Sync)){
        let Ok(config)=load(store) else{return};
        let revision=mcp_settings::revision(&config);
        let names=config.mcp_servers.into_iter().filter(|(_,s)|s.enabled&&s.access!=AccessMode::Disabled).map(|(name,_)|name).take(MAX_SERVERS).collect::<Vec<_>>();
        let handle=tokio::runtime::Handle::current();
        // Bound startup fan-out. A slow or offline server does not block all
        // other servers, nor the owner's dashboard or other Work sessions.
        for batch in names.chunks(4){
            if stopped(){break}
            std::thread::scope(|scope|{
                for name in batch{
                    let handle=handle.clone();let revision=&revision;
                    scope.spawn(move||{let _runtime=handle.enter();let _=self.probe_with_stop(store,name,revision,stopped);});
                }
            });
        }
    }
    pub(super) fn diagnostics(&self,store:&Store,run:Option<&Run>)->String{
        let Ok(config)=load(store) else{return "Конфигурация MCP недоступна".into()};
        if config.mcp_servers.is_empty(){return "MCP-серверы не настроены".into()}
        let revision=mcp_settings::revision(&config);
        let state=self.state.lock().expect("MCP catalog lock");
        let mut lines=Vec::new();
        for (name,server) in config.mcp_servers{
            let row=if !server.enabled||server.access==AccessMode::Disabled{
                format!("{name}: отключён")
            }else if let Some(tools)=run.and_then(|r|r.entries.get(&name)){
                let names=tools.iter().filter_map(|tool|tool["name"].as_str()).take(24).collect::<Vec<_>>();
                format!("{name}: {} доступно ({})",tools.len(),names.join(", "))
            }else if let Some(v)=state.servers.get(&name).filter(|v|v.revision==revision){
                if v.summary["error"].is_string(){format!("{name}: ошибка проверки")}else{format!("{name}: нет доступных инструментов в этом Work")}
            }else{format!("{name}: не проверен / проверяется")};
            lines.push(row);
        }
        let text=lines.join("\n");
        text[..text.floor_char_boundary(text.len().min(4096))].to_owned()
    }
    pub(super) fn view(&self,revision:&str)->Vec<Value>{
        self.state.lock().expect("MCP catalog lock").servers.values().filter(|v|v.revision==revision).map(|v|v.summary.clone()).collect()
    }
    pub(super) fn snapshot(&self,store:&Store)->io::Result<Run>{
        let revision=mcp_settings::revision(&load(store)?);
        let state=self.state.lock().expect("MCP catalog lock");
        let entries=state.servers.iter().filter(|(_,v)|v.revision==revision&&!v.tools.is_empty()).map(|(name,v)|(name.clone(),v.tools.clone())).collect();
        Ok(Run{epoch:state.epoch,revision,entries,connections:BTreeMap::new(),dirty:true,seen:BTreeSet::new(),repeatable:BTreeSet::new(),calls:BTreeMap::new(),total_calls:0,closed:false})
    }
}
pub(super) struct Run{
    epoch:u64,revision:String,entries:BTreeMap<String,Vec<Value>>,
    connections:BTreeMap<String,mcp_transport::Connection>,dirty:bool,seen:BTreeSet<String>,repeatable:BTreeSet<String>,calls:BTreeMap<String,usize>,total_calls:usize,closed:bool,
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
            "note":"Live session catalog. After any tool call, list again to discover enabled/disabled tools. Use server and next_offset to page complete schemas. Each invocation follows its server access policy. Never replay denied or uncertain calls."}))
    }
    pub(super) fn call(&mut self,broker:&Broker,store:&Store,root:&Path,scope:&TerminalScope,request:&Value,check_access:&dyn Fn()->io::Result<()>)->io::Result<Value>{
        check_access()?;self.check(broker,store)?;
        let name=request["server"].as_str().filter(|s|server_name(s)).ok_or_else(||invalid("Invalid MCP server name"))?;
        let tool=request["name"].as_str().filter(|s|!s.is_empty()&&s.len()<=128).ok_or_else(||invalid("Invalid MCP tool name"))?;
        let args=request.get("arguments").filter(|v|v.is_object()).cloned().ok_or_else(||invalid("Expected MCP arguments object"))?;
        let server=selected(store,&self.revision,name)?;
        if serde_json::to_vec(&args)?.len()>server.args_limit(){return Err(invalid("MCP arguments exceed configured limit"))}
        let expected=self.entries.get(name).and_then(|tools|tools.iter().find(|t|t["name"]==tool)).cloned().ok_or_else(||invalid("MCP tool not in this run's verified catalog"))?;
        let key=serde_json::to_string(&json!([name,tool,args]))?;
        let count=self.calls.entry(name.to_owned()).or_default();
        if self.total_calls>=MAX_TOTAL_CALLS||*count>=server.calls_limit(){return Err(invalid("MCP call limit reached"))}
        // An explicitly read-only hint permits intentional repeated reads,
        // never automatic replay of a failed/uncertain invocation.
        let read_only=expected["annotations"]["readOnlyHint"]==true&&expected["annotations"]["destructiveHint"]!=true;
        if !self.seen.insert(key.clone())&&!(read_only&&self.repeatable.remove(&key)){return Err(invalid("Repeated potentially effectful or unsuccessful MCP call; do not retry"))}
        *count+=1;self.total_calls+=1;
        let result=self.invoke(broker,store,root,scope,name,tool,&expected,args,check_access);
        if read_only&&result.as_ref().is_ok_and(|v|v["result"]["is_error"]==false&&v["result"]["result_omitted"]!=true){self.repeatable.insert(key);}
        self.dirty=true;
        // Any interrupted or refused invocation closes this run's MCP capability.
        // This is intentional: the model cannot rephrase a denied/uncertain call.
        if result.is_err(){self.closed=true;self.connections.clear();}
        result
    }
    fn invoke(&mut self,broker:&Broker,store:&Store,root:&Path,scope:&TerminalScope,name:&str,tool:&str,expected:&Value,args:Value,check_access:&dyn Fn()->io::Result<()>)->io::Result<Value>{
        let server=selected(store,&self.revision,name)?;
        if !exposed(&server,tool){return Err(invalid("MCP tool is not exposed"))}
        let summary=serde_json::to_string(&json!({"server":name,"tool":tool,"arguments":args}))?;
        // Reuse the private, one-use owner mailbox, not the native shell.
        // The entire exact invocation is displayed; no credential config is included.
        if summary.len()>18*1024{return Err(invalid("MCP approval payload exceeds limit"))}
        let epoch=self.epoch;
        let revision=self.revision.clone();
        let authorize=||{
            check_access()?;
            if !broker.current(epoch){return Err(invalid("MCP configuration changed"))}
            Ok(())
        };
        let pending=node_approval::begin_mcp(root,&summary,server.access,u64::from(server.timeout.unwrap_or(30).clamp(1,mcp_settings::MAX_TIMEOUT_SECS)),scope,&authorize)?;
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
    #[cfg(unix)]
    #[tokio::test]
    async fn independent_work_catalogs_use_concurrent_sessions(){
        tokio::task::spawn_blocking(||{
            let dir=tempfile::tempdir().unwrap();
            let path=dir.path().join("mcp.json");
            let script=r#"while IFS= read -r line; do
id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
case "$line" in
  *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}}}}\n' "$id" ;;
  *'"method":"tools/list"'*) sleep 0.3; printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"read","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}]}}\n' "$id" ;;
esac
done"#;
            std::fs::write(&path,json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",script],"timeout":5}}}).to_string()).unwrap();
            let store=Store::new(path);let broker=Broker::default();
            broker.probe_all(&store,&||false);
            let mut first=broker.snapshot(&store).unwrap();let mut second=broker.snapshot(&store).unwrap();
            assert!(first.available()&&second.available());
            let handle=tokio::runtime::Handle::current();
            let barrier=std::sync::Barrier::new(2);
            std::thread::scope(|scope|{
                let a=scope.spawn(||{let _runtime=handle.enter();barrier.wait();first.catalog(&broker,&store,&json!({}),&||Ok(())).unwrap()});
                let b=scope.spawn(||{let _runtime=handle.enter();barrier.wait();second.catalog(&broker,&store,&json!({}),&||Ok(())).unwrap()});
                assert_eq!(a.join().unwrap()["total"],1);assert_eq!(b.join().unwrap()["total"],1);
            });
        }).await.unwrap();
    }
    #[test]fn disabled_policy_overrides_exposure(){
        let server:Server=serde_json::from_value(json!({"command":"test","access":"disabled","toolExposure":{"visible":"direct"}})).unwrap();
        assert!(!exposed(&server,"visible"));
    }
    #[test]fn diagnostics_does_not_disclose_command_or_credentials(){
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("mcp.json");
        std::fs::write(&path,json!({"mcpServers":{"game":{"command":"secret-command","env":{"TOKEN":"secret-value"}}}}).to_string()).unwrap();
        let store=Store::new(path);let broker=Broker::default();
        let text=broker.diagnostics(&store,None);
        assert!(text.contains("game"));assert!(!text.contains("secret"));
    }
    #[test]fn invalidation_revokes_prior_catalog(){
        let broker=Broker::default();
        assert!(broker.current(0));broker.invalidate();assert!(!broker.current(0));assert!(broker.current(1));
    }
}
