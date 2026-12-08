//! Client side of Pi's private inference RPC. The model and link are
//! immutable for the lifetime of a run; the child supplies only completion
//! data. This module does not grant filesystem or network access to Pi.
use std::{io, sync::{Arc,atomic::{AtomicBool,Ordering}}};
use base64::{Engine as _,engine::general_purpose::STANDARD};
use lyra_protocol::client_link::Handle;
use serde_json::{Value,json};
use tokio::{sync::{mpsc,oneshot},task::JoinHandle};
use super::{compute_text,api_stream,api_catalog::{Profile,Protocol},pi_runner::loop_detector::{Text,Signal}};

pub(super) const BASE_URL:&str="http://lyra-inference.invalid/v1";
pub(super) const TOKEN:&str="lyra-client-broker";

fn invalid(message:impl Into<String>)->io::Error{io::Error::other(message.into())}
type Check=Arc<dyn Fn()->io::Result<()>+Send+Sync>;

/// Pi's SDK produces a complete OpenAI request. Only the exact admitted
/// model and streaming mode are accepted. Provider settings are not
/// forwarded: the authenticated Compute resolves them itself.
pub(super) fn completion_body(body:Value,model:&str)->io::Result<Value>{
    let Value::Object(mut fields)=body else{return Err(invalid("Invalid Pi completion body"))};
    if fields.remove("model").as_ref().and_then(Value::as_str)!=Some(model)
        ||fields.remove("stream")!=Some(Value::Bool(true)){
        return Err(invalid("Pi completion model or streaming mode changed"));
    }
    if fields.remove("n").is_some_and(|n|n.as_u64()!=Some(1))
        ||fields.remove("store").is_some_and(|s|s!=Value::Bool(false)){
        return Err(invalid("Pi completion must be single and non-stored"));
    }
    // SDK-generated output limits and reasoning preferences are replaced
    // by the host's effective settings, not trusted as peer overrides.
    for key in ["max_tokens","max_completion_tokens","reasoning_effort","reasoning",
        "chat_template_kwargs","thinking","enable_thinking","thinking_budget",
        "prompt_cache_key","prompt_cache_retention","service_tier"]{
        fields.remove(key);
    }
    let body=Value::Object(fields);
    if !lyra_protocol::client_link::valid_inference_request(&"a".repeat(32),&"b".repeat(32),model,&body){
        return Err(invalid("Unsupported or oversized Pi completion payload"));
    }
    Ok(body)
}

/// Immutable, host-selected transport. A Pi request never chooses a
/// URL, credential, provider, or another reservation.
#[derive(Clone)]
pub(super) enum Target{
    Compute(Handle),
    Api(Profile),
    Webui(Arc<super::webui_session::Reservation>),
}
impl Target{
    pub(super) fn provider(&self,model:&str)->&'static str{
        match self{
            Self::Compute(_) if model.starts_with("rustingstrata::")=>"rustingstrata",
            Self::Compute(_)=>"ollama",
            Self::Api(p) if p.protocol==Protocol::Openai=>"lyra-responses",
            Self::Api(_)|Self::Webui(_)=>"lyra-compatible",
        }
    }
    fn responses(&self)->bool{matches!(self,Self::Api(p) if p.protocol==Protocol::Openai)}
    fn close(&self){
        if let Self::Compute(handle)=self{handle.close();}
    }
}

fn compatible_body(profile:&Profile,model:&str,mut body:Value)->io::Result<Value>{
    if profile.protocol!=Protocol::Compatible{return Err(invalid("Expected a Chat Completions profile"))}
    body["model"]=json!(model);
    body["stream"]=json!(true);
    // Keep tool calls sequential even when an SDK or provider offers
    // parallel execution. All mutations require independent reservations.
    if body.get("tools").is_some(){body["parallel_tool_calls"]=json!(false);}
    profile.apply_request_settings(model,body)
}

