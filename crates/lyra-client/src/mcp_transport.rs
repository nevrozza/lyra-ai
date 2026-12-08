//! Native, bounded MCP transport on the Client. No credentials in worker RPC,
//! no automatic tool-call retry, no dependency on a second Node.js runtime.
use std::{collections::{BTreeMap,BTreeSet},future::Future,io::{self,BufRead,Read},process::Stdio,sync::atomic::{AtomicBool,Ordering},time::{Duration,Instant}};
use lyra_workspace::{mcp_settings::Server,process_tree::Tree};
use serde_json::{Value,json};
use tokio::{io::{AsyncBufReadExt,AsyncReadExt,AsyncWriteExt,BufReader},process::{Child,Command},runtime::Handle};
const VERSION:&str="2025-03-26";
// Hard wire ceiling including JSON-RPC framing, independent of Pi.
const MAX_RESPONSE:usize=lyra_workspace::mcp_settings::MAX_RESULT_KIB*1024+1024*1024;
const MAX_TOOLS:usize=512;
const MAX_CATALOG:usize=1024*1024;
fn error(s:&str)->io::Error{io::Error::other(s)}
// Only protocol-level rejections that precede method execution are settled.
// Internal/server-defined errors can follow a side effect. Never trust raw
// server messages (which can include credentials) in persistent diagnostics.
#[derive(Debug)]
struct RequestRejected(i64);
impl std::fmt::Display for RequestRejected{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{
        write!(f,"MCP request rejected before execution (JSON-RPC {})",self.0)
    }
}
impl std::error::Error for RequestRejected{}
pub(super) fn request_rejected(err:&io::Error)->bool{
    err.get_ref().is_some_and(|e|e.is::<RequestRejected>())
}
fn after_dispatch(result:io::Result<Value>,dispatched:&mut bool)->io::Result<Value>{
    match result{
        Err(err) if request_rejected(&err)=>{*dispatched=false;Err(err)},
        Err(err)=>Err(error(&format!("MCP_CALL_UNCERTAIN: tool may have executed; do not retry automatically; cause: {err}"))),
        Ok(value)=>Ok(value),
    }
}
fn http_failure(err:ureq::Error)->io::Error{
    match err{
        ureq::Error::Status(status,_)=>error(&format!("MCP HTTP status {status}")),
        ureq::Error::Transport(transport)=>{
            let mut cause=std::error::Error::source(&transport);
            while let Some(err)=cause{
                if let Some(io)=err.downcast_ref::<io::Error>(){
                    return error(&format!("MCP HTTP transport failure ({:?}; {:?})",transport.kind(),io.kind()))
                }
                cause=err.source();
            }
            error(&format!("MCP HTTP transport failure ({:?})",transport.kind()))
        }
    }
}
fn remaining(deadline:Instant,cancelled:&dyn Fn()->bool)->io::Result<Duration>{
    let left=deadline.saturating_duration_since(Instant::now());
    if cancelled(){return Err(error("MCP operation cancelled"))}
    if left.is_zero(){return Err(error("MCP operation timed out"))}
    Ok(left)
}
fn expand(value:&str)->io::Result<String>{
    let mut result=String::new();let mut rest=value;
    while let Some(index)=rest.find("${"){
        result.push_str(&rest[..index]);let tail=&rest[index+2..];
        let end=tail.find('}').ok_or_else(||error("Invalid MCP environment reference"))?;
        let name=&tail[..end];
        if name.is_empty(){return Err(error("Invalid MCP environment reference"))}
        result.push_str(&std::env::var(name).map_err(|_|error("MCP environment variable unavailable"))?);
        rest=&tail[end+1..];
    }
    result.push_str(rest);Ok(result)
}
fn expanded(values:&BTreeMap<String,String>)->io::Result<BTreeMap<String,String>>{
    values.iter().map(|(k,v)|Ok((k.clone(),expand(v)?))).collect()
}
fn response(message:Value,id:u64)->io::Result<Option<Value>>{
    if message["jsonrpc"]!="2.0"||message.get("method").is_some()||message["id"].as_u64()!=Some(id){return Ok(None)}
    if let Some(rpc_error)=message.get("error"){
        if message.get("result").is_some()||!rpc_error["message"].is_string(){return Err(error("Invalid MCP JSON-RPC error response"))}
        let code=rpc_error["code"].as_i64().ok_or_else(||error("Invalid MCP JSON-RPC error code"))?;
        if matches!(code,-32700|-32600|-32601|-32602){return Err(io::Error::other(RequestRejected(code)))}
        return Err(error(&format!("MCP server returned JSON-RPC error {code}")))
    }
    let result=message.get("result").filter(|v|v.is_object()).cloned().ok_or_else(||error("Invalid MCP result"))?;
    Ok(Some(result))
}
// The Pi callback already executes inside Handle::block_on, on a
// blocking worker. Entering that runtime again panics. Drive the stdio
// future on a scoped native thread; the Client's main reactor continues
// driving process I/O. Keep permission/cancellation checks on the caller
// because guarded workspace state is not transferable to another thread.
// Scope joins before returning, so no MCP request outlives its tool call.
fn stdio_wait<T:Send>(future:impl Future<Output=io::Result<T>>+Send,deadline:Instant,cancelled:&dyn Fn()->bool)->io::Result<T>{
    let timeout=remaining(deadline,cancelled)?;
    let handle=Handle::try_current().map_err(|_|error("MCP runtime unavailable"))?;
    let stop=AtomicBool::new(false);
    std::thread::scope(|scope|{
        let stop_ref=&stop;
        let worker=std::thread::Builder::new().name("lyra-mcp-stdio".into()).spawn_scoped(scope,move||{
            handle.block_on(async{
                tokio::select!{
                    result=tokio::time::timeout(timeout,future)=>result.map_err(|_|error("MCP operation timed out"))?,
                    _=async{while !stop_ref.load(Ordering::Acquire){tokio::time::sleep(Duration::from_millis(25)).await;}}=>Err(error("MCP operation cancelled")),
                }
            })
        })?;
        while !worker.is_finished(){
            if cancelled()||Instant::now()>=deadline{stop.store(true,Ordering::Release);}
            std::thread::sleep(Duration::from_millis(10));
        }
        let result=worker.join().map_err(|_|error("MCP stdio worker failed"))?;
        remaining(deadline,cancelled)?;
        result
    })
}
struct Local{
    _tree:Tree,_child:Child,input:tokio::process::ChildStdin,output:BufReader<tokio::process::ChildStdout>,
}
impl Local{
    async fn start(server:&Server)->io::Result<Self>{
        let program=server.command.as_deref().ok_or_else(||error("Missing MCP command"))?;
        let env=expanded(&server.env)?;
        let spawn=|program:&str|{
            let mut cmd=Command::new(program);
            cmd.args(&server.args).envs(&env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
            if let Some(cwd)=&server.cwd{cmd.current_dir(cwd);}
            #[cfg(unix)] cmd.process_group(0);
            cmd.spawn()
        };
        let child=spawn(program);
        #[cfg(windows)]
        let child=if child.as_ref().is_err_and(|e|e.kind()==io::ErrorKind::NotFound)&&std::path::Path::new(program).extension().is_none(){
            spawn(&format!("{program}.cmd"))
        }else{child};
        let mut child=child.map_err(|_|error("Cannot start MCP server; check command and working directory"))?;
        let tree=Tree::attach(&child).map_err(|_|error("Cannot supervise MCP server process"))?;
        let input=child.stdin.take().ok_or_else(||error("Missing MCP stdin"))?;
        let output=BufReader::new(child.stdout.take().ok_or_else(||error("Missing MCP stdout"))?);
        Ok(Self{_tree:tree,_child:child,input,output})
    }
    async fn send(&mut self,body:Value)->io::Result<()>{
        self.input.write_all(format!("{body}\n").as_bytes()).await.map_err(|_|error("MCP server input closed"))
    }
    async fn exchange(&mut self,body:Value,id:Option<u64>)->io::Result<Value>{
        self.send(body).await?;
        let Some(id)=id else{return Ok(json!({}))};
        let mut total=0usize;
        for _ in 0..256{
            let mut line=Vec::new();
            let count=AsyncReadExt::take(&mut self.output,(MAX_RESPONSE-total+1) as u64).read_until(b'\n',&mut line).await.map_err(|_|error("Cannot read MCP response"))?;
            total+=count;
            if count==0||total>MAX_RESPONSE{return Err(error("MCP response closed or exceeded limit"))}
            let Ok(message)=serde_json::from_slice::<Value>(&line) else{continue};
            if message["jsonrpc"]=="2.0"&&message.get("method").is_some(){
                // No server-initiated sampling, elicitation, filesystem roots or tools.
                if let Some(request_id)=message.get("id"){
                    let reply=if message["method"]=="ping"{json!({"jsonrpc":"2.0","id":request_id,"result":{}})}
                        else{json!({"jsonrpc":"2.0","id":request_id,"error":{"code":-32601,"message":"Unsupported Client request"}})};
                    self.send(reply).await?;
                }
                continue
            }
            if let Some(value)=response(message,id)?{return Ok(value)}
        }
        Err(error("Too many MCP messages without response"))
    }
}
struct Http{
    agent:ureq::Agent,url:String,headers:BTreeMap<String,String>,session:Option<String>,version:String,
}
impl Http{
    fn new(server:&Server)->io::Result<Self>{
        let headers=expanded(&server.headers)?;
        for (key,value) in &headers{
            if matches!(key.to_ascii_lowercase().as_str(),"host"|"content-length"|"transfer-encoding"|"connection"|"upgrade"|"proxy-authorization"|"mcp-session-id"|"mcp-protocol-version")||value.contains(['\r','\n','\0']){
                return Err(error("Unsafe configured MCP HTTP header"))
            }
        }
        let timeout=Duration::from_secs(u64::from(server.timeout_secs()));
        let agent=ureq::AgentBuilder::new().try_proxy_from_env(false).redirects(0)
            .timeout_connect(timeout.min(Duration::from_secs(8))).timeout_read(timeout).timeout_write(timeout).build();
        Ok(Self{agent,url:server.url.clone().ok_or_else(||error("Missing MCP URL"))?,headers,session:None,version:VERSION.into()})
    }
    fn request(&self,method:&str,timeout:Duration)->ureq::Request{
        let mut req=self.agent.request(method,&self.url).timeout(timeout);
        for (key,value) in &self.headers{req=req.set(key,value);}
        req=req.set("Accept","application/json, text/event-stream").set("Content-Type","application/json").set("MCP-Protocol-Version",&self.version);
        if let Some(session)=&self.session{req=req.set("Mcp-Session-Id",session);}
        req
    }
    fn exchange(&mut self,body:Value,id:Option<u64>,deadline:Instant,cancelled:&dyn Fn()->bool)->io::Result<Value>{
        let res=self.request("POST",remaining(deadline,cancelled)?).send_json(body.clone()).map_err(http_failure)?;
        if !(200..300).contains(&res.status()){return Err(error(&format!("MCP HTTP status {}",res.status())))}
        if body["method"]=="initialize"{
            if let Some(session)=res.header("Mcp-Session-Id"){
                if session.is_empty()||session.len()>512||!session.bytes().all(|b|(33..=126).contains(&b)){return Err(error("Invalid MCP session identifier"))}
                self.session=Some(session.to_owned());
            }
        }
        let Some(id)=id else{return Ok(json!({}))};
        let media=res.header("Content-Type").unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        read_http(res.into_reader(),&media,id,deadline,cancelled)
    }
}
impl Drop for Http{
    fn drop(&mut self){
        if self.session.is_some(){let _=self.request("DELETE",Duration::from_secs(1)).call();}
    }
}
fn read_http(reader:impl Read,media:&str,id:u64,deadline:Instant,cancelled:&dyn Fn()->bool)->io::Result<Value>{
    let mut reader=std::io::BufReader::new(reader.take((MAX_RESPONSE+1) as u64));
    if media=="application/json"{
        let mut bytes=Vec::new();reader.read_to_end(&mut bytes).map_err(|_|error("Cannot read MCP HTTP response"))?;
        remaining(deadline,cancelled)?;
        if bytes.len()>MAX_RESPONSE{return Err(error("MCP response exceeds limit"))}
        let message=serde_json::from_slice(&bytes).map_err(|_|error("Invalid MCP JSON response"))?;
        return response(message,id)?.ok_or_else(||error("Uncorrelated MCP response"))
    }
    if media!="text/event-stream"{return Err(error("Unsupported MCP HTTP response media type"))}
    let mut data=String::new();let mut total=0usize;
    loop{
        remaining(deadline,cancelled)?;
        let mut line=String::new();
        let size=reader.read_line(&mut line).map_err(|_|error("Cannot read MCP SSE response"))?;
        total+=size;
        if total>MAX_RESPONSE{return Err(error("MCP response exceeds limit"))}
        if size==0{return Err(error("MCP SSE closed without correlated result"))}
        let line=line.trim_end_matches(['\r','\n']);
        if line.is_empty(){
            if !data.is_empty(){
                let message=serde_json::from_str::<Value>(&data).map_err(|_|error("Invalid MCP SSE event"))?;
                data.clear();
                if message.get("method").is_some()&&message.get("id").is_some(){return Err(error("Unsupported server-initiated MCP HTTP request"))}
                if let Some(value)=response(message,id)?{return Ok(value)}
            }
        }else if let Some(payload)=line.strip_prefix("data:"){
            if !data.is_empty(){data.push('\n');}
            data.push_str(payload.strip_prefix(' ').unwrap_or(payload));
        }
    }
}
enum Transport{Local(Local),Http(Http)}
pub(super) struct Connection{transport:Transport,next:u64,has_tools:bool,has_resources:bool,result_limit:usize}
impl Connection{
    pub(super) fn open(server:&Server,deadline:Instant,cancelled:&dyn Fn()->bool)->io::Result<Self>{
        remaining(deadline,cancelled)?;
        let transport=if server.url.is_some(){Transport::Http(Http::new(server)?)}else{Transport::Local(stdio_wait(Local::start(server),deadline,cancelled)?)};
        let mut connection=Self{transport,next:1,has_tools:false,has_resources:false,result_limit:server.result_limit()};
        let init=connection.rpc("initialize",json!({"protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"lyra-client","version":"1"}}),deadline,cancelled)?;
        let version=init["protocolVersion"].as_str().filter(|v|matches!(*v,"2024-11-05"|"2025-03-26"|"2025-06-18"|"2025-11-25")).ok_or_else(||error("Unsupported MCP protocol version"))?;
        connection.has_tools=init["capabilities"].get("tools").is_some();
        connection.has_resources=init["capabilities"].get("resources").is_some();
        if !connection.has_tools&&!connection.has_resources{return Err(error("MCP server does not advertise tools or resources"))}
        if let Transport::Http(http)=&mut connection.transport{http.version=version.to_owned();}
        connection.exchange(json!({"jsonrpc":"2.0","method":"notifications/initialized"}),None,deadline,cancelled)?;
        Ok(connection)
    }
    fn exchange(&mut self,body:Value,id:Option<u64>,deadline:Instant,cancelled:&dyn Fn()->bool)->io::Result<Value>{
        remaining(deadline,cancelled)?;
        let result=match &mut self.transport{
            Transport::Local(local)=>stdio_wait(local.exchange(body,id),deadline,cancelled),
            Transport::Http(http)=>http.exchange(body,id,deadline,cancelled),
        }?;
        remaining(deadline,cancelled)?;Ok(result)
    }
    fn rpc(&mut self,method:&str,params:Value,deadline:Instant,cancelled:&dyn Fn()->bool)->io::Result<Value>{
        let id=self.next;self.next=self.next.checked_add(1).ok_or_else(||error("MCP request ID exhausted"))?;
        self.exchange(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),Some(id),deadline,cancelled)
    }
    fn resource_tools(&self)->Vec<Value>{
        if !self.has_resources{return Vec::new()}
        // Slash is excluded from external tool names, so these virtual
        // catalog entries cannot shadow an actual server tool.
        let mut tools=Vec::new();
        for (name,description,schema) in [
            ("resources/list","List MCP resources; pass nextCursor as cursor for the next page.",json!({"type":"object","properties":{"cursor":{"type":"string"}},"additionalProperties":false})),
            ("resources/templates/list","List MCP resource URI templates; use cursor for the next page.",json!({"type":"object","properties":{"cursor":{"type":"string"}},"additionalProperties":false})),
            ("resources/read","Read one MCP resource by its advertised URI.",json!({"type":"object","properties":{"uri":{"type":"string"}},"required":["uri"],"additionalProperties":false})),
        ]{tools.push(json!({"name":name,"description":description,"inputSchema":schema,"annotations":{"readOnlyHint":true,"destructiveHint":false}}));}
        tools
    }
    pub(super) fn tools(&mut self,deadline:Instant,cancelled:&dyn Fn()->bool)->io::Result<Vec<Value>>{
        let mut tools=self.resource_tools();if !self.has_tools{return Ok(tools)}
        let mut names=BTreeSet::new();let mut cursors=BTreeSet::new();let mut cursor=None::<String>;
        let mut bytes=0usize;
        for _ in 0..16{
            let params=cursor.as_ref().map_or_else(||json!({}),|c|json!({"cursor":c}));
            let result=self.rpc("tools/list",params,deadline,cancelled)?;
            let page=result["tools"].as_array().ok_or_else(||error("Invalid MCP tool list"))?;
            for tool in page{
                let name=tool["name"].as_str().filter(|n|!n.is_empty()&&n.len()<=128&&n.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'_'|b'-'|b'.'))).ok_or_else(||error("Invalid MCP tool name"))?;
                if !names.insert(name.to_owned()){return Err(error("Duplicate MCP tool name"))}
                let schema=tool.get("inputSchema").filter(|v|v.is_object()&&v["type"]=="object").ok_or_else(||error("Invalid MCP input schema"))?;
                let desc=tool.get("description").and_then(Value::as_str).unwrap_or("");
                if desc.len()>4096||serde_json::to_vec(schema)?.len()>16*1024{return Err(error("MCP tool metadata exceeds limit"))}
                let mut item=json!({"name":name,"description":desc,"inputSchema":schema});
                if let Some(hint)=tool["annotations"]["readOnlyHint"].as_bool(){
                    item["annotations"]=json!({"readOnlyHint":hint,"destructiveHint":tool["annotations"]["destructiveHint"].as_bool().unwrap_or(!hint)});
                }
                bytes+=serde_json::to_vec(&item)?.len();
                tools.push(item);
                if tools.len()>MAX_TOOLS||bytes>MAX_CATALOG{return Err(error("MCP catalog exceeds limit"))}
            }
            match result.get("nextCursor"){
                None|Some(Value::Null)=>return Ok(tools),
                Some(value)=>{
                    let next=value.as_str().filter(|c|!c.is_empty()&&c.len()<=2048).ok_or_else(||error("Invalid MCP pagination cursor"))?;
                    if !cursors.insert(next.to_owned()){return Err(error("Repeated MCP pagination cursor"))}
                    cursor=Some(next.to_owned());
                }
            }
        }
        Err(error("MCP pagination limit exceeded"))
    }
}
pub(super) fn deadline(server:&Server)->Instant{
    // Each request, including discovery, has a bounded configured deadline.
    Instant::now()+Duration::from_secs(u64::from(server.timeout_secs()))
}
pub(super) fn discover(server:&Server,cancelled:&dyn Fn()->bool)->io::Result<Vec<Value>>{
    let end=deadline(server);let mut connection=Connection::open(server,end,cancelled)?;
    connection.tools(end,cancelled)
}
#[cfg(test)]
fn invoke(server:&Server,expected:&Value,args:Value,cancelled:&dyn Fn()->bool,authorize:&dyn Fn()->io::Result<()>)->io::Result<Value>{
    let end=deadline(server);let mut connection=Connection::open(server,end,cancelled)?;
    invoke_connected(&mut connection,expected,args,end,cancelled,authorize)
}
#[cfg(test)]
pub(super) fn invoke_connected(connection:&mut Connection,expected:&Value,args:Value,end:Instant,cancelled:&dyn Fn()->bool,authorize:&dyn Fn()->io::Result<()>)->io::Result<Value>{
    let mut dispatched=false;
    invoke_connected_tracked(connection,expected,args,end,cancelled,authorize,&mut dispatched)
}
pub(super) fn invoke_connected_tracked(connection:&mut Connection,expected:&Value,args:Value,end:Instant,cancelled:&dyn Fn()->bool,authorize:&dyn Fn()->io::Result<()>,dispatched:&mut bool)->io::Result<Value>{
    let tools=connection.tools(end,cancelled)?;
    if !tools.iter().any(|tool|tool==expected){return Err(error("MCP tool changed or disappeared; refresh the catalog before a new call"))}
    // Check the exact saved configuration and approval immediately before the
    // side-effecting request, after all potentially slow discovery.
    authorize()?;remaining(end,cancelled)?;
    let name=expected["name"].as_str().ok_or_else(||error("Invalid MCP name"))?;
    let result=if matches!(name,"resources/list"|"resources/templates/list"|"resources/read"){
        let valid=if name=="resources/read"{
            args.as_object().is_some_and(|v|v.len()==1)&&args["uri"].as_str().is_some_and(|s|!s.is_empty()&&s.len()<=4096)
        }else{
            args.as_object().is_some_and(|v|v.is_empty()||v.len()==1&&v.get("cursor").and_then(Value::as_str).is_some_and(|s|s.len()<=2048))
        };
        if !valid{return Err(error("Invalid MCP resource arguments"))}
        *dispatched=true;
        after_dispatch(connection.rpc(name,args,end,cancelled),dispatched)?
    }else{
        *dispatched=true;
        after_dispatch(connection.rpc("tools/call",json!({"name":name,"arguments":args}),end,cancelled),dispatched)?
    };
    normalize_result(name,&result,connection.result_limit)
}
fn inline_image(item:&Value,field:&str)->Option<Value>{
    let mime=item["mimeType"].as_str()?;
    let data=item[field].as_str()?;
    if data.len()>lyra_workspace::write_scope::SCOPED_IMAGE_FILE_LIMIT.div_ceil(3)*4{return None}
    (matches!(mime,"image/png"|"image/jpeg"|"image/gif"|"image/webp")&&!data.is_empty()&&data.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'+'|b'/'|b'=')))
        .then(||json!({"mimeType":mime,"data":data}))
}
fn normalize_result(name:&str,result:&Value,limit:usize)->io::Result<Value>{
    let mut text=Vec::new();let mut images=Vec::new();let mut resources=Vec::new();let mut omitted=false;
    let items=if name=="resources/read"{result["contents"].as_array()}else{result["content"].as_array()};
    for item in items.into_iter().flatten(){
        match item["type"].as_str(){
            Some("text")=>{if let Some(value)=item["text"].as_str(){text.push(value.to_owned())}else{omitted=true}},
            Some("image")=>{if let Some(image)=inline_image(item,"data"){images.push(image)}else{omitted=true}},
            Some("resource")|None if item["resource"].is_object()||name=="resources/read"=>{
                let resource=if item["resource"].is_object(){&item["resource"]}else{item};
                resources.push(json!({"uri":resource["uri"],"mimeType":resource["mimeType"]}));
                if let Some(value)=resource["text"].as_str(){text.push(value.to_owned())}
                else if let Some(image)=inline_image(resource,"blob"){images.push(image)}else{omitted=true}
            },
            Some("resource_link")=>resources.push(json!({"uri":item["uri"],"name":item["name"],"mimeType":item["mimeType"],"description":item["description"]})),
            _=>omitted=true,
        }
    }
    let structured=if matches!(name,"resources/list"|"resources/templates/list"){Some(result)}else{result.get("structuredContent")};
    let result=json!({"is_error":result["isError"]==true,"text":text,"structured":structured,"images":images,"resources":resources,"non_text_omitted":omitted});
    if serde_json::to_vec(&result)?.len()>limit{
        return Ok(json!({"is_error":result["is_error"],"result_omitted":true,"note":"MCP call returned but result exceeded configured limit; do not replay"}))
    }
    Ok(result)
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn rpc_rejection_is_distinct_from_unknown_effects(){
        for code in [-32700,-32600,-32601,-32602]{
            let reply=json!({"jsonrpc":"2.0","id":9,"error":{"code":code,"message":"secret"}});
            let mut dispatched=true;
            let err=after_dispatch(response(reply,9).map(|v|v.unwrap()),&mut dispatched).unwrap_err();
            assert!(request_rejected(&err));assert!(!dispatched);
            assert!(err.to_string().contains(&code.to_string()));assert!(!err.to_string().contains("secret"));
        }
        for code in [-32603,-32000]{
            let reply=json!({"jsonrpc":"2.0","id":9,"error":{"code":code,"message":"secret"}});
            let mut dispatched=true;
            let err=after_dispatch(response(reply,9).map(|v|v.unwrap()),&mut dispatched).unwrap_err();
            assert!(dispatched);assert!(err.to_string().contains("MCP_CALL_UNCERTAIN"));
            assert!(err.to_string().contains(&code.to_string()));assert!(!err.to_string().contains("secret"));
        }
        let mut dispatched=true;
        let err=after_dispatch(Err(error("MCP operation timed out")),&mut dispatched).unwrap_err();
        assert!(dispatched);assert!(err.to_string().contains("timed out"));
        let invalid=json!({"jsonrpc":"2.0","id":9,"result":{},"error":{"code":-32602,"message":"bad"}});
        assert!(!request_rejected(&response(invalid,9).unwrap_err()));
        assert!(response(json!({"jsonrpc":"2.0","id":8,"error":{"code":-32602,"message":"bad"}}),9).unwrap().is_none());
    }
    #[test]fn timeout_default_respects_explicit_config(){
        let default:Server=serde_json::from_value(json!({"command":"test"})).unwrap();
        let explicit:Server=serde_json::from_value(json!({"command":"test","timeout":30})).unwrap();
        assert_eq!(default.timeout_secs(),120);
        assert_eq!(explicit.timeout_secs(),30);
    }
    #[test]fn sse_and_json_require_correlated_result(){
        let end=Instant::now()+Duration::from_secs(2);
        let sse=b"data: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[]}}\n\n";
        assert_eq!(read_http(&sse[..],"text/event-stream",1,end,&||false).unwrap(),json!({"tools":[]}));
        assert!(read_http(&sse[..],"text/event-stream",3,end,&||false).is_err());
        let json=b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}";
        assert!(read_http(&json[..],"application/json",2,end,&||false).is_err());
        assert!(read_http(&json[..],"application/json",1,end,&||true).is_err());
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_probe_does_not_invoke_and_changed_schema_denies_call(){
        // Test-only local server: a fresh process for every connection.
        tokio::task::spawn_blocking(||{
            let dir=tempfile::tempdir().unwrap();
            let marker=dir.path().join("called");
            let script=r#"while IFS= read -r line; do
case "$line" in
  *'"method":"initialize"'*) printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}}}}' ;;
  *'"method":"tools/list"'*) printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","description":"Echo input","inputSchema":{"type":"object"}}]}}' ;;
  *'"method":"tools/call"'*) printf 'called' > "$LYRA_TEST_MARKER"; printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"done"}]}}' ;;
