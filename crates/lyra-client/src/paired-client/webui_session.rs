//! Native Open WebUI session API. No browser cookie access, password capture,
//! Tether relay, or implicit workspace authority. The browser performs normal SSO.
use std::{io::{self,Read,Write},net::{TcpListener,TcpStream},path::Path,sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}},time::{Duration,Instant,SystemTime,UNIX_EPOCH}};
use base64::{Engine as _,engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Sha256,Digest};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use url::Url;
use lyra_protocol::client_store::WebuiSessionStore;
use super::{api_catalog::Protocol,api_stream::{self,Output,Options},api_chat::Chat};

const AUTH:&str="/api/v1/auths/sessions";
const MAX_RESPONSE:u64=1024*1024;
fn invalid(s:&str)->io::Error{io::Error::other(s)}
fn now()->u64{SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()}
fn random<const N:usize>()->io::Result<[u8;N]>{let mut b=[0;N];getrandom::fill(&mut b).map_err(|_|invalid("Secure randomness unavailable"))?;Ok(b)}
fn secret()->io::Result<String>{Ok(URL_SAFE_NO_PAD.encode(random::<32>()?))}
fn challenge(verifier:&str)->String{URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))}
fn uuid()->io::Result<String>{
    let mut b=random::<16>()?;b[6]=(b[6]&15)|64;b[8]=(b[8]&63)|128;
    let s=b.iter().map(|b|format!("{b:02x}")).collect::<String>();
    Ok(format!("{}-{}-{}-{}-{}",&s[..8],&s[8..12],&s[12..16],&s[16..20],&s[20..]))
}
fn valid_uuid(s:&str)->bool{s.len()==36&&s.bytes().enumerate().all(|(i,b)|if [8,13,18,23].contains(&i){b==b'-'}else{b.is_ascii_hexdigit()&&!b.is_ascii_uppercase()})}
fn origin(raw:&str)->io::Result<String>{
    if raw.len()>1024||raw.chars().any(|c|c.is_control()||c.is_whitespace())||raw.contains('\\'){return Err(invalid("Invalid Open WebUI origin"))}
    let u=Url::parse(raw).map_err(|_|invalid("Invalid Open WebUI origin"))?;
    if u.scheme()!="https"||u.host().is_none()||!u.username().is_empty()||u.password().is_some()||u.query().is_some()||u.fragment().is_some()||u.path()!="/"{
        return Err(invalid("Use the HTTPS server origin, without paths, credentials, query or fragment"))
    }
    Ok(u.as_str().trim_end_matches('/').into())
}
#[derive(Clone,Deserialize,Serialize)]
struct Credentials{session_id:String,token:String,token_type:String,expires_at:u64,refresh_token:String,refresh_expires_at:u64}
impl Credentials{
    fn validate(&self)->io::Result<()>{
        if !valid_uuid(&self.session_id)||self.token_type!="Bearer"||self.expires_at==0||self.refresh_expires_at<self.expires_at||
            [&self.token,&self.refresh_token].iter().any(|s|s.is_empty()||s.len()>8192||s.bytes().any(|b|!(0x21..=0x7e).contains(&b))){
            return Err(invalid("Invalid native session credentials"))
        }
        Ok(())
    }
}
#[derive(Clone,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
struct Record{origin:String,credentials:Credentials,refresh_request:Option<String>,#[serde(default="default_slots")] max_slots:usize,#[serde(default="default_pi_context",skip_serializing)] pi_context_tokens:u32,
    #[serde(default)] models:Option<Vec<String>>,
    #[serde(default)] work_models:std::collections::BTreeSet<String>,
    #[serde(default)] catalog_checked_at:Option<u64>,
    #[serde(default)] model_context_tokens:std::collections::BTreeMap<String,u32>,
    #[serde(default)] model_context_overrides:ModelContexts,
}
fn default_pi_context()->u32{8192}
fn default_slots()->usize{1}
type ModelContexts=std::collections::BTreeMap<String,u32>;
#[derive(Clone,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PortableWebui{
    pub(super) origin:String,
    max_slots:usize,
    model_context_overrides:ModelContexts,
}
impl PortableWebui{
    pub(super) fn validate(&self)->io::Result<()>{
        if origin(&self.origin)?!=self.origin||!(1..=8).contains(&self.max_slots)||self.model_context_overrides.len()>1000||
            self.model_context_overrides.iter().any(|(id,n)|id.trim().is_empty()||id.len()>512||id.chars().any(char::is_control)||!(1024..=1<<20).contains(n)){
            return Err(invalid("Invalid portable Open WebUI preferences"))
        }
        Ok(())
    }
}

// Only explicit window-size metadata is accepted. max_tokens /
// max_completion_tokens describe output budgets, not the context window.
// Prefer the smallest supplied window if multiple limits are advertised.
fn model_contexts(value:&Value)->ModelContexts{
    let mut contexts=ModelContexts::new();
    for row in value["data"].as_array().into_iter().flatten(){
        let Some(id)=row["id"].as_str() else{continue};
        let tokens=[
            &row["context_length"],&row["context_window"],&row["max_model_len"],
            &row["meta"]["context_length"],&row["info"]["meta"]["context_length"],
            &row["params"]["num_ctx"],&row["info"]["params"]["num_ctx"],
        ].into_iter().filter_map(|v|v.as_u64().or_else(||v.as_str().and_then(|s|s.parse::<u64>().ok())))
            .filter(|n|*n>=1024).map(|n|n.min(1<<20) as u32).min();
        if let Some(tokens)=tokens{
            contexts.entry(id.to_owned()).and_modify(|previous|*previous=(*previous).min(tokens)).or_insert(tokens);
        }
    }
    contexts
}