// Responses is a different wire protocol, not Chat Completions with a
// different URL. Allow only stateless text/function-tool turns; no hosted
// tools, conversation IDs, previous responses, or background execution.
pub(super) fn responses_body(body:Value,model:&str,work:bool,context_tokens:u32)->io::Result<Value>{
    let mut fields=body.as_object().cloned().ok_or_else(||invalid("Invalid Responses body"))?;
    if fields.get("model").and_then(Value::as_str)!=Some(model)||fields.get("stream")!=Some(&Value::Bool(true))
        ||fields.get("store").is_some_and(|v|v!=&Value::Bool(false)){
        return Err(invalid("Responses model, streaming or storage setting changed"))
    }
    for key in ["prompt_cache_key","prompt_cache_retention","prompt_cache_options","service_tier"]{fields.remove(key);}
    if fields.keys().any(|k|!matches!(k.as_str(),"model"|"stream"|"store"|"input"|"instructions"|"tools"|"tool_choice"|"parallel_tool_calls"|"reasoning"|"include"|"max_output_tokens"|"temperature"|"top_p")){
        return Err(invalid("Unsupported Responses request field"))
    }
    let input=fields.get("input").and_then(Value::as_array).filter(|v|!v.is_empty()&&v.len()<=1024)
        .ok_or_else(||invalid("Expected bounded Responses input items"))?;
    for item in input{
        match item["type"].as_str(){
            None|Some("message") if matches!(item["role"].as_str(),Some("user"|"assistant"|"system"|"developer"))=>{
                if !item.as_object().is_some_and(|m|m.keys().all(|k|matches!(k.as_str(),"type"|"role"|"content"|"id"|"status"))){
                    return Err(invalid("Unsupported Responses message field"))
                }
                match &item["content"]{
                    Value::String(_)=>{},
                    Value::Array(parts)=>{
                        for part in parts{
                            let valid=match part["type"].as_str(){
                                Some("input_text"|"output_text")=>part["text"].is_string()
                                    &&part.as_object().is_some_and(|m|m.keys().all(|k|matches!(k.as_str(),"type"|"text"|"annotations"))&&m.get("annotations").is_none_or(|a|a.as_array().is_some_and(Vec::is_empty))),
                                Some("refusal")=>part["refusal"].is_string()
                                    &&part.as_object().is_some_and(|m|m.keys().all(|k|matches!(k.as_str(),"type"|"refusal"))),
                                Some("input_image")=>part["image_url"].as_str().is_some_and(lyra_protocol::client_link::valid_inline_image)
                                    &&part.as_object().is_some_and(|m|m.keys().all(|k|matches!(k.as_str(),"type"|"image_url"|"detail"))),
                                _=>false,
                            };
                            if !valid{return Err(invalid("Only text and inline images are permitted in Responses"))}
                        }
                    },
                    _=>return Err(invalid("Invalid Responses message content")),
                }
            },
            Some("reasoning") if item["encrypted_content"].is_string()=>{},
            Some("function_call") if work&&item["name"].is_string()&&item["call_id"].is_string()&&item["arguments"].is_string()=>{},
            Some("function_call_output") if work&&item["call_id"].is_string()&&item["output"].is_string()=>{},
            _=>return Err(invalid("Unsupported Responses input item")),
        }
    }
    if let Some(tools)=fields.get("tools"){
        let tools=tools.as_array().filter(|v|v.len()<=64).ok_or_else(||invalid("Invalid Responses tools"))?;
        if (!work&&!tools.is_empty())||tools.iter().any(|t|t["type"]!="function"||!t["name"].is_string()||!t["parameters"].is_object()){
            return Err(invalid("Only guarded local function tools are allowed"))
        }
    }
    if let Some(choice)=fields.get("tool_choice"){
        if !matches!(choice.as_str(),Some("auto"|"none")){return Err(invalid("Unsupported Responses tool choice"))}
    }
    if let Some(reasoning)=fields.get("reasoning"){
        if !reasoning.as_object().is_some_and(|r|r.keys().all(|k|matches!(k.as_str(),"effort"|"summary"))){
            return Err(invalid("Unsupported Responses reasoning options"))
        }
    }
    if let Some(limit)=fields.get("max_output_tokens"){
        if !limit.as_u64().is_some_and(|n|n>=16&&n<=u64::from(context_tokens)){
            return Err(invalid("Invalid Responses output limit"))
        }
    }
    fields.insert("store".into(),json!(false));
    fields.insert("include".into(),json!(["reasoning.encrypted_content"]));
    if work&&fields.get("tools").and_then(Value::as_array).is_some_and(|t|!t.is_empty()){
        fields.insert("parallel_tool_calls".into(),json!(false));
    }else{
        fields.remove("tools");fields.remove("tool_choice");fields.remove("parallel_tool_calls");
    }
    let body=Value::Object(fields);
    if serde_json::to_vec(&body)?.len()>8*1024*1024{return Err(invalid("Responses request exceeds 8 MiB"))}
    Ok(body)
}
fn relay_api(profile:Profile,model:&str,body:Value,check:&dyn Fn()->io::Result<()>,stop:&AtomicBool,
    consume:impl FnOnce(&mut dyn io::Read)->io::Result<()>)->io::Result<()>{
    check()?;
    let (path,body)=match profile.protocol{
        Protocol::Compatible=>("chat/completions",compatible_body(&profile,model,body)?),
        Protocol::Openai=>{
            if profile.base_url!=super::api_catalog::OPENAI_BASE{return Err(invalid("Responses requires the official OpenAI endpoint"))}
            ("responses",body)
        },
    };
    let mut reader=api_stream::open_sse_retry(&format!("{}/{path}",profile.base_url),&profile.api_key,body,stop,check).map_err(|error|{api_stream::observe_rate_limit(&profile.node_id(),&error);error})?;
    check()?;
    consume(&mut reader)?;
    check()
}
// An idle timeout is not a total generation duration. The first local
// token has its own cold-load/prefill budget; subsequent tokens get 30+90s.
const WARN:std::time::Duration=std::time::Duration::from_secs(30);
const IDLE:std::time::Duration=std::time::Duration::from_secs(120);
const COMPUTE_FIRST:std::time::Duration=std::time::Duration::from_secs(300);
#[derive(Debug)]
pub(super) struct IdleTimeout;
impl std::fmt::Display for IdleTimeout{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str("Inference stalled: no model progress within the idle budget")}
}
impl std::error::Error for IdleTimeout{}
pub(super) fn idle_timeout(error:&io::Error)->bool{
    error.get_ref().is_some_and(|e|e.is::<IdleTimeout>())
}
#[derive(Debug)]
pub(super) struct SettledIdle;
impl std::fmt::Display for SettledIdle{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str("Inference stalled; worker stopped without mutating files or invoking external tools")}
}
impl std::error::Error for SettledIdle{}
pub(super) fn settled_idle(error:&io::Error)->bool{
    error.get_ref().is_some_and(|e|e.is::<SettledIdle>())
}
// Keep a last-resort raw transport budget in addition to the idle/loop
// detector. Wire bytes include JSON/SSE framing, not just generated text.
const WIRE_LIMIT_ERROR:&str="Pi inference stream exceeds 8 MiB";
pub(super) fn wire_limit_reached(error:&io::Error)->bool{error.to_string()==WIRE_LIMIT_ERROR}
#[derive(Debug)]
pub(super) struct SettledWireLimit;
impl std::fmt::Display for SettledWireLimit{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str("Inference stopped at the 8 MiB raw SSE safety limit; worker cleanup confirmed, no file mutations or external tools attempted")}
}
impl std::error::Error for SettledWireLimit{}
pub(super) fn settled_wire_limit(error:&io::Error)->bool{error.get_ref().is_some_and(|e|e.is::<SettledWireLimit>())}
#[derive(Debug)]
struct RawLoopStopped;
impl std::fmt::Display for RawLoopStopped{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str("Lyra stopped repeated reasoning or text in the provider stream (5+3)")}
}
impl std::error::Error for RawLoopStopped{}
pub(super) fn raw_loop_stopped(error:&io::Error)->bool{error.get_ref().is_some_and(|e|e.is::<RawLoopStopped>())}
fn nonempty(v:&Value)->bool{v.as_str().is_some_and(|s|!s.is_empty())}
// Inspect actual incremental provider events, not transport bytes, comments,
// usage-only frames, empty deltas or repeated snapshots. Pi still validates
// and consumes the untouched original stream independently.
fn model_progress(v:&Value)->bool{
    match v["type"].as_str(){
        Some("response.output_text.delta"|"response.refusal.delta"|"response.reasoning_summary_text.delta"|"response.reasoning_text.delta"|"response.function_call_arguments.delta")=>return nonempty(&v["delta"]),
        _=>{},
    }
    v["choices"].as_array().is_some_and(|choices|choices.iter().any(|c|{
        let d=&c["delta"];
        ["content","reasoning_content","reasoning","refusal"].iter().any(|key|nonempty(&d[*key]))||
        d["tool_calls"].as_array().is_some_and(|calls|calls.iter().any(|call|nonempty(&call["function"]["arguments"])))
    }))
}
// Diagnostic data is restricted to provider-reported numeric fields. Never
// retain raw frames, messages, credentials, arguments or provider error text.
fn observed_usage(value:&Value,usage:&mut serde_json::Map<String,Value>){
    let u=if value["response"]["usage"].is_object(){&value["response"]["usage"]}else{&value["usage"]};
    for (name,alias) in [("prompt_tokens","input_tokens"),("completion_tokens","output_tokens"),("total_tokens","total_tokens")]{
        if let Some(n)=u[name].as_u64().or_else(||u[alias].as_u64()){usage.insert(name.into(),json!(n));}
    }
    if let Some(n)=u["prompt_tokens_details"]["cached_tokens"].as_u64()
        .or_else(||u["input_tokens_details"]["cached_tokens"].as_u64()).or_else(||u["prompt_cache_hit_tokens"].as_u64()){
        usage.insert("cached_tokens".into(),json!(n));
    }
    if let Some(n)=u["prompt_cache_miss_tokens"].as_u64(){usage.insert("cache_miss_tokens".into(),json!(n));}
    if let Some(n)=u["completion_tokens_details"]["reasoning_tokens"].as_u64()
        .or_else(||u["output_tokens_details"]["reasoning_tokens"].as_u64()).or_else(||u["reasoning_tokens"].as_u64()){
        usage.insert("reasoning_tokens".into(),json!(n));
    }
}
#[derive(Default)]
struct SseProgress{line:Vec<u8>,event:Vec<u8>,discard:bool,capture_files:bool,file_rows:Vec<Value>,
    started:Option<tokio::time::Instant>,first_model_ms:Option<u64>,last_model_ms:Option<u64>,model_events:u64,wire_revision:u64,
    wire_bytes:u64,usage:serde_json::Map<String,Value>,detect_loops:bool,reasoning_loop:Text,text_loop:Text,loop_stopped:bool,
}
impl SseProgress{
    fn elapsed_ms(&self)->u64{self.started.map(|s|s.elapsed().as_millis() as u64).unwrap_or_default()}
    // Observe file-tool arguments directly in real provider SSE frames.
    // Unknown tools, MCP and shell arguments never enter the preview channel.
    fn file_delta(&mut self,index:u64,name:Option<&str>,id:Option<&str>,delta:Option<&str>){
        if index>=128{return}
        // Empty names in continuation frames do not change tool identity.
        let name=name.filter(|n|!n.is_empty());
        let existing=self.file_rows.iter().position(|row|row["wire_index"].as_u64()==Some(index));
        if name.is_some_and(|name|!matches!(name,"write"|"edit")){
            if let Some(i)=existing{self.file_rows.remove(i);self.wire_revision=self.wire_revision.saturating_add(1);}
            return
        }
        let i=if let Some(i)=existing{
            if name.is_some_and(|name|self.file_rows[i]["name"].as_str()!=Some(name)){
                self.file_rows.remove(i);self.wire_revision=self.wire_revision.saturating_add(1);return
            }
            i
        }else{
            let Some(name)=name.filter(|name|matches!(*name,"write"|"edit"))else{return};
            if self.file_rows.len()>=16{return}
            self.file_rows.push(json!({"wire_index":index,"kind":"tool","name":name,"phase":"generating","status":"pending","target":"","argument_bytes":0,"preview":"","preview_truncated":false}));
            self.wire_revision=self.wire_revision.saturating_add(1);
            self.file_rows.len()-1
        };
        let elapsed=self.elapsed_ms();
        let first_model=self.first_model_ms;
        let row=&mut self.file_rows[i];
        if let Some(id)=id.filter(|id|!id.is_empty()&&id.len()<=256){row["call_id"]=json!(id);}
        let Some(delta)=delta.filter(|delta|!delta.is_empty())else{return};
        let count=row["argument_bytes"].as_u64().unwrap_or_default().saturating_add(delta.len() as u64);
        row["argument_bytes"]=json!(count);
        let fragments=row["wire_stream"]["fragments"].as_u64().unwrap_or_default();
        if fragments==0{
            row["wire_stream"]=json!({"first_model_ms":first_model,"first_argument_ms":elapsed,
                "first_fragment_bytes":delta.len(),"fragments":0,"argument_bytes":0,"last_argument_ms":elapsed});
        }
        row["wire_stream"]["fragments"]=json!(fragments.saturating_add(1));
        row["wire_stream"]["argument_bytes"]=json!(count);
        row["wire_stream"]["last_argument_ms"]=json!(elapsed);
        self.wire_revision=self.wire_revision.saturating_add(1);
        if row["preview_truncated"]==true{return}
        const LIMIT:usize=64*1024;
        let end=if let Value::String(preview)=&mut row["preview"]{
            let end=delta.floor_char_boundary(delta.len().min(LIMIT.saturating_sub(preview.len())));
            preview.push_str(&delta[..end]);end
        }else{0};
        row["preview_truncated"]=json!(end<delta.len());
    }
    fn capture(&mut self,value:&Value){
        if !self.capture_files{return}
        for choice in value["choices"].as_array().into_iter().flatten(){
            for (position,call) in choice["delta"]["tool_calls"].as_array().into_iter().flatten().enumerate(){
                let index=call["index"].as_u64().unwrap_or(position as u64);
                self.file_delta(index,call["function"]["name"].as_str(),call["id"].as_str(),call["function"]["arguments"].as_str());
            }
        }
        match value["type"].as_str(){
            Some("response.output_item.added") if value["item"]["type"]=="function_call"=>{
                if let Some(index)=value["output_index"].as_u64(){
                    self.file_delta(index,value["item"]["name"].as_str(),value["item"]["call_id"].as_str(),value["item"]["arguments"].as_str());
                }
            }
            Some("response.function_call_arguments.delta")=>{
                if let Some(index)=value["output_index"].as_u64(){self.file_delta(index,None,None,value["delta"].as_str());}
            }
            _=>{}
        }
    }
    fn observe_text_loops(&mut self,value:&Value){
        if !self.detect_loops||self.loop_stopped{return}
        let mut stopped=false;
        let mut observe=|detector:&mut Text,delta:Option<&str>|{
            if let Some(delta)=delta.filter(|s|!s.is_empty()){
                if detector.observe(delta)==Signal::Stop{stopped=true;}
            }
        };
        // One admitted completion, not a combination of multiple choices.
        if let Some(choice)=value["choices"].as_array().and_then(|v|v.first()){
            let d=&choice["delta"];
            let reasoning=d["reasoning_content"].as_str().filter(|s|!s.is_empty()).or_else(||d["reasoning"].as_str());
            observe(&mut self.reasoning_loop,reasoning);
            observe(&mut self.text_loop,d["content"].as_str());
        }
        match value["type"].as_str(){
            Some("response.reasoning_text.delta"|"response.reasoning_summary_text.delta")=>observe(&mut self.reasoning_loop,value["delta"].as_str()),
            Some("response.output_text.delta")=>observe(&mut self.text_loop,value["delta"].as_str()),
            _=>{},
        }
        self.loop_stopped|=stopped;
    }
    fn loop_warned(&self)->bool{self.reasoning_loop.warned()||self.text_loop.warned()}
    fn feed(&mut self,bytes:&[u8])->bool{
        self.wire_bytes=self.wire_bytes.saturating_add(bytes.len() as u64);
        let mut progress=false;
        for &byte in bytes{
            if byte!=b'\n'{
                if self.line.len()<1024*1024{self.line.push(byte)}else{self.discard=true}
                continue
            }
            let line=self.line.strip_suffix(b"\r").unwrap_or(&self.line);
            if line.is_empty(){
                if !self.discard{
                    let data=self.event.strip_suffix(b"\n").unwrap_or(&self.event);
                    // DONE only closes the stream; it cannot keep it alive.
                    if let Ok(value)=serde_json::from_slice::<Value>(data){
                        if model_progress(&value){
                            let elapsed=self.elapsed_ms();
                            self.first_model_ms.get_or_insert(elapsed);
                            self.last_model_ms=Some(elapsed);
                            self.model_events=self.model_events.saturating_add(1);
                            progress=true;
                        }
                        observed_usage(&value,&mut self.usage);
                        self.capture(&value);
                        self.observe_text_loops(&value);
                    }
                }
                self.event.clear();self.discard=false;
            }else if let Some(data)=line.strip_prefix(b"data:"){
                let data=data.strip_prefix(b" ").unwrap_or(data);
                if self.event.len().saturating_add(data.len()+1)<=1024*1024{self.event.extend_from_slice(data);self.event.push(b'\n');}else{self.discard=true;}
            }
            self.line.clear();
        }
        progress
    }
}
struct Watchdog{
    last:tokio::time::Instant,first_budget:std::time::Duration,seen:bool,warned:bool,sse:SseProgress,
}
impl Watchdog{
    fn new(compute:bool)->Self{
        let now=tokio::time::Instant::now();
        Self{last:now,first_budget:if compute{COMPUTE_FIRST}else{IDLE},seen:false,warned:false,
            sse:SseProgress{started:Some(now),..Default::default()}}
    }
    fn budget(&self)->std::time::Duration{if self.seen{IDLE}else{self.first_budget}}
    fn timing(&self)->super::api_stream::WatchdogTiming{
        let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let remaining=(self.last+self.budget()).saturating_duration_since(tokio::time::Instant::now());
        super::api_stream::WatchdogTiming{deadline_ms:(now+remaining).as_millis() as u64,budget_seconds:self.budget().as_secs()}
    }
    async fn wait<T>(&mut self,future:impl std::future::Future<Output=T>,phase:&mut impl FnMut(Option<&'static str>,super::api_stream::WatchdogTiming,&[Value]))->io::Result<T>{
        tokio::pin!(future);
        if tokio::time::Instant::now()>=self.last+self.budget(){return Err(io::Error::other(IdleTimeout))}
        if !self.warned{
            if tokio::time::Instant::now()<self.last+WARN{
                if let Ok(value)=tokio::time::timeout_at(self.last+WARN,&mut future).await{return Ok(value)}
            }
            self.warned=true;
            phase(Some(if self.seen{"inference_idle_warning"}else{"inference_first_token_warning"}),self.timing(),&self.sse.file_rows);
        }
        if tokio::time::Instant::now()>=self.last+self.budget(){return Err(io::Error::other(IdleTimeout))}
        tokio::time::timeout_at(self.last+self.budget(),future).await.map_err(|_|io::Error::other(IdleTimeout))
    }
    fn observe(&mut self,value:&Value,phase:&mut impl FnMut(Option<&'static str>,super::api_stream::WatchdogTiming,&[Value])){
        let Some(chunk)=value["chunk"].as_str() else{return};
        let Ok(bytes)=STANDARD.decode(chunk) else{return};
        let revision=self.sse.wire_revision;
        let loop_warned=self.sse.loop_warned();
        if self.sse.feed(&bytes){
            let changed=!self.seen||self.warned;
            self.last=tokio::time::Instant::now();self.seen=true;self.warned=false;
            let warned=self.sse.loop_warned();
            let phase_name=if warned{Some("loop_warning")}else if changed||loop_warned{Some("generating")}else{None};
            phase(phase_name,self.timing(),&self.sse.file_rows);
        }else if revision!=self.sse.wire_revision{
            // A name-only event is useful for display but not model progress.
            phase(None,self.timing(),&self.sse.file_rows);
        }
    }
}
struct Active{
    id:u64,stop:Arc<AtomicBool>,chunks:mpsc::Receiver<Value>,worker:JoinHandle<io::Result<()>>,watchdog:Watchdog,request_summary:Value,
}
pub(super) struct Broker{
    target:Target,project:String,model:String,context_tokens:u32,work:bool,thinking:Option<String>,check:Check,last_id:u64,active:Option<Active>,failed:bool,last_diagnostic:Option<Value>,
}
impl Broker{
    pub(super) fn new(target:Target,project:String,model:String,context_tokens:u32,work:bool,thinking:Option<String>,check:Check)->Self{
        Self{target,project,model,context_tokens,work,thinking,check,last_id:0,active:None,failed:false,last_diagnostic:None}
    }

    /// Same private stdio record format as the existing Pi preload. The
    /// caller must route only lyra_inference_request events here.
    #[cfg(test)]
    pub(super) async fn handle(&mut self,event:&Value)->io::Result<Value>{self.handle_with_progress(event,|_,_,_|{}).await}
    pub(super) async fn handle_with_progress(&mut self,event:&Value,mut phase:impl FnMut(Option<&'static str>,super::api_stream::WatchdogTiming,&[Value]))->io::Result<Value>{
        if event["type"]!="lyra_inference_request"{return Err(invalid("Invalid Pi inference record"))}
        let id=event["id"].as_u64().filter(|id|*id>self.last_id)
            .ok_or_else(||invalid("Pi inference IDs must increase"))?;
        self.last_id=id;
        let result=match event["operation"].as_str(){
            Some("start")=>self.start(id,event["body"].clone(),&mut phase).await,
            Some("pull")=>self.pull(event["request"].as_u64(),&mut phase).await,
            Some("cancel")=>self.cancel(event["request"].as_u64()).await,
            _=>Err(invalid("Unknown Pi inference operation")),
        };
        if result.is_err(){self.failed=true;}
        if result.as_ref().is_err_and(|e|idle_timeout(e)||raw_loop_stopped(e)||api_stream::api_failure(e)){return result}
        Ok(match result{
            Ok(result)=>json!({"type":"lyra_inference_reply","id":id,"ok":true,"result":result}),
            Err(error)=>json!({"type":"lyra_inference_reply","id":id,"ok":false,"error":error.to_string()}),
        })
    }

    // Also cover a stalled Pi between pull RPCs while a provider stream
    // remains open. Tool execution occurs outside this wait.
    pub(super) async fn wait_event<T>(&mut self,future:impl std::future::Future<Output=T>,mut phase:impl FnMut(Option<&'static str>,super::api_stream::WatchdogTiming,&[Value]))->io::Result<T>{
        if let Some(active)=self.active.as_mut(){active.watchdog.wait(future,&mut phase).await}else{Ok(future.await)}
    }
    async fn start(&mut self,id:u64,body:Value,phase:&mut impl FnMut(Option<&'static str>,super::api_stream::WatchdogTiming,&[Value]))->io::Result<Value>{
        if self.failed{return Err(invalid("Previous inference failed; do not retry automatically"))}
        if self.active.is_some(){return Err(invalid("Finish or cancel the previous Pi completion"))}
        (self.check)()?;
        let responses=self.target.responses();
        let mut body=if responses{responses_body(body,&self.model,self.work,self.context_tokens)?}else{completion_body(body,&self.model)?};
        if !self.work&&!responses{
            if body["messages"].as_array().is_some_and(|messages|messages.iter().any(|m|matches!(m["role"].as_str(),Some("tool"|"function"))||m.get("tool_calls").is_some_and(|calls|!calls.is_null()&&!calls.as_array().is_some_and(Vec::is_empty))||!m["function_call"].is_null())){
                return Err(invalid("Text-only Pi cannot submit tool history"))
            }
            if body.get("tools").is_some_and(|tools|!tools.as_array().is_some_and(Vec::is_empty)){
                return Err(invalid("Text-only Pi cannot advertise function tools"))
            }
            if let Some(fields)=body.as_object_mut(){fields.remove("tools");fields.remove("tool_choice");fields.remove("parallel_tool_calls");}
        }
        // RustingStrata supports usage trailers; do not force this option
        // on arbitrary compatible API providers that may reject it.
        if self.work&&self.target.provider(&self.model)=="rustingstrata"{
            body["stream_options"]=json!({"include_usage":true});
        }
        let request_summary=json!({
            "message_count":body["messages"].as_array().or_else(||body["input"].as_array()).map(Vec::len),
            "advertised_tools":body["tools"].as_array().map(Vec::len),
            "context_limit":self.context_tokens,
        });
        let target=self.target.clone();let project=self.project.clone();let model=self.model.clone();
        let check=self.check.clone();let context_tokens=self.context_tokens;let work=self.work;let thinking=self.thinking.clone();
        let stop=Arc::new(AtomicBool::new(false));let cancelled=stop.clone();
        let (tx,chunks)=mpsc::channel(4);
        let (accepted,ready)=oneshot::channel();
        let worker=tokio::task::spawn_blocking(move||{
            let consume=|reader:&mut dyn io::Read|{
                // Acceptance is not an engine HTTP response: any later
                // provider failure is returned as a stream error to Pi.
                if accepted.send(()).is_err(){return Ok(())}
                let mut bytes=[0u8;16*1024];let mut total=0usize;
                loop{
                    if cancelled.load(Ordering::Acquire){return Ok(())}
                    check()?;
                    let n=match reader.read(&mut bytes){
                        Ok(n)=>n,
                        Err(error) if cancelled.load(Ordering::Acquire)
                            &&error.to_string()=="Generation stopped locally"=>return Ok(()),
                        Err(error)=>return Err(error),
                    };
                    if n==0{return Ok(())}
                    total=total.saturating_add(n);
                    if total>8*1024*1024{return Err(invalid(WIRE_LIMIT_ERROR))}
                    check()?;
                    if tx.blocking_send(json!({"chunk":STANDARD.encode(&bytes[..n])})).is_err(){
                        return Ok(());
                    }
                }
            };
            let recovery=|status:&str|{let _=tx.blocking_send(json!({"performance_recovery":status}));};
            let result=match target{
                Target::Compute(handle)=>compute_text::inference_stream(handle,&project,&model,context_tokens,work,thinking,body,&*check,&cancelled,&recovery,consume),
                Target::Api(profile)=>relay_api(profile,&model,body,&*check,&cancelled,consume),
                Target::Webui(reservation)=>reservation.relay_pi(&model,body,work,&*check,&cancelled,consume),
            };
            // The raw reader only returns after the remote terminal cleanup
            // receipt. Do not let Pi start a new round before then.
            let terminal=match &result{
                Ok(())=>json!({"done":true}),
                Err(error)=>json!({"error":error.to_string()}),
            };
            let _=tx.blocking_send(terminal);
            result
        });
        let mut watchdog=Watchdog::new(matches!(&self.target,Target::Compute(_)));
        watchdog.sse.capture_files=self.work;
        watchdog.sse.detect_loops=self.work;
        phase(Some("awaiting_first_token"),watchdog.timing(),&[]);
        self.active=Some(Active{id,stop,chunks,worker,watchdog,request_summary});
        if self.active.as_mut().expect("active inference").watchdog.wait(ready,phase).await?.is_err(){
            self.join_active(false).await?;
            return Err(invalid("Selected inference transport did not accept Pi completion"));
        }
        Ok(json!({"status":200,"content_type":"text/event-stream"}))
    }

    async fn pull(&mut self,id:Option<u64>,phase:&mut impl FnMut(Option<&'static str>,super::api_stream::WatchdogTiming,&[Value]))->io::Result<Value>{
        let active=self.active.as_mut().filter(|a|Some(a.id)==id)
            .ok_or_else(||invalid("Pi completion identity mismatch"))?;
        loop{
            let value=active.watchdog.wait(active.chunks.recv(),phase).await?;
            if let Some(value)=value{
                // Trusted Compute control frames are UI-only. They never
                // enter Pi's provider stream or reset its inactivity budget.
                if let Some(status)=value["performance_recovery"].as_str(){
                    let name=match status{
                        "recovering"=>"model_recovering","reloaded"=>"model_reloaded",
                        "failed"=>"model_recovery_failed","skipped"=>"model_recovery_skipped",
                        _=>continue,
                    };
                    phase(Some(name),active.watchdog.timing(),&active.watchdog.sse.file_rows);
                    continue;
                }
                active.watchdog.observe(&value,phase);
                if active.watchdog.sse.loop_stopped{return Err(io::Error::other(RawLoopStopped))}
                if value["done"]==true||value["error"].is_string(){
                    self.join_active(false).await?;
                }
                return Ok(value);
            }
            self.join_active(false).await?;
            return Err(invalid("Pi inference ended without a terminal receipt"));
        }
    }

    async fn cancel(&mut self,id:Option<u64>)->io::Result<Value>{
        if self.active.is_none(){return Ok(json!({"done":true}))}
        if self.active.as_ref().is_none_or(|a|Some(a.id)!=id){
            return Err(invalid("Pi completion identity mismatch"));
        }
        self.drain().await?;
        Ok(json!({"done":true}))
    }

    pub(super) fn has_active_inference(&self)->bool{self.active.is_some()}
    pub(super) fn take_diagnostic(&mut self)->Option<Value>{self.last_diagnostic.take()}
    pub(super) async fn drain(&mut self)->io::Result<()>{
        self.join_active(true).await
    }
    async fn join_active(&mut self,stop:bool)->io::Result<()>{
        if let Some(active)=self.active.as_mut(){
            if stop{active.stop.store(true,Ordering::Release);}
            active.chunks.close();
            // Keep the join handle in self until completion. If a select!
            // cancels this await, the runner can still drain it, and Drop
            // still fails closed on the original connection.
            let result=(&mut active.worker).await;
            if self.work{
                let s=&active.watchdog.sse;
                self.last_diagnostic=Some(json!({
                    "provider":self.target.provider(&self.model),
                    "request":active.request_summary,
                    "transport_ms":s.elapsed_ms(),
                    "first_model_ms":s.first_model_ms,"last_model_ms":s.last_model_ms,
                    "model_events":s.model_events,"wire_bytes":s.wire_bytes,
                    "usage":s.usage,"stopped":stop,
                    "transport_ok":matches!(&result,Ok(Ok(()))),
                }));
                let file_stats=s.file_rows.iter().filter_map(|row|row.get("wire_stream").cloned()).collect::<Vec<_>>();
                lyra_protocol::client_connection::connection_log(&format!("client: work stream request={} stop={} wire_bytes={} model_events={} first_model_ms={:?} last_model_ms={:?} file_streams={}",
                    active.id,stop,s.wire_bytes,s.model_events,s.first_model_ms,s.last_model_ms,json!(file_stats)));
            }
            self.active.take();
            result.map_err(|_|invalid("Pi inference worker failed"))??;
        }
        Ok(())
    }
}
impl Drop for Broker{
    fn drop(&mut self){
        if let Some(active)=self.active.take(){
            active.stop.store(true,Ordering::Release);
            drop(active.chunks);
            // Unexpected process loss is not a successful cancellation.
            // Close the original epoch rather than orphaning its stream.
            self.target.close();
        }
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn diagnostic_usage_is_numeric_and_preserves_cache_zero(){
        let mut usage=serde_json::Map::new();
        observed_usage(&json!({"usage":{"prompt_tokens":12,"completion_tokens":3,"prompt_tokens_details":{"cached_tokens":0},"completion_tokens_details":{"reasoning_tokens":2},"secret":"never export"}}),&mut usage);
        assert_eq!(json!(usage),json!({"prompt_tokens":12,"completion_tokens":3,"cached_tokens":0,"reasoning_tokens":2}));
        observed_usage(&json!({"choices":[]}),&mut usage);
        assert_eq!(usage["cached_tokens"],0);
        let mut other=serde_json::Map::new();
        observed_usage(&json!({"response":{"usage":{"input_tokens":20,"output_tokens":5,"input_tokens_details":{"cached_tokens":10}}}}),&mut other);
        assert_eq!(json!(other),json!({"prompt_tokens":20,"completion_tokens":5,"cached_tokens":10}));
    }
    #[test]
    fn semantic_progress_ignores_heartbeats_empty_deltas_and_terminal_trailers(){
        let mut s=SseProgress::default();
        for bytes in [
            b": heartbeat\r\n\r\n".as_slice(),
            b"data: {\"choices\":[],\"usage\":{\"completion_tokens\":9}}\n\n",
            b"data: {\"choices\":[{\"delta\":{\"content\":\"\",\"role\":\"assistant\"}}]}\n\n",
            b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            b"data: [DONE]\n\n",
            b"data: {\"type\":\"response.in_progress\",\"response\":{\"id\":\"a\"}}\n\n",
        ]{assert!(!s.feed(bytes));}
        assert!(!s.feed(b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\""));
        assert!(s.feed(b"think\"}}]}\r\n\r\n"));
        assert!(s.feed(b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"function\":{\"arguments\":\"abc\"}}]}}]}\n\n"));
        assert!(s.feed(b"data: {\"type\":\"response.function_call_arguments.delta\",\"delta\":\"x\"}\n\n"));
        assert!(s.feed(b"data: {\"choices\":[{\"delta\":{\"content\":\" \"}}]}\n\n"));
    }
    #[test]
    fn raw_reasoning_repetition_warns_and_stops_even_without_pi_message_updates(){
        let mut s=SseProgress{detect_loops:true,..Default::default()};
        let phrase="We must inspect the current file before deciding how to change the implementation. ";
        let frame=|repeats|format!("data: {}\n\n",json!({"choices":[{"delta":{"reasoning_content":phrase.repeat(repeats)}}]}));
        s.feed(frame(5).as_bytes());
        assert!(s.loop_warned());
        assert!(!s.loop_stopped);
        s.feed(frame(3).as_bytes());
        assert!(s.loop_stopped);
        assert!(s.wire_bytes>0);
    }
    #[test]
    fn wire_file_arguments_are_incremental_and_external_arguments_are_excluded(){
        let mut s=SseProgress{capture_files:true,..Default::default()};
        let first=json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"file","function":{"name":"write","arguments":"{\"path\":\"a.rs\",\"content\":\"abc"}}]}}]});
        let event=format!("data: {first}\n\n");
        let split=event.len()/2;
        assert!(!s.feed(&event.as_bytes()[..split]));
        assert!(s.feed(&event.as_bytes()[split..]));
        assert_eq!(s.file_rows[0]["preview"],"{\"path\":\"a.rs\",\"content\":\"abc");
        let next=json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"def"}}]}}]});
        s.feed(format!("data: {next}\n\n").as_bytes());
        assert!(s.file_rows[0]["preview"].as_str().unwrap().ends_with("abcdef"));
        let external=json!({"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"name":"call_mcp_tool","arguments":"secret"}}]}}]});
        s.feed(format!("data: {external}\n\n").as_bytes());
        assert_eq!(s.file_rows.len(),1);assert!(!s.file_rows[0].to_string().contains("secret"));
        s.file_delta(0,None,None,Some(&"x".repeat(70*1024)));
        assert_eq!(s.file_rows[0]["preview_truncated"],true);
        assert!(s.file_rows[0]["preview"].as_str().unwrap().len()<=64*1024);
    }
    #[test]
    fn file_stream_survives_empty_names_and_counts_beyond_preview_budget(){
        let mut s=SseProgress{capture_files:true,..Default::default()};
        s.file_delta(0,Some("write"),Some("id"),Some("abc"));
        s.file_delta(0,Some(""),None,Some("def"));
        s.file_delta(0,None,None,Some(&"x".repeat(70*1024)));
        s.file_delta(0,None,None,Some("tail"));
        let row=&s.file_rows[0];
        assert_eq!(row["wire_stream"]["fragments"],4);
        assert_eq!(row["wire_stream"]["argument_bytes"],70*1024+10);
        assert_eq!(row["wire_stream"]["first_fragment_bytes"],3);
        assert!(row["preview"].as_str().unwrap().starts_with("abcdef"));
        assert_eq!(row["preview_truncated"],true);
        s.file_delta(0,Some("call_mcp_tool"),None,Some("secret"));
        assert!(s.file_rows.is_empty());
    }
    #[tokio::test]
    async fn name_only_event_publishes_preview_without_resetting_idle_timer(){
        let mut w=Watchdog::new(true);w.sse.capture_files=true;
        let last=w.last;
        let frame=json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"write","arguments":""}}]}}]});
        let chunk=json!({"chunk":STANDARD.encode(format!("data: {frame}\n\n"))});
        let mut published=false;
        w.observe(&chunk,&mut |phase,_,rows|{assert_eq!(phase,None);assert_eq!(rows.len(),1);published=true;});
        assert!(published);assert!(!w.seen);assert_eq!(w.last,last);
    }
    #[tokio::test]
    async fn watchdog_warns_resets_and_expires_without_a_total_deadline(){
        let mut w=Watchdog::new(true);
        assert_eq!(w.budget(),COMPUTE_FIRST);
        assert_eq!(w.timing().budget_seconds,300);
        let mut phases=vec![];
        w.last=tokio::time::Instant::now()-WARN;
        w.wait(std::future::ready(()),&mut |p,_,_|{if let Some(p)=p{phases.push(p)}}).await.unwrap();
        assert_eq!(phases,vec!["inference_first_token_warning"]);
        let chunk=json!({"chunk":STANDARD.encode(b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n")});
        w.observe(&chunk,&mut |p,_,_|{if let Some(p)=p{phases.push(p)}});
        assert_eq!(w.budget(),IDLE);
        assert_eq!(w.timing().budget_seconds,120);
        assert_eq!(phases.last(),Some(&"generating"));
        // Simulate multiple 60-second intervals: total > old 300 seconds.
        for _ in 0..10{
            w.last=tokio::time::Instant::now()-std::time::Duration::from_secs(60);
            w.wait(std::future::ready(()),&mut |p,_,_|{if let Some(p)=p{phases.push(p)}}).await.unwrap();
            assert_eq!(phases.last(),Some(&"inference_idle_warning"));
            let before=w.last;
            w.observe(&json!({"chunk":STANDARD.encode(b": heartbeat\n\n")}),&mut |p,_,_|{if let Some(p)=p{phases.push(p)}});
            assert_eq!(w.last,before);
            w.observe(&chunk,&mut |p,_,_|{if let Some(p)=p{phases.push(p)}});
            assert_eq!(phases.last(),Some(&"generating"));
            assert!(!w.warned);
        }
        w.last=tokio::time::Instant::now()-IDLE;
        let error=w.wait(std::future::pending::<()>(),&mut |_,_,_|{}).await.unwrap_err();
        assert!(idle_timeout(&error));assert!(!settled_idle(&error));
    }
    #[test]fn sdk_payload_cannot_choose_engine_or_provider_settings(){
        let model="rustingstrata::example";
        let body=json!({"model":model,"stream":true,"max_tokens":1234,"reasoning_effort":"high","store":false,
            "messages":[{"role":"user","content":"hello"}],
            "tools":[{"type":"function","function":{"name":"read","parameters":{"type":"object"}}}]});
        let clean=completion_body(body.clone(),model).unwrap();
        assert_eq!(clean["tools"],body["tools"]);
        assert!(clean.get("model").is_none());
        assert!(clean.get("max_tokens").is_none());
        assert!(clean.get("reasoning_effort").is_none());
        assert!(completion_body(body.clone(),"other").is_err());
        let mut bad=body.clone();bad["base_url"]=json!("http://example.org");
        assert!(completion_body(bad,model).is_err());
        let mut bad=body.clone();bad["stream"]=json!(false);
        assert!(completion_body(bad,model).is_err());
        let mut bad=body;bad["store"]=json!(true);
        assert!(completion_body(bad,model).is_err());
    }
    #[test]fn all_completion_targets_reject_hosted_tools_and_remote_media(){
        let mut body=json!({"model":"example","stream":true,"messages":[{"role":"user","content":"hello"}]});
        body["tools"]=json!([{"type":"web_search"}]);
        assert!(completion_body(body.clone(),"example").is_err());
        body.as_object_mut().unwrap().remove("tools");
        body["messages"][0]["content"]=json!([{"type":"image_url","image_url":{"url":"https://example.com/image.png"}}]);
        assert!(completion_body(body.clone(),"example").is_err());
        body["messages"][0]["content"]=json!([{"type":"image_url","image_url":{"url":"data:image/png;base64,YQ=="}}]);
        assert!(completion_body(body,"example").is_ok());
    }
    #[test]fn responses_rejects_remote_media_and_file_references(){
        let mut body=json!({"model":"example","stream":true,"input":[{"role":"user","content":[{"type":"input_image","image_url":"https://example.com/image.png"}]}]});
        assert!(responses_body(body.clone(),"example",true,8192).is_err());
        body["input"][0]["content"]=json!([{"type":"input_file","file_id":"file_123"}]);
        assert!(responses_body(body.clone(),"example",true,8192).is_err());
        body["input"][0]["content"]=json!([{"type":"input_image","image_url":"data:image/png;base64,YQ=="}]);
        assert!(responses_body(body,"example",true,8192).is_ok());
    }
    #[test]fn responses_stays_stateless_and_rejects_hosted_tools(){
        let body=json!({"model":"example","stream":true,"input":[{"role":"user","content":"hello"}],
            "tools":[{"type":"function","name":"read","parameters":{"type":"object"}}],
            "store":false,"prompt_cache_key":"private-session"});
        let clean=responses_body(body.clone(),"example",true,8192).unwrap();
        assert_eq!(clean["store"],false);assert_eq!(clean["parallel_tool_calls"],false);
        assert_eq!(clean["include"],json!(["reasoning.encrypted_content"]));assert!(clean.get("prompt_cache_key").is_none());
        assert!(responses_body(body.clone(),"example",false,8192).is_err());
        for (key,value) in [("store",json!(true)),("previous_response_id",json!("resp_1")),("background",json!(true)),("tools",json!([{"type":"web_search"}])),("base_url",json!("https://example.com"))]{
            let mut bad=body.clone();bad[key]=value;
            assert!(responses_body(bad,"example",true,8192).is_err(),"{key}");
        }
        let mut continuation=body.clone();
        continuation["input"]=json!([{"type":"reasoning","encrypted_content":"opaque"},{"type":"function_call","name":"read","call_id":"call_1","arguments":"{}"},{"type":"function_call_output","call_id":"call_1","output":"ok"}]);
        assert!(responses_body(continuation.clone(),"example",true,8192).is_ok());
        assert!(responses_body(continuation,"example",false,8192).is_err());
    }
    #[test]fn compatible_transport_pins_model_and_does_not_accept_responses_profiles(){
        let mut profile:Profile=serde_json::from_value(json!({"id":"a".repeat(32),"name":"test","base_url":"https://example.com/v1","api_key":"secret","protocol":"compatible"})).unwrap();
        let body=completion_body(json!({"model":"vendor/model","stream":true,"messages":[{"role":"user","content":"hello"}],
            "tools":[{"type":"function","function":{"name":"read","parameters":{"type":"object"}}}],"parallel_tool_calls":true}),"vendor/model").unwrap();
        let result=compatible_body(&profile,"vendor/model",body.clone()).unwrap();
        assert_eq!(result["model"],"vendor/model");assert_eq!(result["stream"],true);assert_eq!(result["parallel_tool_calls"],false);
        assert!(result.get("api_key").is_none());assert!(result.get("base_url").is_none());
        let configured:Profile=serde_json::from_value(json!({"id":"a".repeat(32),"name":"test","base_url":"https://example.com/v1","api_key":"secret","protocol":"compatible","model_settings":{"vendor/model":{"selector":{"field":"deployment","value":42},"parameters":{"thinking":false,"temperature":0.3}}}})).unwrap();
        let custom=compatible_body(&configured,"vendor/model",body.clone()).unwrap();
        assert!(custom.get("model").is_none());assert_eq!(custom["deployment"],42);assert_eq!(custom["thinking"],false);assert_eq!(custom["temperature"],0.3);assert_eq!(custom["parallel_tool_calls"],false);assert_eq!(custom["tools"],body["tools"]);assert_eq!(custom["messages"],body["messages"]);
        profile.protocol=Protocol::Openai;
        assert!(compatible_body(&profile,"vendor/model",body).is_err());
    }
    #[tokio::test]
    async fn private_rpc_preserves_tool_deltas_and_waits_for_terminal_receipt(){
        use lyra_protocol::client_link::{Link,Role,Request,Outcome};
        let (client,host)=tokio::io::duplex(128*1024);
        let client=Link::start(Role::Client,client);
        let mut host=Link::start(Role::Compute,host);
        let worker=tokio::spawn(async move{
            let (request,reply)=host.recv().await.unwrap().into_parts();
            let Request::InferenceStart{stream_id,project_id,model,context_tokens,work,body,thinking}=request else{panic!("expected inference start")};
            assert_eq!(project_id,"a".repeat(32));assert_eq!(model,"ollama::example");
            assert_eq!(body["messages"][0]["content"],"Question");assert_eq!(context_tokens,8192);assert!(!work);assert_eq!(thinking.as_deref(),Some("off"));
            reply.send(Outcome::Ok(json!({"started":true}))).unwrap();
            let (request,reply)=host.recv().await.unwrap().into_parts();
            assert!(matches!(request,Request::TextPoll{stream_id:ref id} if id==&stream_id));
            reply.send(Outcome::Ok(json!({"chunk":STANDARD.encode(b"data: tool-delta\n\n")}))).unwrap();
            let (request,reply)=host.recv().await.unwrap().into_parts();
            assert!(matches!(request,Request::TextPoll{stream_id:ref id} if id==&stream_id));
            reply.send(Outcome::Ok(json!({"done":true}))).unwrap();
            let _=host.recv().await;
        });
        let mut broker=Broker::new(Target::Compute(client.handle()),"a".repeat(32),"ollama::example".into(),8192,false,Some("off".into()),Arc::new(||Ok(())));
        let start=broker.handle(&json!({"type":"lyra_inference_request","id":1,"operation":"start",
            "body":{"model":"ollama::example","stream":true,"messages":[{"role":"user","content":"Question"}]}})).await.unwrap();
        assert_eq!(start["ok"],true);
        let chunk=broker.handle(&json!({"type":"lyra_inference_request","id":2,"operation":"pull","request":1})).await.unwrap();
        assert_eq!(STANDARD.decode(chunk["result"]["chunk"].as_str().unwrap()).unwrap(),b"data: tool-delta\n\n");
        let done=broker.handle(&json!({"type":"lyra_inference_request","id":3,"operation":"pull","request":1})).await.unwrap();
        assert_eq!(done["result"]["done"],true);
        assert!(broker.active.is_none());
        drop(broker);drop(client);worker.await.unwrap();
    }
}
