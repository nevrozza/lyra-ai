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
#[derive(Debug)]
struct NotExecuted(String);
impl std::fmt::Display for NotExecuted{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str(&self.0)}
}
impl std::error::Error for NotExecuted{}
pub(super) fn not_executed(error:&io::Error)->bool{
    error.get_ref().is_some_and(|e|e.is::<NotExecuted>())
}
#[derive(Clone)]
struct Verified{revision:String,summary:Value}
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
                    state.servers.insert(name.to_owned(),Verified{revision:revision.into(),summary:json!({"name":name,"tools":[],"exposed":0,"error":error.to_string(),"note":"Verification failed"})});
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
        state.servers.insert(name.to_owned(),Verified{revision:revision.into(),summary:summary.clone()});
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
            }else if run.is_some_and(|r|r.servers.contains(&name)&&!r.closed){
                // Startup diagnostics are not a live tool allowlist.
                format!("{name}: доступен; актуальные инструменты через list_mcp_tools")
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
        // Admit verified servers, even if they initially expose zero tools.
        // Dynamic capabilities are discovered on the actual Work connection.
        let servers=state.servers.iter().filter(|(_,v)|v.revision==revision&&v.summary["error"].is_null()).map(|(name,_)|name.clone()).collect();
        Ok(Run{epoch:state.epoch,revision,servers,page:None,connections:BTreeMap::new(),seen:BTreeSet::new(),repeatable:BTreeSet::new(),calls:BTreeMap::new(),total_calls:0,closed:false})
    }
}
pub(super) struct Run{
    epoch:u64,revision:String,servers:BTreeSet<String>,
    // Only a transient presentation snapshot for pagination, never admission.
    page:Option<(Option<String>,Vec<(String,Value)>)>,
    connections:BTreeMap<String,mcp_transport::Connection>,seen:BTreeSet<String>,repeatable:BTreeSet<String>,calls:BTreeMap<String,usize>,total_calls:usize,closed:bool,
}
impl Run{
    pub(super) fn available(&self)->bool{!self.servers.is_empty()&&!self.closed}
    fn check(&self,broker:&Broker,store:&Store)->io::Result<()>{
        if self.closed||!broker.current(self.epoch)||mcp_settings::revision(&load(store)?)!=self.revision{
            return Err(invalid("MCP run is closed or configuration changed; start a new Work run after verification"))
        }
        Ok(())
    }
    fn live_tools(&mut self,broker:&Broker,store:&Store,name:&str,check_access:&dyn Fn()->io::Result<()>)->io::Result<Vec<Value>>{
        self.check(broker,store)?;check_access()?;
        if !self.servers.contains(name){return Err(invalid("MCP server is not verified for this run"))}
        let server=selected(store,&self.revision,name)?;
        let epoch=self.epoch;
        let cancelled=||!broker.current(epoch)||check_access().is_err();
        let end=mcp_transport::deadline(&server);
        let result=(||{
            if !self.connections.contains_key(name){
                self.connections.insert(name.to_owned(),mcp_transport::Connection::open(&server,end,&cancelled)?);
            }
            self.connections.get_mut(name).ok_or_else(||invalid("MCP connection unavailable"))?.tools(end,&cancelled)
        })();
        // Do not silently reconnect a failed live session: it may have state.
        let tools=match result{Ok(tools)=>tools,Err(error)=>{self.closed=true;self.connections.clear();return Err(error)}};
        self.check(broker,store)?;check_access()?;
        Ok(tools.into_iter().filter(|tool|exposed(&server,tool["name"].as_str().unwrap_or_default())).collect())
    }
    pub(super) fn catalog(&mut self,broker:&Broker,store:&Store,request:&Value,check_access:&dyn Fn()->io::Result<()>)->io::Result<Value>{
        self.check(broker,store)?;check_access()?;
        let filter=request["server"].as_str().map(str::to_owned);
        if filter.as_ref().is_some_and(|name|!self.servers.contains(name)){return Err(invalid("MCP server is not verified for this run"))}
        let offset=request["offset"].as_u64().unwrap_or(0) as usize;
        if offset==0{
            let mut rows=Vec::new();
            for name in self.servers.iter().filter(|n|filter.as_ref().is_none_or(|f|f==*n)).cloned().collect::<Vec<_>>(){
                for tool in self.live_tools(broker,store,&name,check_access)?{rows.push((name.clone(),tool));}
            }
            self.page=Some((filter.clone(),rows));
        }
        let (_,all)=self.page.as_ref().filter(|(f,_)|f==&filter).ok_or_else(||invalid("MCP listing expired; start at offset 0"))?;
        if offset>all.len(){return Err(invalid("Invalid MCP listing offset"))}
        check_access()?;self.check(broker,store)?;
        let mut rows:BTreeMap<&str,Vec<&Value>>=BTreeMap::new();let mut size=0usize;let mut next=offset;
        for (name,tool) in all.iter().skip(offset){
            let bytes=serde_json::to_vec(tool)?.len()+name.len()+64;
            if size+bytes>MAX_CONTEXT{break}
            rows.entry(name.as_str()).or_default().push(tool);
            size+=bytes;next+=1;
        }
        Ok(json!({"servers":rows.iter().map(|(name,tools)|json!({"name":name,"tools":tools})).collect::<Vec<_>>(),
            "next_offset":(next<all.len()).then_some(next),"omitted":next<all.len(),"total":all.len(),
            "note":"Live session tools. List again to discover newly enabled tools; calls independently verify the live server. Use server and next_offset to page complete schemas. Never replay denied or uncertain calls."}))
    }
    pub(super) fn call(&mut self,broker:&Broker,store:&Store,root:&Path,scope:&TerminalScope,request:&Value,check_access:&dyn Fn()->io::Result<()>)->io::Result<Value>{
        let mut dispatched=false;
        self.page=None;
        let result=self.call_inner(broker,store,root,scope,request,check_access,&mut dispatched);
        match result{
            Err(error) if !dispatched=>Err(io::Error::other(NotExecuted(error.to_string()))),
            other=>other,
        }
    }
    fn call_inner(&mut self,broker:&Broker,store:&Store,root:&Path,scope:&TerminalScope,request:&Value,check_access:&dyn Fn()->io::Result<()>,dispatched:&mut bool)->io::Result<Value>{
        check_access()?;self.check(broker,store)?;
        let name=request["server"].as_str().filter(|s|server_name(s)).ok_or_else(||invalid("Invalid MCP server name"))?;
        let tool=request["name"].as_str().filter(|s|!s.is_empty()&&s.len()<=128).ok_or_else(||invalid("Invalid MCP tool name"))?;
        let args=request.get("arguments").filter(|v|v.is_object()).cloned().ok_or_else(||invalid("Expected MCP arguments object"))?;
        let server=selected(store,&self.revision,name)?;
        if !exposed(&server,tool){return Err(invalid("MCP tool is not exposed"))}
        if serde_json::to_vec(&args)?.len()>server.args_limit(){return Err(invalid("MCP arguments exceed configured limit"))}
        if self.total_calls>=MAX_TOTAL_CALLS||self.calls.get(name).copied().unwrap_or(0)>=server.calls_limit(){return Err(invalid("MCP call limit reached"))}
        // The live server is the authority on current tools, not the startup
        // probe or a previous list_mcp_tools response.
        let expected=self.live_tools(broker,store,name,check_access)?.into_iter().find(|t|t["name"]==tool)
            .ok_or_else(||invalid("MCP_TOOL_NOT_FOUND: tool is not available on the live server; use list_mcp_tools and choose an available tool"))?;
        let key=serde_json::to_string(&json!([name,tool,args]))?;
        let read_only=expected["annotations"]["readOnlyHint"]==true&&expected["annotations"]["destructiveHint"]!=true;
        if !self.seen.insert(key.clone())&&!(read_only&&self.repeatable.remove(&key)){return Err(invalid("Repeated potentially effectful or unsuccessful MCP call; do not retry"))}
        *self.calls.entry(name.to_owned()).or_default()+=1;self.total_calls+=1;
        let result=self.invoke(broker,store,root,scope,name,tool,&expected,args,check_access,dispatched);
        if read_only&&result.as_ref().is_ok_and(|v|v["result"]["is_error"]==false&&v["result"]["result_omitted"]!=true){self.repeatable.insert(key);}
        // A correlated protocol rejection did not run the method. Keep the
        // live session for corrected calls, but the exact rejected key remains
        // in seen. Permission denials, transport failures and uncertain effects
        // still close the capability; never reconnect or replay automatically.
        if result.as_ref().is_err_and(|err|!mcp_transport::request_rejected(err)){self.closed=true;self.connections.clear();}
        result
    }
    fn invoke(&mut self,broker:&Broker,store:&Store,root:&Path,scope:&TerminalScope,name:&str,tool:&str,expected:&Value,args:Value,check_access:&dyn Fn()->io::Result<()>,dispatched:&mut bool)->io::Result<Value>{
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
        let pending=node_approval::begin_mcp(root,&summary,server.access,u64::from(server.timeout_secs()),scope,&authorize)?;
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
        let result=mcp_transport::invoke_connected_tracked(connection,expected,args,end,&cancelled,&check,dispatched)?;
        check().map_err(|_|invalid("MCP_CALL_UNCERTAIN: call returned after cancellation or permission change; inspect external state, do not replay"))?;
        Ok(json!({"server":name,"name":tool,"result":result,"catalog_refresh_required":false}))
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
    #[cfg(unix)]
    #[tokio::test]
    async fn live_invocation_does_not_require_a_previous_listing(){
        tokio::task::spawn_blocking(||{
            // The real approval mailbox expects the Client data root to exist.
            // Keep the isolated root alive for the lifetime of the test process.
            static TEST_CLIENT_DATA:std::sync::OnceLock<tempfile::TempDir>=std::sync::OnceLock::new();
            crate::CLIENT_DATA.get_or_init(||TEST_CLIENT_DATA.get_or_init(||tempfile::tempdir().unwrap()).path().to_path_buf());
            let dir=tempfile::tempdir().unwrap();
            let path=dir.path().join("mcp.json");
            let script=r#"enabled=no
while IFS= read -r line; do
id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
case "$line" in
  *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{"listChanged":true}}}}\n' "$id" ;;
  *'"method":"tools/list"'*) if [ "$enabled" = yes ]; then
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"enable","inputSchema":{"type":"object"}},{"name":"scene","inputSchema":{"type":"object"}}]}}\n' "$id"
    else printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"enable","inputSchema":{"type":"object"}}]}}\n' "$id"; fi ;;
  *'"method":"tools/call"'*) case "$line" in
    *'"reject":true'*) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"invalid arguments"}}\n' "$id"; continue ;;
    *'"drop":true'*) exit 0 ;;
    *'"name":"enable"'*) enabled=yes; printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}';;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"done"}]}}\n' "$id" ;;