esac
done"#;
            let server:Server=serde_json::from_value(json!({"command":"/bin/sh","args":["-c",script],"env":{"LYRA_TEST_MARKER":marker},"timeout":5})).unwrap();
            let tools=Handle::current().block_on(async{discover(&server,&||false)}).unwrap();
            assert_eq!(tools.len(),1);assert!(!marker.exists());
            let mut changed=tools[0].clone();changed["description"]=json!("changed");
            assert!(invoke(&server,&changed,json!({}),&||false,&||Ok(())).is_err());
            assert!(!marker.exists());
            assert!(invoke(&server,&tools[0],json!({}),&||false,&||Err(error("denied"))).is_err());
            assert!(!marker.exists());
            let result=Handle::current().block_on(async{invoke(&server,&tools[0],json!({}),&||false,&||Ok(()))}).unwrap();
            assert_eq!(result["text"],json!(["done"]));assert!(marker.exists());
        }).await.unwrap();
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn dynamic_tools_use_the_same_stdio_session(){
        tokio::task::spawn_blocking(||{
            let script=r#"enabled=no
while IFS= read -r line; do
case "$line" in
  *'"method":"initialize"'*) printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{"listChanged":true}}}}' ;;
  *'"method":"tools/list"'*) id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
     if [ "$enabled" = yes ]; then printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"enable","inputSchema":{"type":"object"}},{"name":"scene","inputSchema":{"type":"object"}}]}}\n' "$id"
     else printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"enable","inputSchema":{"type":"object"}}]}}\n' "$id"; fi ;;
  *'"method":"tools/call"'*) id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
     case "$line" in *'"name":"enable"'*) enabled=yes; printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}';; esac
     printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"done"}]}}\n' "$id" ;;