pub(super) fn webui_node(id:&str)->bool{
    id.strip_prefix("webui:").is_some_and(|s|s.len()==32&&s.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)))
}
impl Record{
    fn context_for(&self,model:&str)->u32{
        self.model_context_overrides.get(model).or_else(||self.model_context_tokens.get(model)).copied().unwrap_or_else(default_pi_context)
    }
    // Bind grants to both the server and this exact authenticated session.
    // Never expose the session UUID or derive authority from a display name.
    fn node_id(&self)->String{
        let hash=Sha256::digest(format!("{}\n{}",self.origin,self.credentials.session_id).as_bytes());
        format!("webui:{}",hash[..16].iter().map(|b|format!("{b:02x}")).collect::<String>())
    }
    fn validate(&self)->io::Result<()>{
        if origin(&self.origin)?!=self.origin||self.refresh_request.as_ref().is_some_and(|id|!valid_uuid(id)){return Err(invalid("Invalid saved native session"))}
        if !(1024..=1<<20).contains(&self.pi_context_tokens)||!(1..=8).contains(&self.max_slots){return Err(invalid("Invalid saved Pi context or concurrency"))}
        let valid_id=|id:&String|!id.trim().is_empty()&&id.len()<=512&&!id.chars().any(char::is_control);
        if self.models.as_ref().is_some_and(|models|models.len()>1000||models.iter().any(|id|!valid_id(id))||models.iter().collect::<std::collections::BTreeSet<_>>().len()!=models.len())
            ||self.work_models.iter().any(|id|!self.models.as_ref().is_some_and(|models|models.contains(id)))
            ||self.model_context_tokens.iter().chain(self.model_context_overrides.iter()).any(|(id,tokens)|!(1024..=1<<20).contains(tokens)||!self.models.as_ref().is_some_and(|models|models.contains(id))){
            return Err(invalid("Invalid saved model catalog"))
        }
        self.credentials.validate()
    }
}
fn request(server:&str,method:&str,path:&str,body:Option<Value>,token:Option<&str>)->io::Result<Value>{
    request_with_timeout(server,method,path,body,token,Duration::from_secs(20))
}
fn request_with_timeout(server:&str,method:&str,path:&str,body:Option<Value>,token:Option<&str>,timeout:Duration)->io::Result<Value>{
    let agent=ureq::AgentBuilder::new().try_proxy_from_env(false).redirects(0)
        .timeout_connect(Duration::from_secs(8)).timeout(timeout).build();
    let mut req=agent.request(method,&format!("{server}{path}")).set("Accept","application/json");
    if let Some(t)=token{req=req.set("Authorization",&format!("Bearer {t}"));}
    let response=match if let Some(body)=body{req.send_json(body)}else{req.call()}{
        Ok(res) if res.status()==200=>res,
        Ok(res)=>return Err(io::Error::other(format!("Open WebUI returned HTTP {}",res.status()))),
        Err(ureq::Error::Status(code,_))=>return Err(io::Error::other(format!("Open WebUI returned HTTP {code}; check server permissions or sign-in"))),
        Err(_)=>return Err(invalid("Open WebUI network, TLS or timeout error")),
    };
    let mut bytes=Vec::new();response.into_reader().take(MAX_RESPONSE+1).read_to_end(&mut bytes).map_err(|_|invalid("Cannot read Open WebUI response"))?;
    if bytes.len() as u64>MAX_RESPONSE{return Err(invalid("Open WebUI response too large"))}
    serde_json::from_slice(&bytes).map_err(|_|invalid("Invalid Open WebUI JSON response"))
}
fn credentials(value:Value,session:&str)->io::Result<Credentials>{
    let c:Credentials=serde_json::from_value(value).map_err(|_|invalid("Invalid native session response"))?;
    c.validate()?;
    if c.session_id!=session||c.expires_at<=now()||c.refresh_expires_at<=now(){return Err(invalid("Native session identity or expiry mismatch"))}
    Ok(c)
}
fn callback_code(target:&str,state:&str)->io::Result<String>{
    if !target.starts_with("/callback?")||target.len()>12288||target.contains('#'){return Err(invalid("Invalid sign-in callback"))}
    let u=Url::parse(&format!("http://127.0.0.1{target}")).map_err(|_|invalid("Invalid sign-in callback"))?;
    if u.path()!="/callback"{return Err(invalid("Invalid sign-in callback path"))}
    let mut code=None;let mut proof=None;
    for (key,value) in u.query_pairs(){
        match key.as_ref(){
            "code" if code.is_none()=>code=Some(value.into_owned()),
            "state" if proof.is_none()=>proof=Some(value.into_owned()),
            _=>return Err(invalid("Unexpected or duplicate sign-in callback field")),
        }
    }
    if proof.as_deref()!=Some(state){return Err(invalid("Sign-in state mismatch"))}
    code.filter(|s|!s.is_empty()&&s.len()<=8192&&!s.chars().any(|c|c.is_control()||c.is_whitespace())).ok_or_else(||invalid("Invalid sign-in code"))
}
fn read_callback(stream:&mut TcpStream,host:&str,state:&str)->io::Result<String>{
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_millis(300)))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    let deadline=Instant::now()+Duration::from_secs(3);
    let mut bytes=Vec::new();
    let mut chunk=[0u8;1024];
    // Absolute per-connection deadline and allocation bound, even if a
    // local peer drip-feeds the request. No request/body logging.
    while !bytes.ends_with(b"\r\n\r\n"){
        if bytes.len()>=24576||Instant::now()>=deadline{return Err(invalid("Invalid or slow callback request"))}
        match stream.read(&mut chunk){
            Ok(0)=>return Err(invalid("Incomplete callback request")),
            Ok(n)=>bytes.extend_from_slice(&chunk[..n]),
            Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::TimedOut)=>continue,
            Err(_)=>return Err(invalid("Cannot read callback")),
        }
    }
    if bytes.len()>24576{return Err(invalid("Oversized callback request"))}
    let request=std::str::from_utf8(&bytes).map_err(|_|invalid("Invalid callback request"))?;
    let mut lines=request.strip_suffix("\r\n\r\n").ok_or_else(||invalid("Invalid callback request"))?.split("\r\n");
    let line=lines.next().ok_or_else(||invalid("Missing callback request line"))?;
    let parts=line.split(' ').collect::<Vec<_>>();
    if line.len()>16384||parts.len()!=3||parts[0]!="GET"||!matches!(parts[2],"HTTP/1.1"|"HTTP/1.0"){return Err(invalid("Invalid callback method"))}
    let code=callback_code(parts[1],state)?;
    let mut found=false;
    for line in lines{
        let (name,value)=line.split_once(':').ok_or_else(||invalid("Invalid callback header"))?;
        if name.eq_ignore_ascii_case("host"){
            if found||value.trim()!=host{return Err(invalid("Invalid callback host"))}
            found=true;
        }
        if name.eq_ignore_ascii_case("transfer-encoding")||name.eq_ignore_ascii_case("content-length")&&value.trim()!="0"{return Err(invalid("Callback must not have a body"))}
    }
    if !found{return Err(invalid("Missing callback host"))}
    Ok(code)
}
fn respond(stream:&mut TcpStream,ok:bool){
    let (status,body)=if ok{("200 OK","Sign-in code received. Return to Lyra Client to check the result.")}else{("400 Bad Request","Invalid login callback. Return to Lyra Client.")};
    let _=write!(stream,"HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len());
}
fn wait_callback(listener:TcpListener,host:&str,state:&str,stop:&AtomicBool)->io::Result<String>{
    listener.set_nonblocking(true)?;
    let deadline=Instant::now()+Duration::from_secs(590);
    while Instant::now()<deadline&&!stop.load(Ordering::Acquire){
        match listener.accept(){
            Ok((mut stream,peer))=>{
                if !peer.ip().is_loopback(){continue}
                let result=read_callback(&mut stream,host,state);
                respond(&mut stream,result.is_ok());
                if result.is_ok(){return result}
            },
            Err(e) if e.kind()==io::ErrorKind::WouldBlock=>std::thread::sleep(Duration::from_millis(100)),
            Err(_)=>return Err(invalid("Loopback sign-in listener failed")),
        }
    }
    Err(invalid("Sign-in cancelled or expired"))
}
const PROBE_PROMPT:&str="Reply with exactly LYRA_OK. Do not call tools.";
#[derive(Clone,Copy,Debug,Deserialize,Serialize,PartialEq,Eq)]
#[serde(rename_all="snake_case")]
pub(super) enum ProbeMode{Json,Stream,Tools}
#[derive(Clone,Serialize)]
struct Diagnostic{
    model:String,mode:ProbeMode,status:&'static str,elapsed_ms:u64,
    first_text_ms:Option<u64>,text:String,reasoning_chars:usize,usage:Option<Value>,finish_reason:Option<String>,error:Option<String>,
}
#[derive(Serialize)]
struct DiagnosticSummary{model:String,mode:ProbeMode,status:&'static str,elapsed_ms:u64,error:Option<String>}
fn elapsed(start:Instant)->u64{start.elapsed().as_millis().min(u64::MAX as u128) as u64}
fn probe_payload(model:&str,mode:ProbeMode)->Value{
    // No chat/session IDs, features, tools, files, upstream route, or
    // user/project context. This is the ordinary workspace completion API.
    json!({"model":model,"messages":[{"role":"user","content":PROBE_PROMPT}],"stream":mode==ProbeMode::Stream,"max_tokens":128})
}
fn safe_usage(v:&Value)->Option<Value>{
    let mut usage=serde_json::Map::new();
    for key in ["prompt_tokens","completion_tokens","total_tokens"]{
        if let Some(n)=v[key].as_u64(){usage.insert(key.into(),json!(n));}
    }
    (!usage.is_empty()).then_some(Value::Object(usage))
}
// Only counters reported by the provider are retained. Each SSE request
// contributes at most one snapshot, never the sum of streaming snapshots.
#[derive(Default,Clone,Serialize)]
struct UsageCount{requests:u64,missing:u64,incomplete:u64,input_tokens:u64,output_tokens:u64,total_tokens:u64,input_reports:u64,output_reports:u64,total_reports:u64}
impl UsageCount{
    fn add(&mut self,usage:Option<&Value>,complete:bool){
        self.requests=self.requests.saturating_add(1);
        if !complete{self.incomplete=self.incomplete.saturating_add(1);}
        let mut reported=false;
        if let Some(v)=usage{
            for (key,sum,count) in [("prompt_tokens",&mut self.input_tokens,&mut self.input_reports),("completion_tokens",&mut self.output_tokens,&mut self.output_reports),("total_tokens",&mut self.total_tokens,&mut self.total_reports)]{
                if let Some(n)=v[key].as_u64(){*sum=sum.saturating_add(n);*count=count.saturating_add(1);reported=true;}
            }
        }
        if !reported{self.missing=self.missing.saturating_add(1);}
    }
    fn merge(&mut self,other:&Self){
        self.requests=self.requests.saturating_add(other.requests);self.missing=self.missing.saturating_add(other.missing);self.incomplete=self.incomplete.saturating_add(other.incomplete);
        self.input_tokens=self.input_tokens.saturating_add(other.input_tokens);self.output_tokens=self.output_tokens.saturating_add(other.output_tokens);self.total_tokens=self.total_tokens.saturating_add(other.total_tokens);
        self.input_reports=self.input_reports.saturating_add(other.input_reports);self.output_reports=self.output_reports.saturating_add(other.output_reports);self.total_reports=self.total_reports.saturating_add(other.total_reports);
    }
}
#[derive(Default)]
struct UsageLedger{days:std::collections::BTreeMap<(u64,String),UsageCount>,omitted:u64}
impl UsageLedger{
    fn add(&mut self,model:&str,usage:Option<&Value>,complete:bool){
        let day=now()/86400;
        self.days.retain(|(d,_),_|*d>=day.saturating_sub(30));
        let key=(day,model.to_owned());
        if self.days.len()>=4096&&!self.days.contains_key(&key){self.omitted=self.omitted.saturating_add(1);return}
        self.days.entry(key).or_default().add(usage,complete);
    }
    fn view(&self,days:u64)->Value{
        let first=(now()/86400).saturating_sub(days-1);
        let mut total=UsageCount::default();let mut models=std::collections::BTreeMap::<String,UsageCount>::new();
        for ((day,model),count) in &self.days{if *day>=first{total.merge(count);models.entry(model.clone()).or_default().merge(count);}}
        let mut models=models.into_iter().collect::<Vec<_>>();
        models.sort_by(|a,b|b.1.total_tokens.cmp(&a.1.total_tokens).then_with(||b.1.requests.cmp(&a.1.requests)));
        json!({"totals":total,"models":models.into_iter().take(100).map(|(model,counts)|json!({"model_id":model,"counts":counts})).collect::<Vec<_>>(),"omitted":self.omitted})
    }
}
fn merge_usage(last:&mut Option<Value>,value:&Value){
    if let Some(next)=safe_usage(value){
        let current=last.get_or_insert_with(||json!({}));
        for (key,value) in next.as_object().expect("safe usage object"){current[key]=value.clone();}
    }
}
// Transparent, bounded observation of one-line SSE data frames. Preserve
// every upstream byte, never change the Pi protocol or buffer the full stream.
struct UsageReader<R>{inner:R,line:Vec<u8>,skipping:bool,usage:Option<Value>,done:bool}
impl<R:Read> Read for UsageReader<R>{
    fn read(&mut self,buf:&mut [u8])->io::Result<usize>{
        let n=self.inner.read(buf)?;
        for &byte in &buf[..n]{
            if byte==b'\n'{
                if !self.skipping{
                    if let Some(data)=self.line.strip_prefix(b"data:"){
                        let data=data.trim_ascii();
                        if data==b"[DONE]"{self.done=true;}
                        else if let Ok(value)=serde_json::from_slice::<Value>(data){merge_usage(&mut self.usage,&value["usage"]);}
                    }
                }
                self.line.clear();self.skipping=false;
            }else if !self.skipping{
                if self.line.len()>=1024*1024{self.line.clear();self.skipping=true;}else{self.line.push(byte);}
            }
        }
        Ok(n)
    }
}
fn account_usage(value:&Value)->io::Result<Value>{
    let totals=value["totals"].as_object().ok_or_else(||invalid("Unsupported Open WebUI usage response"))?;
    let mut safe=serde_json::Map::new();
    for key in ["lifetime_tokens","input_tokens","output_tokens","total_chats","messages","active_days"]{
        if let Some(n)=totals.get(key).and_then(Value::as_u64){safe.insert(key.into(),json!(n));}
    }
    if safe.is_empty(){return Err(invalid("Unsupported Open WebUI usage counters"))}
    let models=value["top_models"].as_array().into_iter().flatten().take(100).filter_map(|row|{
        let model=row["model_id"].as_str().filter(|s|s.len()<=512&&!s.chars().any(char::is_control))?;
        Some(json!({"model_id":model,"messages":row["messages"].as_u64(),"input_tokens":row["input_tokens"].as_u64(),"output_tokens":row["output_tokens"].as_u64(),"total_tokens":row["total_tokens"].as_u64()}))
    }).collect::<Vec<_>>();
    Ok(json!({"totals":safe,"models":models,"period":{"start_date":value["period"]["start_date"].as_u64(),"end_date":value["period"]["end_date"].as_u64(),"days":value["period"]["days"].as_u64()}}))
}
fn parse_json_completion(value:Value)->io::Result<Output>{
    if !value["error"].is_null(){return Err(invalid("Open WebUI reported a generation error"))}
    let choices=value["choices"].as_array().filter(|a|a.len()==1).ok_or_else(||invalid("Expected one completion choice"))?;
    let choice=&choices[0];let message=&choice["message"];
    if message["role"]!="assistant"||!message["function_call"].is_null()||!message["tool_calls"].is_null()&&!message["tool_calls"].as_array().is_some_and(|a|a.is_empty()){
        return Err(invalid("Unexpected assistant message or tool call; tools are disabled"))
    }
    let text=message["content"].as_str().ok_or_else(||invalid("Expected text completion"))?;
    let reasoning=message["reasoning_content"].as_str().or_else(||message["reasoning"].as_str()).unwrap_or_default();
    if text.len()>128*1024||reasoning.len()>128*1024{return Err(invalid("Completion exceeds diagnostic limit"))}
    let reason=choice["finish_reason"].as_str().ok_or_else(||invalid("Missing completion finish reason"))?;
    if !matches!(reason,"stop"|"length"|"content_filter"){return Err(invalid("Unsupported completion finish reason"))}
    let mut out=Output::default();out.text=text.into();out.reasoning=reasoning.into();out.finish_reason=Some(reason.into());out.usage=safe_usage(&value["usage"]);Ok(out)
}
fn chat_request(record:&Record,model:&str,messages:&[Value],stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    // Only the ordinary documented completion endpoint. No implicit
    // passthrough, project context, client tools or remote chat registration.
    api_stream::send_stream(&format!("{}/api/chat/completions",record.origin),&record.credentials.token,Protocol::Compatible,
        json!({"model":model,"messages":messages,"stream":true}),false,stop,publish)
}
const TOOL_PROBE_NAME:&str="lyra_probe";
const TOOL_PROBE_PROMPT:&str="Call lyra_probe exactly once with an empty JSON object. After receiving the tool result, reply with only its value field, verbatim. Do not invent a value.";
fn tool_probe_payload(model:&str,messages:&[Value])->Value{
    let tool=super::api_tools::Tool{name:TOOL_PROBE_NAME,description:"Return a random diagnostic value from Lyra Client. No project data or side effects.",parameters:json!({"type":"object","properties":{},"additionalProperties":false})};
    json!({"model":model,"messages":messages,"stream":true,"max_tokens":256,"tools":[tool.schema(Protocol::Compatible)],"tool_choice":"auto"})
}
// A two-round diagnostic, not a general agent. No workspace handle,
// registration of server tools, external files, or arbitrary local execution.
fn tool_probe(model:&str,stop:&AtomicBool,
    mut round:impl FnMut(Value,&mut dyn FnMut(&Output))->io::Result<Output>,
    mut publish:impl FnMut(&Output),
)->io::Result<Output>{
    if stop.load(Ordering::Acquire){return Err(invalid("Diagnostic cancelled"))}
    let mut messages=vec![json!({"role":"user","content":TOOL_PROBE_PROMPT})];
    // Do not publish the first round: its text is not the final answer.
    let first=round(tool_probe_payload(model,&messages),&mut |_|{})?;
    if stop.load(Ordering::Acquire){return Err(invalid("Diagnostic cancelled"))}
    if first.finish_reason.as_deref()!=Some("tool_calls")||first.calls.len()!=1{
        return Err(invalid("Model did not return exactly one confirmed client tool call"));
    }
    let call=&first.calls[0];
    if call.name!=TOOL_PROBE_NAME||serde_json::from_str::<Value>(&call.arguments).ok()!=Some(json!({})){
        return Err(invalid("Unexpected diagnostic tool or arguments"));
    }
    // Generate the value only after the actual call; a hard-coded answer
    // or an upstream model ignoring the tool result cannot pass the probe.
    let value=format!("LYRA_{}",random::<8>()?.iter().map(|b|format!("{b:02x}")).collect::<String>());
    let tool_result=serde_json::to_string(&json!({"value":value}))?;
    messages.push(json!({"role":"assistant","content":if first.text.is_empty(){Value::Null}else{json!(first.text)},"tool_calls":[{"id":call.id,"type":"function","function":{"name":TOOL_PROBE_NAME,"arguments":"{}"}}]}));
    // Preserve compatible provider reasoning when required by its tool protocol.
    if !first.reasoning.is_empty(){messages[1]["reasoning_content"]=json!(first.reasoning);}
    messages.push(json!({"role":"tool","tool_call_id":call.id,"content":tool_result}));
    let second=round(tool_probe_payload(model,&messages),&mut publish)?;
    if stop.load(Ordering::Acquire){return Err(invalid("Diagnostic cancelled"))}
    if second.finish_reason.as_deref()!=Some("stop")||!second.calls.is_empty()||second.text.trim()!=value{
        return Err(invalid("Model did not return the exact client tool result with a confirmed stop"));
    }
    // Normalized success sentinel used by the existing diagnostic UI.
    // The random challenge and raw provider items are not persisted.
    let mut result=Output::default();
    result.text="LYRA_OK".into();result.finish_reason=Some("stop".into());
    result.reasoning=second.reasoning;
    // Do not misrepresent second-round usage as total diagnostic usage.
    Ok(result)
}
fn diagnostic_request(record:&Record,model:&str,mode:ProbeMode,stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    let payload=probe_payload(model,mode);
    match mode{
        ProbeMode::Tools=>tool_probe(model,stop,|body,emit|api_stream::send_stream(&format!("{}/api/chat/completions",record.origin),&record.credentials.token,Protocol::Compatible,body,true,stop,emit),publish),
        ProbeMode::Stream=>api_stream::send_stream(&format!("{}/api/chat/completions",record.origin),&record.credentials.token,Protocol::Compatible,payload,false,stop,publish),
        ProbeMode::Json=>{
            if stop.load(Ordering::Acquire){return Err(invalid("Diagnostic cancelled"))}
            let value=request_with_timeout(&record.origin,"POST","/api/chat/completions",Some(payload),Some(&record.credentials.token),Duration::from_secs(120))?;
            if stop.load(Ordering::Acquire){return Err(invalid("Diagnostic cancelled"))}
            parse_json_completion(value)
        }
    }
}
fn update_diagnostic(d:&mut Diagnostic,out:&Output,start:Instant){
    if d.first_text_ms.is_none()&&!out.text.is_empty()&&matches!(d.mode,ProbeMode::Stream|ProbeMode::Tools){d.first_text_ms=Some(elapsed(start));}
    let end=out.text.floor_char_boundary(out.text.len().min(4096));
    d.text=out.text[..end].to_owned();d.reasoning_chars=out.reasoning.chars().count();d.usage=out.usage.clone();d.finish_reason=out.finish_reason.clone();d.elapsed_ms=elapsed(start);
}
struct Pending{origin:String,url:Option<String>,stop:Arc<AtomicBool>}
#[derive(Default)]
struct State{usage:UsageLedger,work_models:std::collections::BTreeSet<String>,diagnostic_results:Vec<DiagnosticSummary>,diagnostic_total:usize,record:Option<Record>,pending:Option<Pending>,busy:bool,project_active:usize,models:Option<Vec<String>>,error:Option<String>,diagnostic:Option<Diagnostic>,diagnostic_stop:Option<Arc<AtomicBool>>,chat:Arc<Chat>}
impl State{
    fn active_slots(&self)->usize{self.project_active+usize::from(self.chat.active())}
    fn max_slots(&self)->usize{self.record.as_ref().map(|r|r.max_slots).unwrap_or(1)}
    fn cooldown_seconds(&self)->u64{self.record.as_ref().map(|r|api_stream::cooldown_seconds(&r.node_id())).unwrap_or(0)}
    fn free_slots(&self)->usize{if self.busy||self.pending.is_some()||self.cooldown_seconds()>0{0}else{self.max_slots().saturating_sub(self.active_slots())}}
}
pub(super) struct Session{store:WebuiSessionStore,state:Mutex<State>,refresh_lock:Mutex<()>}
pub(super) struct Reservation{session:Arc<Session>,record:Record,pub work_models:Vec<String>,pub max_slots:usize,administrative:bool}
impl Drop for Reservation{
    fn drop(&mut self){
        let mut s=self.session.state.lock().expect("native session");
        if self.administrative{s.busy=false;}else{s.project_active=s.project_active.saturating_sub(1);}
    }
}
impl Reservation{
    pub(super) fn pi_context_tokens(&self,model:&str)->u32{self.record.context_for(model)}
    /// Pi owns the agent loop, while this reservation owns session refresh
    /// and the fixed endpoint. Never pass the native session token to Pi.
    pub(super) fn relay_pi(&self,model:&str,mut body:Value,work:bool,check:&dyn Fn()->io::Result<()>,stop:&AtomicBool,
        consume:impl FnOnce(&mut dyn Read)->io::Result<()>)->io::Result<()>{
        check()?;
        if stop.load(Ordering::Acquire){return Err(invalid("Generation stopped locally"))}
        if work&&!self.work_models.iter().any(|m|m==model){return Err(invalid("Model has no confirmed native tool roundtrip"))}
        // Refresh from the current stored record, not from a stale copy of
        // the token at reservation time. Live slot reservations prevent
        // destructive or administrative session operations during the run.
        let record={
            let s=self.session.state.lock().expect("native session");
            if s.project_active==0||!s.models.as_ref().is_some_and(|models|models.iter().any(|m|m==model))||(work&&!s.work_models.contains(model)){
                return Err(invalid("Native session reservation no longer valid"))
            }
            s.record.clone().filter(|r|r.node_id()==self.record.node_id())
                .ok_or_else(||invalid("Native session identity changed"))?
        };
        let record=self.session.refresh(record)?;
        check()?;
        if stop.load(Ordering::Acquire){return Err(invalid("Generation stopped locally"))}
        body["model"]=json!(model);body["stream"]=json!(true);
        if body.get("tools").is_some(){body["parallel_tool_calls"]=json!(false);}
        let opened=api_stream::open_sse(&format!("{}/api/chat/completions",record.origin),&record.credentials.token,body,stop);
        let reader=match opened{Ok(reader)=>reader,Err(error)=>{api_stream::observe_rate_limit(&record.node_id(),&error);self.session.record_usage(model,None,false);return Err(error)}};
        let mut reader=UsageReader{inner:reader,line:Vec::new(),skipping:false,usage:None,done:false};
        let result=check().and_then(|_|consume(&mut reader)).and_then(|_|check());
        self.session.record_usage(model,reader.usage.as_ref(),result.is_ok()&&reader.done);
        result
    }
}
impl Session{
    fn record_usage(&self,model:&str,usage:Option<&Value>,complete:bool){
        if let Ok(mut s)=self.state.lock(){s.usage.add(model,usage,complete);}
    }
    // Read local counters even during generation. Fetch account stats only
    // under the same exclusive session reservation used for token refresh.
    pub(super) fn usage(self:&Arc<Self>,days:u64,fetch:bool)->io::Result<Value>{
        if !matches!(days,7|30){return Err(invalid("Invalid usage period"))}
        let (local,record)={
            let mut s=self.state.lock().expect("native session");
            let local=s.usage.view(days);
            let record=if fetch&&!s.busy&&s.active_slots()==0&&s.pending.is_none(){s.record.clone()}else{None};
            if record.is_some(){s.busy=true;}
            (local,record)
        };
        let mut account=None;let mut error=None;
        if let Some(record)=record{
            let _reservation=Reservation{session:self.clone(),max_slots:record.max_slots,record:record.clone(),work_models:Vec::new(),administrative:true};
            match self.refresh(record).and_then(|r|request(&r.origin,"GET",&format!("/api/v1/users/usage?days={days}"),None,Some(&r.credentials.token))).and_then(|v|account_usage(&v)){
                Ok(v)=>account=Some(v),Err(e)=>error=Some(e.to_string()),
            }
        }else if fetch{error=Some("Native session is busy or unavailable; refresh after generation".into());}
        Ok(json!({"local":local,"account":account,"account_error":error,"days":days}))
    }
    pub(super) fn set_max_slots(&self,max_slots:usize)->io::Result<()>{
        if !(1..=8).contains(&max_slots){return Err(invalid("Concurrency must be between 1 and 8"))}
        let mut s=self.state.lock().expect("native session");
        if s.busy||s.active_slots()>0||s.pending.is_some(){return Err(invalid("Wait for active requests before changing concurrency"))}
        let mut record=s.record.clone().ok_or_else(||invalid("Sign in first"))?;
        record.max_slots=max_slots;self.store.write(&Some(&record))?;s.record=Some(record);Ok(())
    }
    pub(super) fn export_portable(&self)->Option<PortableWebui>{
        let s=self.state.lock().expect("native session");
        s.record.as_ref().map(|r|PortableWebui{origin:r.origin.clone(),max_slots:r.max_slots,model_context_overrides:r.model_context_overrides.clone()})
    }
    pub(super) fn apply_portable(&self,prefs:&PortableWebui)->io::Result<()>{
        prefs.validate()?;
        let mut s=self.state.lock().expect("native session");
        if s.busy||s.active_slots()>0||s.pending.is_some(){return Err(invalid("Native session is busy"))}
        let mut record=s.record.clone().filter(|r|r.origin==prefs.origin).ok_or_else(||invalid("Sign in to the imported server first"))?;
        let models=s.models.as_ref().ok_or_else(||invalid("Discover models before applying imported settings"))?;
        record.max_slots=prefs.max_slots;
        for (id,tokens) in &prefs.model_context_overrides{
            if models.contains(id){record.model_context_overrides.insert(id.clone(),*tokens);}
        }
        record.validate()?;self.store.write(&Some(&record))?;s.record=Some(record);Ok(())
    }
    pub(super) fn set_model_context(&self,model:&str,tokens:Option<u32>)->io::Result<()>{
        if tokens.is_some_and(|n|!(1024..=1<<20).contains(&n)){return Err(invalid("Pi context must be between 1024 and 1048576 tokens"))}
        let mut s=self.state.lock().expect("native session");
        if s.busy||s.active_slots()>0||s.pending.is_some(){return Err(invalid("Native session is busy"))}
        if !s.models.as_ref().is_some_and(|models|models.iter().any(|id|id==model)){return Err(invalid("Discover and select an exact model first"))}
        let mut record=s.record.clone().ok_or_else(||invalid("Sign in first"))?;
        match tokens{
            Some(n)=>{record.model_context_overrides.insert(model.to_owned(),n);},
            None=>{record.model_context_overrides.remove(model);},
        }
        self.store.write(&Some(&record))?;
        s.record=Some(record);
        Ok(())
    }
    pub(super) fn contains(&self,id:&str)->bool{
        self.state.lock().expect("native session").record.as_ref().is_some_and(|r|r.node_id()==id)
    }
    pub(super) fn reserve(self:&Arc<Self>,id:&str,model:&str)->io::Result<Reservation>{
        let mut s=self.state.lock().expect("native session");
        if s.free_slots()==0{return Err(invalid("Native session has no free slots"))}
        let record=s.record.clone().filter(|r|r.node_id()==id&&r.credentials.refresh_expires_at>now()).ok_or_else(||invalid("Selected native session is unavailable or expired"))?;
        if !s.models.as_ref().is_some_and(|m|m.iter().any(|name|name==model)){return Err(invalid("Discover and select an exact model first"))}
        s.project_active+=1;s.error=None;
        Ok(Reservation{session:self.clone(),max_slots:record.max_slots,record,work_models:Vec::new(),administrative:false})
    }
    pub(super) fn accepts_work_model(&self,id:&str,model:&str)->bool{
        let s=self.state.lock().expect("native session");
        s.record.as_ref().is_some_and(|r|r.node_id()==id&&r.credentials.refresh_expires_at>now())
            &&s.models.as_ref().is_some_and(|m|m.iter().any(|name|name==model))&&s.work_models.contains(model)
    }
    pub(super) fn reserve_work(self:&Arc<Self>,id:&str)->Option<Reservation>{
        let mut s=self.state.lock().expect("native session");
        if s.free_slots()==0{return None}
        let record=s.record.clone().filter(|r|r.node_id()==id&&r.credentials.refresh_expires_at>now())?;
        let work_models=s.models.as_ref()?.iter().filter(|m|s.work_models.contains(*m)).cloned().collect::<Vec<_>>();
        if work_models.is_empty(){return None}
        s.project_active+=1;s.error=None;
        Some(Reservation{session:self.clone(),max_slots:record.max_slots,record,work_models,administrative:false})
    }
    pub(super) fn open(path:&Path)->io::Result<Self>{
        let store=WebuiSessionStore::open(path)?;
        let record=store.read::<Option<Record>>()?.flatten();
        if let Some(r)=&record{r.validate()?;}
        let models=record.as_ref().and_then(|r|r.models.clone());
        let work_models=record.as_ref().map(|r|r.work_models.clone()).unwrap_or_default();
        Ok(Self{store,state:Mutex::new(State{record,models,work_models,..State::default()}),refresh_lock:Mutex::new(())})
    }
    pub(super) fn view(&self)->Value{
        let s=self.state.lock().expect("native session");
        json!({"origin":s.record.as_ref().map(|r|&r.origin).or_else(||s.pending.as_ref().map(|p|&p.origin)),
            "node_id":s.record.as_ref().map(Record::node_id),"project_active":s.project_active>0,"max_slots":s.max_slots(),"active_slots":s.active_slots(),"free_slots":s.free_slots(),"cooldown_seconds":s.cooldown_seconds(),"pi_context_tokens":default_pi_context(),
            "signed_in":s.record.is_some(),"access_expires_at":s.record.as_ref().map(|r|r.credentials.expires_at),
            "refresh_expires_at":s.record.as_ref().map(|r|r.credentials.refresh_expires_at),
            "login_pending":s.pending.is_some(),"login_url":s.pending.as_ref().and_then(|p|p.url.as_ref()),
            "busy":s.busy||s.active_slots()>0,"chat_active":s.chat.active(),"models":s.models,"work_models":s.work_models,"catalog_checked_at":s.record.as_ref().and_then(|r|r.catalog_checked_at),"model_context_tokens":s.record.as_ref().map(|r|&r.model_context_tokens),"model_context_overrides":s.record.as_ref().map(|r|&r.model_context_overrides),"error":s.error,"diagnostic":s.diagnostic,"diagnostic_results":s.diagnostic_results,"diagnostic_total":s.diagnostic_total,"execution_enabled":!s.work_models.is_empty()})
    }
    pub(super) fn start(self:&Arc<Self>,raw:&str)->io::Result<()>{
        let server=origin(raw.trim())?;
        let stop=Arc::new(AtomicBool::new(false));
        {
            let mut s=self.state.lock().expect("native session");
            if s.busy||s.active_slots()>0||s.pending.is_some()||s.record.is_some(){return Err(invalid("Finish or remove the current native session first"))}
            s.error=None;s.models=None;s.work_models.clear();s.pending=Some(Pending{origin:server.clone(),url:None,stop:stop.clone()});
        }
        let this=self.clone();
        tokio::spawn(async move{
            let worker=this.clone();let flag=stop.clone();
            let result=tokio::task::spawn_blocking(move||worker.login(&server,&flag)).await.unwrap_or_else(|_|Err(invalid("Native sign-in worker failed")));
            let mut s=this.state.lock().expect("native session");
            s.pending=None;
            match result{
                Ok(record) if !stop.load(Ordering::Acquire)=>{
                    match this.store.write(&Some(&record)){
                        Ok(())=>s.record=Some(record),
                        Err(_)=>s.error=Some("Could not save native session; revoke it in Open WebUI account settings".into()),
                    }
                },
                Ok(_)=>s.error=Some("Sign-in cancelled; revoke any created session in Open WebUI account settings".into()),
                Err(e)=>s.error=Some(e.to_string()),
            }
        });
        Ok(())
    }
    fn login(&self,server:&str,stop:&AtomicBool)->io::Result<Record>{
        let listener=TcpListener::bind("127.0.0.1:0")?;
        let host=format!("127.0.0.1:{}",listener.local_addr()?.port());
        let redirect=format!("http://{host}/callback");
        let state=secret()?;let verifier=secret()?;
        let response=request(server,"POST",&format!("{AUTH}/requests"),Some(json!({"name":"Lyra Client","redirect_uri":redirect,"state":state,"code_challenge":challenge(&verifier)})),None)?;
        let id=response["session_id"].as_str().filter(|s|valid_uuid(s)).ok_or_else(||invalid("Invalid native login request ID"))?;
        if stop.load(Ordering::Acquire){return Err(invalid("Sign-in cancelled"))}
        {
            let mut s=self.state.lock().expect("native session");
            let p=s.pending.as_mut().ok_or_else(||invalid("Sign-in cancelled"))?;
            p.url=Some(format!("{server}/auth/sessions/{id}"));
        }
        let code=wait_callback(listener,&host,&state,stop)?;
        if stop.load(Ordering::Acquire){return Err(invalid("Sign-in cancelled"))}
        let value=request(server,"POST",&format!("{AUTH}/exchange"),Some(json!({"session_id":id,"code":code,"redirect_uri":redirect,"code_verifier":verifier})),None)?;
        Ok(Record{origin:server.into(),credentials:credentials(value,id)?,refresh_request:None,pi_context_tokens:default_pi_context(),max_slots:1,models:None,work_models:Default::default(),catalog_checked_at:None,model_context_tokens:Default::default(),model_context_overrides:Default::default()})
    }
    pub(super) fn cancel(&self)->io::Result<()>{
        let s=self.state.lock().expect("native session");
        let p=s.pending.as_ref().ok_or_else(||invalid("No pending native sign-in"))?;
        p.stop.store(true,Ordering::Release);Ok(())
    }
    fn save(&self,record:Record)->io::Result<()>{
        self.store.write(&Some(&record))?;
        self.state.lock().expect("native session").record=Some(record);
        Ok(())
    }
    // Catalog and tool evidence are bound to this exact authenticated session.
    // Always update the in-memory record too, so a later token refresh cannot
    // restore an invalidated model from an older snapshot.
    fn persist_catalog(&self,s:&mut State)->io::Result<()>{
        let record=s.record.as_mut().ok_or_else(||invalid("Sign in first"))?;
        record.models=s.models.clone();
        record.work_models=s.work_models.clone();
        self.store.write(&Some(&*record))
    }
    fn refresh(&self,record:Record)->io::Result<Record>{
        // Serialize token rotation, not inference. Every concurrent request
        // reloads the latest durable session after acquiring the refresh lock.
        let _refresh=self.refresh_lock.lock().map_err(|_|invalid("Native refresh lock unavailable"))?;
        let mut record=self.state.lock().expect("native session").record.clone()
            .filter(|r|r.node_id()==record.node_id()).ok_or_else(||invalid("Native session identity changed"))?;
        if record.credentials.refresh_expires_at<=now(){return Err(invalid("Native session expired; sign in again"))}
        if record.refresh_request.is_none()&&record.credentials.expires_at>now()+60{return Ok(record)}
        if record.refresh_request.is_none(){
            record.refresh_request=Some(uuid()?);
            // Persist identity BEFORE rotating so an interrupted request can
            // use the documented idempotent refresh recovery on the next click.
            self.save(record.clone())?;
        }
        let value=request(&record.origin,"POST",&format!("{AUTH}/refresh"),Some(json!({"refresh_token":record.credentials.refresh_token,"request_id":record.refresh_request})),None)?;
        record.credentials=credentials(value,&record.credentials.session_id)?;
        record.refresh_request=None;
        self.save(record.clone())?;
        Ok(record)
    }
    pub(super) async fn probe(self:Arc<Self>,revoke:bool)->io::Result<()>{
        let record={
            let mut s=self.state.lock().expect("native session");
            if s.busy||s.active_slots()>0||s.pending.is_some(){return Err(invalid("Native session is busy"))}
            let r=s.record.clone().ok_or_else(||invalid("Sign in first"))?;
            s.busy=true;s.error=None;s.diagnostic=None;s.diagnostic_results.clear();s.diagnostic_total=0;r
        };
        let this=self.clone();
        tokio::spawn(async move{
            let worker=this.clone();
            let result=tokio::task::spawn_blocking(move||{
                let r=worker.refresh(record)?;
                if revoke{
                    let value=request(&r.origin,"DELETE",&format!("{AUTH}/{}",r.credentials.session_id),None,Some(&r.credentials.token))?;
                    if value["status"]!=true{return Err(invalid("Server did not confirm session revocation"))}
                    worker.store.write(&Option::<Record>::None)?;
                    Ok(None)
                }else{
                    let value=request(&r.origin,"GET","/api/v1/models",None,Some(&r.credentials.token))?;
                    let models=super::api_catalog::models(&serde_json::to_vec(&value)?)?;
                    let contexts=model_contexts(&value);
                    Ok::<_,io::Error>(Some((models,contexts)))
                }
            }).await.unwrap_or_else(|_|Err(invalid("Native session worker failed")));
            let mut s=this.state.lock().expect("native session");
            s.busy=false;
            match result{
                Ok(Some((models,contexts)))=>{
                    s.work_models.retain(|id|models.contains(id));
                    if let Some(record)=s.record.as_mut(){
                        record.catalog_checked_at=Some(now());
                        record.model_context_overrides.retain(|id,_|models.contains(id));
                        record.model_context_tokens=contexts;
                    }
                    s.models=Some(models);
                    match this.persist_catalog(&mut s){
                        Ok(())=>Ok(()),
                        Err(error)=>{s.error=Some(error.to_string());Err(error)}
                    }
                },
                Ok(None)=>{*s=State::default();Ok(())},
                Err(error)=>{s.error=Some(error.to_string());Err(error)},
            }
        }).await.map_err(|_|invalid("Native session worker failed"))?
    }
    pub(super) fn diagnose(self:&Arc<Self>,model:String,mode:ProbeMode)->io::Result<()>{
        self.diagnose_models(Some(model),mode)
    }
    pub(super) fn diagnose_all(self:&Arc<Self>,mode:ProbeMode)->io::Result<()>{
        self.diagnose_models(None,mode)
    }
    fn diagnose_models(self:&Arc<Self>,selected:Option<String>,mode:ProbeMode)->io::Result<()>{
        let stop=Arc::new(AtomicBool::new(false));
        let models={
            let mut s=self.state.lock().expect("native session");
            if s.busy||s.active_slots()>0||s.pending.is_some(){return Err(invalid("Native session is busy"))}
            if s.record.is_none(){return Err(invalid("Sign in first"))}
            let catalog=s.models.as_ref().filter(|m|!m.is_empty()).ok_or_else(||invalid("Discover models first"))?;
            let models=match selected{
                Some(model) if catalog.contains(&model)=>vec![model],
                Some(_)=>return Err(invalid("Discover and select an exact model first")),
                None=>catalog.clone(),
            };
            s.busy=true;s.error=None;s.diagnostic_stop=Some(stop.clone());
            s.diagnostic=None;s.diagnostic_results.clear();s.diagnostic_total=models.len();
            models
        };
        let this=self.clone();
        tokio::spawn(async move{
            for model in models{
                let record={
                    let mut s=this.state.lock().expect("native session");
                    if stop.load(Ordering::Acquire){break}
                    if mode==ProbeMode::Tools&&s.work_models.remove(&model){
                        if let Err(e)=this.persist_catalog(&mut s){s.error=Some(format!("Could not save Work model invalidation: {e}"));break}
                    }
                    let Some(record)=s.record.clone() else{break};
                    s.diagnostic=Some(Diagnostic{model:model.clone(),mode,status:"running",elapsed_ms:0,first_text_ms:None,text:String::new(),reasoning_chars:0,usage:None,finish_reason:None,error:None});
                    record
                };
                let start=Instant::now();
                let worker=this.clone();let flag=stop.clone();let probe_model=model.clone();
                let result=tokio::task::spawn_blocking(move||{
                    let record=worker.refresh(record)?;
                    diagnostic_request(&record,&probe_model,mode,&flag,|out|{
                        if let Some(d)=worker.state.lock().expect("native session").diagnostic.as_mut(){update_diagnostic(d,out,start);}
                    })
                }).await.unwrap_or_else(|_|Err(invalid("Diagnostic worker failed")));
                let mut s=this.state.lock().expect("native session");
                if let Some(d)=s.diagnostic.as_mut(){
                    d.elapsed_ms=elapsed(start);
                    match result{
                        Ok(out)=>{
                            update_diagnostic(d,&out,start);
                            d.status=if stop.load(Ordering::Acquire){"cancelled"}else if out.finish_reason.as_deref()!=Some("stop")||out.text.trim().is_empty(){"incomplete"}else if out.text.trim()=="LYRA_OK"{"passed"}else{"unexpected_text"};
                        },
                        Err(e)=>{
                            d.status=if stop.load(Ordering::Acquire){"cancelled"}else{"failed"};
                            if d.status=="failed"{d.error=Some(e.to_string());}
                        },
                    }
                }
                if mode==ProbeMode::Tools&&s.diagnostic.as_ref().is_some_and(|d|d.status=="passed"){
                    s.work_models.insert(model.clone());
                    if let Err(e)=this.persist_catalog(&mut s){
                        s.work_models.remove(&model);
                        let _=this.persist_catalog(&mut s);
                        if let Some(d)=s.diagnostic.as_mut(){d.status="failed";d.error=Some(format!("Could not save Work evidence: {e}"));}
                    }
                }
                if let Some(d)=s.diagnostic.as_ref(){
                    let summary=DiagnosticSummary{model:d.model.clone(),mode:d.mode,status:d.status,elapsed_ms:d.elapsed_ms,error:d.error.clone()};
                    s.diagnostic_results.push(summary);
                }
            }
            let mut s=this.state.lock().expect("native session");
            s.busy=false;s.diagnostic_stop=None;
            // A cancellation between models must not leave the previous result
            // marked as stopping.
            if let Some(d)=s.diagnostic.as_mut(){if d.status=="stopping"{d.status="cancelled";}}
        });
        Ok(())
    }
    pub(super) fn stop_diagnostic(&self)->io::Result<()>{
        let mut s=self.state.lock().expect("native session");
        let stop=s.diagnostic_stop.as_ref().ok_or_else(||invalid("No active diagnostic"))?;
        stop.store(true,Ordering::Release);
        if let Some(d)=s.diagnostic.as_mut(){if d.status=="running"{d.status="stopping";}}
        Ok(())
    }
    pub(super) fn chat_view(&self)->Value{
        self.state.lock().expect("native session").chat.view()
    }
    pub(super) fn chat_stop(&self,id:&str)->io::Result<()>{
        self.state.lock().expect("native session").chat.stop(id)
    }
    pub(super) fn chat_clear(&self)->io::Result<()>{
        let s=self.state.lock().expect("native session");
        if s.busy||s.pending.is_some(){return Err(invalid("Native session is busy"))}
        s.chat.clear()
    }
    pub(super) fn chat_start(self:&Arc<Self>,model:String,prompt:String,id:String)->io::Result<Value>{
        let s=self.state.lock().expect("native session");
        if s.busy||s.pending.is_some()||s.project_active>=s.max_slots()||s.cooldown_seconds()>0{return Err(invalid("Native session has no free slots or is rate limited"))}
        let record=s.record.clone().ok_or_else(||invalid("Sign in first"))?;
        if !s.models.as_ref().is_some_and(|m|m.contains(&model)){return Err(invalid("Discover and select an exact model first"))}
        let this=self.clone();
        // Lock order: session -> chat. The worker refreshes without holding
        // the chat lock. Active chat prevents probe, revoke or account changes.
        s.chat.start_with(Protocol::Compatible,model,prompt,id,Options::default(),
            move |model,messages,_,stop,publish|{
                if stop.load(Ordering::Acquire){return Err(invalid("Generation stopped locally"))}
                let record=this.refresh(record)?;
                let mut usage=None;
                let mut publish=publish;
                let result=chat_request(&record,model,messages,stop,|out|{
                    if let Some(value)=&out.usage{merge_usage(&mut usage,value);}
                    publish(out);
                });
                if let Ok(out)=&result{if let Some(value)=&out.usage{merge_usage(&mut usage,value);}}
                if let Err(error)=&result{api_stream::observe_rate_limit(&record.node_id(),error);}
                this.record_usage(model,usage.as_ref(),result.is_ok());
                result
            })
    }
    pub(super) fn forget(&self)->io::Result<()>{
        let mut s=self.state.lock().expect("native session");
        if s.busy||s.active_slots()>0||s.pending.is_some(){return Err(invalid("Native session is busy"))}
        self.store.write(&Option::<Record>::None)?;
        *s=State::default();
        Ok(())
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn portable_webui_rejects_credentials_and_invalid_context(){
        let p:PortableWebui=serde_json::from_value(json!({"origin":"https://example.com","max_slots":3,"model_context_overrides":{"model":32768}})).unwrap();
        assert!(p.validate().is_ok());
        let serialized=serde_json::to_value(&p).unwrap();
        assert!(serialized.get("credentials").is_none());
        let bad:PortableWebui=serde_json::from_value(json!({"origin":"https://example.com","max_slots":3,"model_context_overrides":{"model":0}})).unwrap();
        assert!(bad.validate().is_err());
    }
    #[test]fn usage_counts_latest_report_not_streaming_sum(){
        let frames=b"data: {\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}\n\ndata: {\"usage\":{\"completion_tokens\":4,\"total_tokens\":7}}\n\ndata: [DONE]\n\n";
        let mut reader=UsageReader{inner:&frames[..],line:Vec::new(),skipping:false,usage:None,done:false};
        let mut output=Vec::new();reader.read_to_end(&mut output).unwrap();
        assert_eq!(output,frames);assert!(reader.done);
        let mut ledger=UsageLedger::default();
        ledger.add("test",reader.usage.as_ref(),true);ledger.add("test",None,false);
        let value=ledger.view(7);
        assert_eq!(value["totals"]["total_tokens"],7);assert_eq!(value["totals"]["output_tokens"],4);
        assert_eq!(value["totals"]["requests"],2);assert_eq!(value["totals"]["missing"],1);
        assert_eq!(value["totals"]["total_reports"],1);
        let account=account_usage(&json!({"totals":{"lifetime_tokens":100,"secret":"no"},"top_models":[{"model_id":"m","total_tokens":12}]})).unwrap();
        assert_eq!(account["totals"]["lifetime_tokens"],100);assert!(account["totals"].get("secret").is_none());
        assert_eq!(account["models"][0]["total_tokens"],12);
    }
    #[test]fn hub_webui_pkce_and_callback_validation(){
        assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),"E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(secret().unwrap().len(),43);assert!(valid_uuid(&uuid().unwrap()));
        assert_eq!(callback_code("/callback?state=abc&code=one%2Etwo","abc").unwrap(),"one.two");
        for bad in ["/callback?state=wrong&code=x","/callback?state=abc&code=x&code=y","/other?state=abc&code=x","/callback?state=abc","/callback?state=abc&code=x%0A"]{assert!(callback_code(bad,"abc").is_err());}
        assert_eq!(origin("https://ai.aero.ru/").unwrap(),"https://ai.aero.ru");
        for bad in ["http://example.org","https://example.org/api","https://a:b@example.org","https://example.org?x=y"]{assert!(origin(bad).is_err());}
    }
    #[test]fn hub_webui_callback_uses_loopback_host_and_state(){
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let addr=listener.local_addr().unwrap();
        let host=addr.to_string();
        let client=std::thread::spawn(move||{
            for (host,state) in [("attacker.example".to_owned(),"correct"),(addr.to_string(),"wrong"),(addr.to_string(),"correct")]{
                let mut stream=TcpStream::connect(addr).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                write!(stream,"GET /callback?code=one-time&state={state} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").unwrap();
                let mut response=String::new();stream.read_to_string(&mut response).unwrap();
                assert!(!response.contains("one-time"));
            }
        });
        let code=wait_callback(listener,&host,"correct",&AtomicBool::new(false)).unwrap();
        assert_eq!(code,"one-time");client.join().unwrap();
    }
    #[test]fn hub_webui_diagnostic_payload_and_json_validation(){
        for mode in [ProbeMode::Json,ProbeMode::Stream]{
            let value=probe_payload("model-a",mode);
            assert_eq!(value["messages"][0]["content"],PROBE_PROMPT);
            assert_eq!(value["stream"],mode==ProbeMode::Stream);
            for field in ["chat_id","session_id","tools","tool_ids","files","features","parent_id"]{assert!(value.get(field).is_none());}
        }
        let good=json!({"choices":[{"message":{"role":"assistant","content":"LYRA_OK","reasoning_content":"think"},"finish_reason":"stop"}],"usage":{"total_tokens":12,"private":"not exposed"}});
        let out=parse_json_completion(good.clone()).unwrap();assert_eq!(out.text,"LYRA_OK");assert_eq!(out.reasoning,"think");assert!(out.usage.unwrap().get("private").is_none());
        let mut bad=good.clone();bad["choices"][0]["message"]["tool_calls"]=json!([{"id":"call"}]);assert!(parse_json_completion(bad).is_err());
        let mut bad=good.clone();bad["choices"][0]["finish_reason"]=Value::Null;assert!(parse_json_completion(bad).is_err());
    }
    #[test]fn hub_webui_tool_probe_requires_a_real_correlated_roundtrip(){
        use super::super::api_tools::Call;
        let mut rounds=0;
        let stop=AtomicBool::new(false);
        let out=tool_probe("exact",&stop,|body,_|{
            rounds+=1;
            assert_eq!(body["model"],"exact");
            assert_eq!(body["stream"],true);
            assert_eq!(body["tools"].as_array().unwrap().len(),1);
            for field in ["chat_id","session_id","tool_ids","files","features","parent_id"]{assert!(body.get(field).is_none());}
            let mut out=Output::default();
            if rounds==1{
                assert_eq!(body["messages"],json!([{"role":"user","content":TOOL_PROBE_PROMPT}]));
                out.calls.push(Call::from_fields("call_1",TOOL_PROBE_NAME,"{}").unwrap());
                out.finish_reason=Some("tool_calls".into());
            }else{
                let msgs=body["messages"].as_array().unwrap();
                assert_eq!(msgs.len(),3);
                assert_eq!(msgs[1]["tool_calls"][0]["id"],"call_1");
                assert_eq!(msgs[2]["role"],"tool");
                assert_eq!(msgs[2]["tool_call_id"],"call_1");
                let result:Value=serde_json::from_str(msgs[2]["content"].as_str().unwrap()).unwrap();
                let value=result["value"].as_str().unwrap();
                assert!(value.starts_with("LYRA_")&&value.len()==21);
                out.text=value.into();out.finish_reason=Some("stop".into());
            }
            Ok(out)
        },|_|{}).unwrap();
        assert_eq!(rounds,2);assert_eq!(out.text,"LYRA_OK");
    }
    #[test]fn hub_webui_tool_probe_uses_strict_sse_decoder_for_both_rounds(){
        let stop=AtomicBool::new(false);
        let mut rounds=0;
        let result=tool_probe("exact",&stop,|body,emit|{
            rounds+=1;
            let event=if rounds==1{
                json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_sse","type":"function","function":{"name":TOOL_PROBE_NAME,"arguments":"{}"}}]},"finish_reason":"tool_calls"}]})
            }else{
                assert_eq!(body["messages"][2]["tool_call_id"],"call_sse");
                let tool_result:Value=serde_json::from_str(body["messages"][2]["content"].as_str().unwrap()).unwrap();
                json!({"choices":[{"index":0,"delta":{"content":tool_result["value"]},"finish_reason":"stop"}]})
            };
            let wire=format!("data: {event}\n\ndata: [DONE]\n\n");
            api_stream::parse_with_tools(wire.as_bytes(),Protocol::Compatible,true,&stop,emit)
        },|_|{}).unwrap();
        assert_eq!(rounds,2);assert_eq!(result.text,"LYRA_OK");
    }
    #[test]fn hub_webui_tool_probe_rejects_text_only_wrong_calls_and_fake_results(){
        use super::super::api_tools::Call;
        for scenario in 0..5{
            let mut rounds=0;
            let result=tool_probe("exact",&AtomicBool::new(false),|_,_|{
                rounds+=1;let mut out=Output::default();
                if rounds==2||scenario==0{out.text="LYRA_OK".into();out.finish_reason=Some("stop".into());}
                else{
                    out.finish_reason=Some("tool_calls".into());
                    out.calls.push(Call::from_fields("call_1",if scenario==1{"read"}else{TOOL_PROBE_NAME},if scenario==2{r#"{"path":"file"}"#}else{"{}"}).unwrap());
                    if scenario==3{out.calls.push(Call::from_fields("call_2",TOOL_PROBE_NAME,"{}").unwrap());}
                }
                Ok(out)
            },|_|{});
            assert!(result.is_err());
            assert_eq!(rounds,if scenario==4{2}else{1});
        }
    }
    #[test]fn hub_webui_diagnostic_sends_only_fixed_stateless_request(){
        use std::io::{BufRead,BufReader};
        for mode in [ProbeMode::Json,ProbeMode::Stream]{
            let listener=TcpListener::bind("127.0.0.1:0").unwrap();
            let addr=listener.local_addr().unwrap();
            let server=std::thread::spawn(move||{
                let (mut socket,_)=listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader=BufReader::new(&socket);let mut line=String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("POST /api/chat/completions HTTP/1.1"));
                let mut size=0usize;let mut authorized=false;
                loop{
                    line.clear();if reader.read_line(&mut line).unwrap()==0||line.trim().is_empty(){break}
                    if let Some((name,value))=line.split_once(':'){
                        if name.eq_ignore_ascii_case("content-length"){size=value.trim().parse().unwrap();}
                        if name.eq_ignore_ascii_case("authorization"){authorized=value.trim()=="Bearer access-test";}
                    }
                }
                assert!(authorized&&size>0&&size<4096);
                let mut body=vec![0;size];reader.read_exact(&mut body).unwrap();drop(reader);
                assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(),probe_payload("model-a",mode));
                let (content_type,wire)=match mode{
                    ProbeMode::Tools=>unreachable!("text-only diagnostic test"),
                    ProbeMode::Json=>("application/json",r#"{"choices":[{"message":{"role":"assistant","content":"LYRA_OK"},"finish_reason":"stop"}]}"#.to_owned()),
                    ProbeMode::Stream=>("text/event-stream","data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"LYRA_OK\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_owned()),
                };
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{wire}",wire.len()).unwrap();
            });
            // Internal mock only: public session setup still requires HTTPS.
            let record=Record{origin:format!("http://{addr}"),credentials:Credentials{session_id:uuid().unwrap(),token:"access-test".into(),token_type:"Bearer".into(),expires_at:now()+900,refresh_token:"not-sent".into(),refresh_expires_at:now()+3600},refresh_request:None,pi_context_tokens:default_pi_context(),max_slots:1,models:None,work_models:Default::default(),catalog_checked_at:None,model_context_tokens:Default::default(),model_context_overrides:Default::default()};
            let mut observed=false;
            let out=diagnostic_request(&record,"model-a",mode,&AtomicBool::new(false),|o|{observed|=o.text=="LYRA_OK";}).unwrap();
            assert_eq!(out.text,"LYRA_OK");assert_eq!(out.finish_reason.as_deref(),Some("stop"));
            assert_eq!(observed,mode==ProbeMode::Stream);server.join().unwrap();
        }
    }
    #[tokio::test]
    async fn hub_webui_native_chat_shares_confirmed_history_and_never_replays(){
        use std::io::{BufRead,BufReader};
        let d=tempfile::tempdir().unwrap();
        let session=Arc::new(Session::open(&d.path().canonicalize().unwrap()).unwrap());
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let addr=listener.local_addr().unwrap();
        let server=std::thread::spawn(move||{
            for i in 0..2{
                let (mut socket,_)=listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader=BufReader::new(&socket);let mut line=String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("POST /api/chat/completions HTTP/1.1"));
                let mut size=0usize;let mut authorized=false;
                loop{
                    line.clear();if reader.read_line(&mut line).unwrap()==0||line.trim().is_empty(){break}
                    if let Some((name,value))=line.split_once(':'){
                        if name.eq_ignore_ascii_case("content-length"){size=value.trim().parse().unwrap();}
                        if name.eq_ignore_ascii_case("authorization"){authorized=value.trim()=="Bearer access-test";}
                    }
                }
                assert!(authorized&&size>0&&size<4096);
                let mut body=vec![0;size];reader.read_exact(&mut body).unwrap();drop(reader);
                let payload:Value=serde_json::from_slice(&body).unwrap();
                assert_eq!(payload["model"],"model-a");assert_eq!(payload["stream"],true);
                assert!(payload.get("tools").is_none());assert!(payload.get("chat_id").is_none());
                let expected=if i==0{json!([{"role":"user","content":"First"}])}
                else{json!([{"role":"user","content":"First"},{"role":"assistant","content":"Reply"},{"role":"user","content":"Next"}])};
                assert_eq!(payload["messages"],expected);
                let wire="data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Reply\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{wire}",wire.len()).unwrap();
            }
        });
        // Only the internal test can construct a plain HTTP mock record.
        {
            let mut s=session.state.lock().unwrap();
            s.record=Some(Record{origin:format!("http://{addr}"),credentials:Credentials{session_id:uuid().unwrap(),token:"access-test".into(),token_type:"Bearer".into(),expires_at:now()+900,refresh_token:"not-sent".into(),refresh_expires_at:now()+3600},refresh_request:None,pi_context_tokens:default_pi_context(),max_slots:1,models:None,work_models:Default::default(),catalog_checked_at:None,model_context_tokens:Default::default(),model_context_overrides:Default::default()});
            s.models=Some(vec!["model-a".into()]);
        }
        assert!(session.chat_start("unknown".into(),"No".into(),"bad".into()).is_err());
        for (id,prompt) in [("one","First"),("two","Next")]{
            session.chat_start("model-a".into(),prompt.into(),id.into()).unwrap();
            // The identical request must not start another HTTP request.
            session.chat_start("model-a".into(),prompt.into(),id.into()).unwrap();
            let deadline=Instant::now()+Duration::from_secs(10);
            while session.view()["chat_active"]==true{
                assert!(Instant::now()<deadline);tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let view=session.chat_view();
            assert_eq!(view["turns"].as_array().unwrap().last().unwrap()["status"],"completed");
            assert!(session.chat_start("model-a".into(),"different".into(),id.into()).is_err());
        }
        server.join().unwrap();
        assert_eq!(session.chat_view()["turns"].as_array().unwrap().len(),2);
        session.forget().unwrap();assert_eq!(session.chat_view()["turns"],json!([]));
    }
    #[tokio::test]
    async fn hub_webui_diagnose_all_reports_each_model_in_order(){
        use std::io::{BufRead,BufReader};
        let d=tempfile::tempdir().unwrap();
        let session=Arc::new(Session::open(&d.path().canonicalize().unwrap()).unwrap());
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let addr=listener.local_addr().unwrap();
        let server=std::thread::spawn(move||{
            for (model,reply) in [("alpha","LYRA_OK"),("beta","unexpected")]{
                let (mut socket,_)=listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader=BufReader::new(&socket);let mut line=String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("POST /api/chat/completions HTTP/1.1"));
                let mut size=0usize;
                loop{
                    line.clear();if reader.read_line(&mut line).unwrap()==0||line.trim().is_empty(){break}
                    if let Some((name,value))=line.split_once(':'){
                        if name.eq_ignore_ascii_case("content-length"){size=value.trim().parse().unwrap();}
                    }
                }
                assert!(size>0&&size<4096);
                let mut bytes=vec![0;size];reader.read_exact(&mut bytes).unwrap();drop(reader);
                let payload:Value=serde_json::from_slice(&bytes).unwrap();
                assert_eq!(payload,probe_payload(model,ProbeMode::Json));
                let body=json!({"choices":[{"message":{"role":"assistant","content":reply},"finish_reason":"stop"}]}).to_string();
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        {
            let mut s=session.state.lock().unwrap();
            s.models=Some(vec!["alpha".into(),"beta".into()]);
            s.record=Some(Record{origin:format!("http://{addr}"),credentials:Credentials{session_id:uuid().unwrap(),token:"access-test".into(),token_type:"Bearer".into(),expires_at:now()+900,refresh_token:"not-sent".into(),refresh_expires_at:now()+3600},refresh_request:None,pi_context_tokens:default_pi_context(),max_slots:1,models:s.models.clone(),work_models:Default::default(),catalog_checked_at:None,model_context_tokens:Default::default(),model_context_overrides:Default::default()});
        }
        session.diagnose_all(ProbeMode::Json).unwrap();
        assert!(session.diagnose_all(ProbeMode::Json).is_err());
        let deadline=Instant::now()+Duration::from_secs(10);
        while session.view()["busy"]==true{
            assert!(Instant::now()<deadline);tokio::time::sleep(Duration::from_millis(10)).await;
        }
        server.join().unwrap();
        let view=session.view();
        assert_eq!(view["diagnostic_total"],2);
        let results=view["diagnostic_results"].as_array().unwrap();
        assert_eq!(results.len(),2);
        assert_eq!(results[0]["model"],"alpha");assert_eq!(results[0]["status"],"passed");
        assert_eq!(results[1]["model"],"beta");assert_eq!(results[1]["status"],"unexpected_text");
        assert_eq!(view["work_models"],json!([]));
    }
    #[tokio::test]
    async fn hub_webui_project_reservation_is_session_bound_and_exclusive(){
        let d=tempfile::tempdir().unwrap();
        let session=Arc::new(Session::open(&d.path().canonicalize().unwrap()).unwrap());
        let record=Record{origin:"https://example.com".into(),credentials:Credentials{session_id:uuid().unwrap(),token:"access-test".into(),token_type:"Bearer".into(),expires_at:now()+900,refresh_token:"refresh-test".into(),refresh_expires_at:now()+3600},refresh_request:None,pi_context_tokens:default_pi_context(),max_slots:1,models:None,work_models:Default::default(),catalog_checked_at:None,model_context_tokens:Default::default(),model_context_overrides:Default::default()};
        let id=record.node_id();
        assert!(webui_node(&id));
        assert!(!id.contains(&record.credentials.session_id));
        let mut rotated=record.clone();rotated.credentials.token="rotated".into();
        assert_eq!(rotated.node_id(),id);
        let mut changed=record.clone();changed.credentials.session_id=uuid().unwrap();
        assert_ne!(changed.node_id(),id);
        let mut other_origin=record.clone();other_origin.origin="https://another.example.com".into();
        assert_ne!(other_origin.node_id(),id);
        {
            let mut s=session.state.lock().unwrap();
            s.record=Some(record);s.models=Some(vec!["exact".into()]);
        }
        assert!(session.reserve_work(&id).is_none());
        assert!(!session.accepts_work_model(&id,"exact"));
        session.state.lock().unwrap().work_models.insert("exact".into());
        assert!(session.accepts_work_model(&id,"exact"));
        assert!(!session.accepts_work_model(&changed.node_id(),"exact"));
        assert!(!session.accepts_work_model(&id,"unknown"));
        let work=session.reserve_work(&id).unwrap();
        assert_eq!(work.work_models,vec!["exact".to_owned()]);
        assert!(session.reserve(&id,"exact").is_err());
        drop(work);
        assert!(session.reserve(&changed.node_id(),"exact").is_err());
        assert!(session.reserve(&id,"unknown").is_err());
        let reservation=session.reserve(&id,"exact").unwrap();
        assert_eq!(session.view()["project_active"],true);
        assert!(session.reserve(&id,"exact").is_err());
        assert!(session.diagnose("exact".into(),ProbeMode::Stream).is_err());
        assert!(session.chat_start("exact".into(),"No".into(),"one".into()).is_err());
        assert!(session.clone().probe(true).await.is_err());
        assert!(session.forget().is_err());
        drop(reservation);
        assert_eq!(session.view()["busy"],false);
        session.forget().unwrap();
        assert!(!session.contains(&id));
        assert!(session.reserve(&id,"exact").is_err());
    }
    #[test]fn webui_parallel_slots_persist_and_refresh_uses_latest_record(){
        let dir=tempfile::tempdir().unwrap();let path=dir.path().canonicalize().unwrap();
        let session=Arc::new(Session::open(&path).unwrap());
        let record=Record{origin:"https://example.com".into(),credentials:Credentials{session_id:uuid().unwrap(),token:"old-access".into(),token_type:"Bearer".into(),expires_at:now()+900,refresh_token:"refresh-test".into(),refresh_expires_at:now()+3600},refresh_request:None,max_slots:1,pi_context_tokens:default_pi_context(),models:Some(vec!["exact".into()]),work_models:std::collections::BTreeSet::from(["exact".into()]),catalog_checked_at:None,model_context_tokens:Default::default(),model_context_overrides:Default::default()};
        let id=record.node_id();
        session.save(record.clone()).unwrap();drop(session);
        let session=Arc::new(Session::open(&path).unwrap());
        assert_eq!(session.view()["max_slots"],1);
        session.set_max_slots(3).unwrap();
        let first=session.reserve_work(&id).unwrap();
        let second=session.reserve_work(&id).unwrap();
        let third=session.reserve(&id,"exact").unwrap();
        assert_eq!(session.view()["active_slots"],3);
        assert!(session.reserve_work(&id).is_none());
        assert!(session.forget().is_err());
        assert!(session.set_max_slots(1).is_err());
        drop(second);
        assert_eq!(session.view()["free_slots"],1);
        let mut current=session.state.lock().unwrap().record.clone().unwrap();
        current.credentials.token="new-access".into();
        session.save(current).unwrap();
        assert_eq!(session.refresh(record).unwrap().credentials.token,"new-access");
        drop(first);drop(third);drop(session);
        let session=Session::open(&path).unwrap();
        assert_eq!(session.view()["max_slots"],3);
        assert_eq!(session.view()["active_slots"],0);
    }
    #[test]fn hub_webui_catalog_context_is_per_model_and_not_an_output_limit(){
        let value=json!({"data":[
            {"id":"a","context_length":128000,"info":{"params":{"num_ctx":32768}}},
            {"id":"b","max_model_len":65536},
            {"id":"c","info":{"meta":{"context_length":200000}}},
            {"id":"d","max_tokens":4096,"max_completion_tokens":8192},
            {"id":"e","context_length":-1},
            {"id":"f","context_window":2097152},
            {"id":"a","context_length":16384}
        ]});
        let contexts=model_contexts(&value);
        assert_eq!(contexts,ModelContexts::from([("a".into(),16384),("b".into(),65536),("c".into(),200000),("f".into(),1048576)]));
    }
    #[test]fn hub_webui_session_store_redacts_tokens(){
        let d=tempfile::tempdir().unwrap();let path=d.path().canonicalize().unwrap();
        let session=Arc::new(Session::open(&path).unwrap());
        let record=Record{origin:"https://example.org".into(),credentials:Credentials{session_id:uuid().unwrap(),token:"access-secret".into(),token_type:"Bearer".into(),expires_at:now()+900,refresh_token:"refresh-secret".into(),refresh_expires_at:now()+3600},refresh_request:Some(uuid().unwrap()),pi_context_tokens:default_pi_context(),max_slots:1,models:None,work_models:Default::default(),catalog_checked_at:None,model_context_tokens:Default::default(),model_context_overrides:Default::default()};
        let mut record=record;
        record.models=Some(vec!["exact".into(),"chat-only".into()]);
        record.work_models.insert("exact".into());
        record.catalog_checked_at=Some(now());
        record.model_context_tokens.insert("exact".into(),131072);
        let id=record.node_id();
        session.save(record).unwrap();drop(session);
        let session=Arc::new(Session::open(&path).unwrap());
        assert_eq!(session.view()["models"],json!(["exact","chat-only"]));
        assert_eq!(session.view()["work_models"],json!(["exact"]));
        assert_eq!(session.view()["model_context_tokens"]["exact"],131072);
        {
            let reservation=session.reserve(&id,"exact").unwrap();
            assert_eq!(reservation.pi_context_tokens("exact"),131072);
            assert_eq!(reservation.pi_context_tokens("chat-only"),8192);
        }
        session.set_model_context("exact",Some(32768)).unwrap();
        session.set_model_context("chat-only",Some(16384)).unwrap();
        assert!(session.set_model_context("unknown",Some(8192)).is_err());
        assert!(session.set_model_context("exact",Some(1)).is_err());
        {
            let reservation=session.reserve(&id,"exact").unwrap();
            assert_eq!(reservation.pi_context_tokens("exact"),32768);
            assert_eq!(reservation.pi_context_tokens("chat-only"),16384);
        }
        session.set_model_context("exact",None).unwrap();
        {
            let reservation=session.reserve(&id,"exact").unwrap();
            assert_eq!(reservation.pi_context_tokens("exact"),131072);
        }
        assert!(session.accepts_work_model(&id,"exact"));
        assert!(!session.accepts_work_model(&id,"chat-only"));
        assert_eq!(session.view()["signed_in"],true);assert!(!session.view().to_string().contains("secret"));session.forget().unwrap();assert_eq!(session.view()["signed_in"],false);
    }
}