esac
done"#;
            std::fs::write(&path,json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",script],"access":"allowed","timeout":5,"toolExposure":{"hidden":"hidden"}}}}).to_string()).unwrap();
            let store=Store::new(path);let broker=Broker::default();
            broker.probe_all(&store,&||false);
            let mut run=broker.snapshot(&store).unwrap();
            let scope=TerminalScope{project:"a".repeat(32),group:None,task:"b".repeat(32)};
            let request=|name:&str|json!({"server":"local","name":name,"arguments":{}});
            // Unknown and hidden names cannot dispatch or close a usable session.
            for name in ["scene","hidden"]{
                let error=run.call(&broker,&store,dir.path(),&scope,&request(name),&||Ok(())).unwrap_err();
                assert!(not_executed(&error));assert!(run.available());
            }
            assert_eq!(run.total_calls,0);
            assert!(run.page.is_none());
            let rejected=json!({"server":"local","name":"enable","arguments":{"reject":true}});
            let err=run.call(&broker,&store,dir.path(),&scope,&rejected,&||Ok(())).unwrap_err();
            assert!(not_executed(&err));assert!(err.to_string().contains("-32602"));assert!(run.available());
            let err=run.call(&broker,&store,dir.path(),&scope,&rejected,&||Ok(())).unwrap_err();
            assert!(not_executed(&err));assert!(err.to_string().contains("Repeated"));assert!(run.available());
            run.call(&broker,&store,dir.path(),&scope,&request("enable"),&||Ok(())).unwrap();
            assert!(run.page.is_none());
            let result=run.call(&broker,&store,dir.path(),&scope,&request("scene"),&||Ok(())).unwrap();
            assert_eq!(result["result"]["text"],json!(["done"]));
            assert_eq!(run.total_calls,3);
            assert!(run.page.is_none());
            let lost=json!({"server":"local","name":"scene","arguments":{"drop":true}});
            let err=run.call(&broker,&store,dir.path(),&scope,&lost,&||Ok(())).unwrap_err();
            assert!(!not_executed(&err));assert!(err.to_string().contains("MCP_CALL_UNCERTAIN"));
            assert!(err.to_string().contains("MCP response closed"));assert!(!run.available());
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