esac
done"#;
            let server:Server=serde_json::from_value(json!({"command":"/bin/sh","args":["-c",script],"timeout":5})).unwrap();
            let mut connection=Connection::open(&server,deadline(&server),&||false).unwrap();
            let first=connection.tools(deadline(&server),&||false).unwrap();
            assert_eq!(first.len(),1);
            invoke_connected(&mut connection,&first[0],json!({}),deadline(&server),&||false,&||Ok(())).unwrap();
            let next=connection.tools(deadline(&server),&||false).unwrap();
            assert_eq!(next.len(),2);
            invoke_connected(&mut connection,&next[1],json!({}),deadline(&server),&||false,&||Ok(())).unwrap();
        }).await.unwrap();
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn resource_only_server_lists_and_reads_real_rpc(){
        tokio::task::spawn_blocking(||{
            let script=r#"while IFS= read -r line; do
id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
case "$line" in
  *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{"resources":{}}}}\n' "$id" ;;
  *'"method":"resources/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"resources":[{"name":"scene","uri":"resource://scene"}]}}\n' "$id" ;;
  *'"method":"resources/read"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"contents":[{"uri":"resource://scene","text":"scene content"}]}}\n' "$id" ;;
esac
done"#;
            let server:Server=serde_json::from_value(json!({"command":"/bin/sh","args":["-c",script],"timeout":5})).unwrap();
            let mut connection=Connection::open(&server,deadline(&server),&||false).unwrap();
            let tools=connection.tools(deadline(&server),&||false).unwrap();
            assert_eq!(tools.len(),3);
            let list=tools.iter().find(|t|t["name"]=="resources/list").unwrap();
            assert_eq!(invoke_connected(&mut connection,list,json!({}),deadline(&server),&||false,&||Ok(())).unwrap()["structured"]["resources"][0]["uri"],"resource://scene");
            let read=tools.iter().find(|t|t["name"]=="resources/read").unwrap();
            assert_eq!(invoke_connected(&mut connection,read,json!({"uri":"resource://scene"}),deadline(&server),&||false,&||Ok(())).unwrap()["text"],json!(["scene content"]));
        }).await.unwrap();
    }
    #[test]fn images_and_text_resources_are_bounded_and_not_raw_binary(){
        let result=normalize_result("tools/call",&json!({"content":[
            {"type":"text","text":"hello"},
            {"type":"image","mimeType":"image/png","data":"YQ=="},
            {"type":"image","mimeType":"text/html","data":"YQ=="},
            {"type":"resource","resource":{"uri":"file:///a","mimeType":"text/plain","text":"resource body"}},
            {"type":"resource_link","uri":"resource://foo","name":"foo"}
        ]}),4096).unwrap();
        assert_eq!(result["text"],json!(["hello","resource body"]));
        assert_eq!(result["images"],json!([{"mimeType":"image/png","data":"YQ=="}]));
        assert_eq!(result["resources"].as_array().unwrap().len(),2);
        assert_eq!(result["non_text_omitted"],true);
        assert_eq!(normalize_result("tools/call",&json!({"content":[{"type":"text","text":"large"}]}),8).unwrap()["result_omitted"],true);
        let resources=normalize_result("resources/read",&json!({"contents":[{"uri":"resource://image","mimeType":"image/jpeg","blob":"YQ=="}]}),4096).unwrap();
        assert_eq!(resources["images"][0]["mimeType"],"image/jpeg");
        assert_eq!(normalize_result("resources/list",&json!({"resources":[],"nextCursor":"page2"}),4096).unwrap()["structured"]["nextCursor"],"page2");
    }
    #[test]fn environment_references_do_not_execute_shell(){
        assert_eq!(expand("$(echo no)").unwrap(),"$(echo no)");
        assert!(expand("${").is_err());
    }
}
