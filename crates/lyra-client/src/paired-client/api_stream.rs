//! Protocol-specific streaming transport. Retry only stateless API requests before SSE acceptance; never execute tools here.
use std::{collections::{BTreeMap,BTreeSet},io::{self,BufRead,BufReader,Read},sync::atomic::{AtomicBool,Ordering},time::Duration};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use super::{api_catalog::{Profile,Protocol},api_tools::{Tool,Call,MAX_CALLS,MAX_ARGUMENTS}};

const MAX_WIRE:u64=8*1024*1024;
const MAX_EVENT:usize=1024*1024;
pub(super) const MAX_ITEMS:usize=512*1024;
pub(super) const MAX_OUTPUT:usize=128*1024;
fn invalid(s:&str)->io::Error{io::Error::other(s)}
#[derive(Clone,Copy,Debug,Deserialize,Serialize,PartialEq,Eq)]
#[serde(rename_all="snake_case")]
pub(super) enum Effort{Minimal,Low,Medium,High,Xhigh}
#[derive(Clone,Copy,Debug,Default,Deserialize,Serialize,PartialEq,Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Options{#[serde(default)] pub effort:Option<Effort>,#[serde(default)] pub summary:bool}
/// UI projection of the monotonic inference watchdog, not a second timeout.
#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize)]
pub(super) struct WatchdogTiming{
    pub deadline_ms:u64,
    pub budget_seconds:u64,
}
#[derive(Clone,Default,Serialize)]
pub(super) struct Output{
    #[serde(skip)] pub phase:Option<&'static str>,
    #[serde(skip)] pub watchdog:Option<WatchdogTiming>,
    pub text:String,
    pub reasoning:String,
    pub usage:Option<Value>,
    pub finish_reason:Option<String>,
    #[serde(skip_serializing_if="Option::is_none")] pub worker_receipt:Option<Value>,
    // Opaque reasoning and native message items stay on the Client, never UI JSON.
    #[serde(skip)] pub items:Vec<Value>,
    #[serde(skip)] pub calls:Vec<Call>,
    #[serde(skip)] pub tool_activity:Vec<lyra_protocol::work_activity::ToolActivity>,
    #[serde(skip)] pub ui_tools:Vec<Value>,
    // Raw transport previews are display-only and never enter tool admission.
    #[serde(skip)] pub wire_file_previews:Vec<Value>,
    #[serde(skip)] pending:BTreeMap<usize,Pending>,
    #[serde(skip)] raw_finish_reason:Option<String>,
}
impl Output{
    pub(super) fn set_wire_previews(&mut self,round:usize,rows:&[Value]){
        self.wire_file_previews=rows.iter().cloned().map(|mut row|{
            let index=row["wire_index"].as_u64().unwrap_or_default();
            row["id"]=json!(format!("wire-{round}-{index}"));
            row["round"]=json!(round);
            row
        }).collect();
    }
    pub(super) fn preview_timeline(&self)->Vec<Value>{
        let mut rows=self.ui_tools.clone();
        for wire in &self.wire_file_previews{
            let same=|row:&Value|row["round"]==wire["round"]&&row["kind"]=="tool"&&row["name"]==wire["name"]&&row["phase"]=="generating";
            let exact=wire["call_id"].as_str().and_then(|id|rows.iter().position(|row|same(row)&&row["call_id"].as_str()==Some(id)));
            // Some SDKs rewrite IDs. Only use a name match when unambiguous.
            let index=exact.or_else(||{
                if self.wire_file_previews.iter().filter(|v|v["name"]==wire["name"]).count()!=1{return None}
                let mut matches=rows.iter().enumerate().filter(|(_,row)|same(row));
                let first=matches.next()?.0;
                matches.next().is_none().then_some(first)
            });
            if let Some(index)=index{
                let row=&mut rows[index];
                if let Some(stats)=wire.get("wire_stream"){row["wire_stream"]=stats.clone();}
                if wire["argument_bytes"].as_u64().unwrap_or(0)>row["argument_bytes"].as_u64().unwrap_or(0){
                    for key in ["preview","preview_truncated","argument_bytes"]{row[key]=wire[key].clone();}
                }
            }else{
                rows.push(wire.clone());
            }
        }
        rows
    }
}
#[test]
fn raw_file_preview_merges_with_pi_draft_without_a_duplicate_tool(){
    let mut out=Output::default();
    let wire=json!({"wire_index":0,"kind":"tool","phase":"generating","name":"write","status":"pending","call_id":"c","preview":"longer","argument_bytes":6});
    out.set_wire_previews(1,&[wire]);
    assert_eq!(out.preview_timeline()[0]["id"],"wire-1-0");
    out.ui_tools.push(json!({"id":"round-1-block-0","round":1,"kind":"tool","name":"write","phase":"generating","call_id":"c","preview":"a","argument_bytes":1}));
    let rows=out.preview_timeline();
    assert_eq!(rows.len(),1);assert_eq!(rows[0]["id"],"round-1-block-0");assert_eq!(rows[0]["preview"],"longer");
    out.wire_file_previews.clear();
    assert_eq!(out.preview_timeline()[0]["preview"],"a");
}
#[derive(Clone,Default)]
struct Pending{id:String,name:String,arguments:String}
fn append(target:&mut String,delta:&str)->io::Result<()>{
    if target.len().saturating_add(delta.len())>MAX_OUTPUT{return Err(invalid("API output limit reached"))}
    target.push_str(delta);Ok(())
}
fn cancelled(stop:&AtomicBool)->io::Result<()>{
    if stop.load(Ordering::Acquire){Err(invalid("Generation stopped locally"))}else{Ok(())}
}
/// Some compatible providers send an additional choice-shaped usage or
/// empty terminal chunk after finish_reason. Accept only inert trailers:
/// never append text, reasoning or tool fragments after the first terminal.
fn terminal_trailer(choice:&Value,reason:&str)->bool{
    let Some(fields)=choice.as_object() else{return false};
    if !fields.keys().all(|key|matches!(key.as_str(),"index"|"delta"|"finish_reason"|"logprobs")){return false}
    if !choice["finish_reason"].is_null()&&choice["finish_reason"].as_str()!=Some(reason){return false}
    match &choice["delta"]{
        Value::Null=>true,
        Value::Object(delta)=>delta.iter().all(|(key,value)|match key.as_str(){
            "content"|"reasoning_content"|"reasoning"|"refusal"=>value.is_null()||value.as_str()==Some(""),
            "role"=>value.is_null()||value.as_str()==Some("assistant"),
            "tool_calls"=>value.is_null()||value.as_array().is_some_and(Vec::is_empty),
            "function_call"=>value.is_null(),
            _=>false,
        }),
        _=>false,
    }
}
fn event(data:&str,out:&mut Output,tools:bool)->io::Result<bool>{
    if data.trim()=="[DONE]"{return Ok(true)}
    let v:Value=serde_json::from_str(data).map_err(|_|invalid("Invalid API stream event"))?;
    if !v["error"].is_null(){return Err(invalid("Provider reported an inference error"))}
    if let Some(usage)=v["usage"].as_object(){
        let mut safe=serde_json::Map::new();
        for key in ["prompt_tokens","completion_tokens","total_tokens"]{
            if let Some(n)=usage.get(key).and_then(Value::as_u64){safe.insert(key.into(),json!(n));}
        }
        if !safe.is_empty(){out.usage=Some(Value::Object(safe));}
    }
    let choices=v["choices"].as_array().ok_or_else(||invalid("Invalid API stream choices"))?;
    if choices.is_empty(){return Ok(false)}
    if choices.len()!=1||choices[0]["index"].as_u64()!=Some(0){return Err(invalid("Expected one streamed choice"))}
    let choice=&choices[0];
    if out.finish_reason.is_some(){
        if out.raw_finish_reason.as_deref().is_some_and(|reason|terminal_trailer(choice,reason)){return Ok(false)}
        return Err(invalid("Nonempty choice or conflicting finish reason received after terminal marker"))
    }
    let delta=&choice["delta"];
    if !delta["function_call"].is_null(){return Err(invalid("Legacy function_call is unsupported"))}
    if !delta["tool_calls"].is_null(){
        let calls=delta["tool_calls"].as_array().ok_or_else(||invalid("Invalid tool call delta"))?;
        if !calls.is_empty()&&!tools{return Err(invalid("Tools are not enabled"))}
        for call in calls{
            let i=call["index"].as_u64().filter(|i|*i<MAX_CALLS as u64).ok_or_else(||invalid("Invalid tool call index"))? as usize;
            if !call["type"].is_null()&&call["type"]!="function"{return Err(invalid("Unsupported tool call type"))}
            let pending=out.pending.entry(i).or_default();
            if let Some(id)=call["id"].as_str(){
                if id.is_empty()||id.len()>256||(!pending.id.is_empty()&&pending.id!=id){return Err(invalid("Invalid or changed tool call ID"))}
                pending.id=id.into();
            }
            if let Some(name)=call["function"]["name"].as_str(){
                if name.is_empty()||name.len()>64||(!pending.name.is_empty()&&pending.name!=name){return Err(invalid("Invalid or changed function name"))}
                pending.name=name.into();
            }
            if let Some(args)=call["function"]["arguments"].as_str(){
                if pending.arguments.len()+args.len()>MAX_ARGUMENTS{return Err(invalid("Tool arguments exceed limit"))}
                pending.arguments.push_str(args);
            }
        }
    }
    if let Some(text)=delta["content"].as_str(){append(&mut out.text,text)?;}
    if let Some(text)=delta["reasoning_content"].as_str().or_else(||delta["reasoning"].as_str()){
        append(&mut out.reasoning,text)?;
    }
    if let Some(reason)=choice["finish_reason"].as_str(){
        if reason=="error"{return Err(invalid("Provider reported an inference error (finish_reason=error)"))}
        out.raw_finish_reason=Some(reason.to_owned());
        out.finish_reason=Some(match reason{"stop"=>"stop","length"=>"length","content_filter"=>"content_filter","tool_calls" if tools=>"tool_calls","tool_calls"|"function_call"=>return Err(invalid("Provider requested an unsupported tool call")),_=>"other"}.into());
    }
    Ok(false)
}
fn responses_event(data:&str,out:&mut Output,response_id:&mut Option<String>,tools:bool)->io::Result<bool>{
    let v:Value=serde_json::from_str(data).map_err(|_|invalid("Invalid Responses API stream event"))?;
    let kind=v["type"].as_str().ok_or_else(||invalid("Missing Responses event type"))?;
    match kind{
        "response.created"=>{
            let id=v["response"]["id"].as_str().filter(|s|!s.is_empty()&&s.len()<=256).ok_or_else(||invalid("Invalid response identity"))?;
            if response_id.replace(id.to_owned()).is_some(){return Err(invalid("Duplicate response creation"))}
        },
        "response.output_text.delta"|"response.refusal.delta"=>{
            append(&mut out.text,v["delta"].as_str().ok_or_else(||invalid("Invalid text delta"))?)?;
        },
        "response.reasoning_summary_text.delta"=>{
            append(&mut out.reasoning,v["delta"].as_str().ok_or_else(||invalid("Invalid summary delta"))?)?;
        },
        "response.output_item.added"|"response.output_item.done"=>{
            if !matches!(v["item"]["type"].as_str(),Some("message"|"reasoning"))&&!(tools&&v["item"]["type"]=="function_call"){
                return Err(invalid("Unsupported Responses output item; tools are not enabled"))
            }
        },
        "response.completed"|"response.incomplete"=>{
            let response=&v["response"];
            if response_id.as_deref().is_none()||response["id"].as_str()!=response_id.as_deref(){return Err(invalid("Responses terminal identity mismatch"))}
            let status=if kind=="response.completed"{"completed"}else{"incomplete"};
            if response["status"]!=status{return Err(invalid("Invalid terminal response status"))}
            let items=response["output"].as_array().ok_or_else(||invalid("Missing Responses output items"))?;
            if items.len()>128||serde_json::to_vec(items)?.len()>MAX_ITEMS{return Err(invalid("Responses history item limit reached"))}
            let mut final_text=String::new();let mut summary=String::new();let mut refusal=false;
            for item in items{
                match item["type"].as_str(){
                    Some("message")=>{
                        if item["role"]!="assistant"{return Err(invalid("Invalid Responses message role"))}
                        for part in item["content"].as_array().ok_or_else(||invalid("Invalid Responses message content"))?{
                            match part["type"].as_str(){
                                Some("output_text")=>append(&mut final_text,part["text"].as_str().ok_or_else(||invalid("Invalid Responses text"))?)?,
                                Some("refusal")=>{refusal=true;append(&mut final_text,part["refusal"].as_str().ok_or_else(||invalid("Invalid refusal"))?)?;},
                                _=>return Err(invalid("Unsupported Responses message content")),
                            }
                        }
                    },
                    Some("function_call") if tools=>{
                        // Only the verified terminal response authorizes a call.
                        if status=="completed"{
                            if !item["status"].is_null()&&item["status"]!="completed"{return Err(invalid("Unfinished function call"))}
                            out.calls.push(Call::from_fields(item["call_id"].as_str().unwrap_or_default(),item["name"].as_str().unwrap_or_default(),item["arguments"].as_str().unwrap_or_default())?);
                        }
                    },
                    Some("reasoning")=>{
                        for part in item["summary"].as_array().into_iter().flatten(){
                            if part["type"]=="summary_text"{
                                if !summary.is_empty(){append(&mut summary,"\n")?;}
                                append(&mut summary,part["text"].as_str().ok_or_else(||invalid("Invalid reasoning summary"))?)?;
                            }
                        }
                        if status=="completed"&&!item["encrypted_content"].as_str().is_some_and(|s|!s.is_empty()){
                            return Err(invalid("Missing encrypted reasoning item for stateless continuation"))
                        }
                    },
                    _=>return Err(invalid("Unsupported Responses output item; tools are not enabled")),
                }
            }
            out.text=final_text;out.reasoning=summary;
            if let Some(usage)=response["usage"].as_object(){
                let mut safe=serde_json::Map::new();
                for (from,to) in [("input_tokens","prompt_tokens"),("output_tokens","completion_tokens"),("total_tokens","total_tokens")]{
                    if let Some(n)=usage.get(from).and_then(Value::as_u64){safe.insert(to.into(),json!(n));}
                }
                if let Some(n)=response["usage"]["output_tokens_details"]["reasoning_tokens"].as_u64(){safe.insert("reasoning_tokens".into(),json!(n));}
                if !safe.is_empty(){out.usage=Some(Value::Object(safe));}
            }
            out.finish_reason=Some(if status=="completed"&&!refusal{"stop"}else if refusal{"refusal"}else{match response["incomplete_details"]["reason"].as_str(){Some("max_output_tokens")=>"length",Some("content_filter")=>"content_filter",_=>"incomplete"}}.into());
            if out.finish_reason.as_deref()==Some("stop"){
                out.items=items.clone();
                if !out.calls.is_empty(){out.finish_reason=Some("tool_calls".into());}
            }else{out.calls.clear();}
            return Ok(true)
        },
        "error"|"response.failed"=>return Err(invalid("Responses API reported an inference error")),
        // Metadata and completion markers are not text deltas.
        _=>{},
    }
    Ok(false)
}
pub(super) fn parse_with_tools(reader:impl Read,protocol:Protocol,tools:bool,stop:&AtomicBool,mut publish:impl FnMut(&Output))->io::Result<Output>{
    let mut reader=BufReader::new(reader.take(MAX_WIRE+1));
    let mut out=Output::default();
    let mut data=String::new();
    let mut line=Vec::new();
    let mut bytes=0u64;
    let mut done=false;
    let mut response_id=None;
    loop{
        cancelled(stop)?;
        line.clear();
        // Limit allocation even when an upstream server omits newlines.
        let n=reader.by_ref().take((MAX_EVENT+1) as u64).read_until(b'\n',&mut line)
            .map_err(|_|invalid("API stream interrupted or timed out"))?;
        cancelled(stop)?;
        if n==0{break}
        bytes+=n as u64;
        if bytes>MAX_WIRE||n>MAX_EVENT{return Err(invalid("API stream size limit reached"))}
        let line=std::str::from_utf8(&line).map_err(|_|invalid("Invalid UTF-8 in API stream"))?.trim_end_matches(['\r','\n']);
        if line.is_empty(){
            if !data.is_empty(){
                done=match protocol{Protocol::Compatible=>event(&data,&mut out,tools)?,Protocol::Openai=>responses_event(&data,&mut out,&mut response_id,tools)?};
                publish(&out);
                data.clear();
                if done{break}
            }
        }else if let Some(value)=line.strip_prefix("data:"){
            if data.len().saturating_add(value.len()+1)>MAX_EVENT{return Err(invalid("API event size limit reached"))}
            if !data.is_empty(){data.push('\n');}
            data.push_str(value.strip_prefix(' ').unwrap_or(value));
        }
    }
    cancelled(stop)?;
    // EOF alone is not success. Some compatible servers end immediately
    // after a finish_reason rather than sending [DONE].
    if !data.is_empty(){return Err(invalid("Truncated API stream event"))}
    if out.finish_reason.is_none()||(!done&&protocol==Protocol::Openai){return Err(invalid("API stream ended without a confirmed finish reason"))}
    if protocol==Protocol::Compatible{
        if out.finish_reason.as_deref()==Some("tool_calls"){
            if out.pending.is_empty(){return Err(invalid("Missing terminal tool calls"))}
            for (expected,(index,pending)) in std::mem::take(&mut out.pending).into_iter().enumerate(){
                if index!=expected{return Err(invalid("Missing tool call index"))}
                out.calls.push(Call::from_fields(&pending.id,&pending.name,&pending.arguments)?);
            }
            let mut msg=json!({"role":"assistant","content":if out.text.is_empty(){Value::Null}else{json!(out.text)},"tool_calls":out.calls.iter().map(|c|json!({"id":c.id,"type":"function","function":{"name":c.name,"arguments":c.arguments}})).collect::<Vec<_>>()});
            if !out.reasoning.is_empty(){msg["reasoning_content"]=json!(out.reasoning);}
            out.items=vec![msg];
        }else if !out.pending.is_empty(){
            // Partial arguments are never dispatched or silently discarded.
            return Err(invalid("Tool calls without a successful terminal marker"))
        }else if out.finish_reason.as_deref()==Some("stop"){
            out.items=vec![json!({"role":"assistant","content":out.text})];
        }
    }
    if out.calls.len()>MAX_CALLS||out.calls.iter().map(|c|&c.id).collect::<BTreeSet<_>>().len()!=out.calls.len(){return Err(invalid("Duplicate or too many tool calls"))}
    Ok(out)
}

pub(super) fn payload_with_tools(protocol:Protocol,model:&str,messages:&[Value],options:Options,tools:&[Tool])->(&'static str,Value){
    let (path,mut body)=match protocol{
        Protocol::Compatible=>("chat/completions",json!({"model":model,"messages":messages,"stream":true})),
        Protocol::Openai=>{
            let mut body=json!({"model":model,"input":messages,"stream":true,"store":false,"include":["reasoning.encrypted_content"]});
            if options.effort.is_some()||options.summary{
                let mut reasoning=json!({});
                if let Some(effort)=options.effort{reasoning["effort"]=json!(effort);}
                if options.summary{reasoning["summary"]=json!("auto");}
                body["reasoning"]=reasoning;
            }
            ("responses",body)
        },
    };
    if !tools.is_empty(){
        body["tools"]=json!(tools.iter().map(|t|t.schema(protocol)).collect::<Vec<_>>());
        body["tool_choice"]=json!("auto");
        if protocol==Protocol::Openai{body["parallel_tool_calls"]=json!(false);}
    }
    (path,body)
}
pub(super) fn generate_round(p:&Profile,model:&str,messages:&[Value],options:Options,tools:&[Tool],stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    let (path,body)=payload_with_tools(p.protocol,model,messages,options,tools);
    let body=p.apply_request_settings(model,body)?;
    let reader=open_sse_retry(&format!("{}/{path}",p.base_url),&p.api_key,body,stop,&||Ok(())).map_err(|error|{observe_rate_limit(&p.node_id(),&error);error})?;
    parse_with_tools(reader,p.protocol,!tools.is_empty(),stop,publish)
}

/// Shared streaming HTTP transport. Callers must supply their own validated
/// endpoint, credential and explicit tool capability; no redirects or retry.
pub(super) fn send_stream(url:&str,token:&str,protocol:Protocol,body:Value,tools:bool,stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    let reader=open_sse(url,token,body,stop)?;
    parse_with_tools(reader,protocol,tools,stop,publish)
}

// Errors are intentionally sanitized: never include upstream bodies, request
// URLs, credentials or arbitrary TLS/HTTP library diagnostics in chat history.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum FailureKind{Timeout,Dns,Tls,Connection,Transport,Http(u16),InvalidSse}
#[derive(Debug)]
struct ApiFailure{kind:FailureKind,phase:&'static str,retryable:bool,retry_after:Option<u64>}
impl std::fmt::Display for ApiFailure{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{
        write!(f,"API generation failed ({}): ",self.phase)?;
        match self.kind{
            FailureKind::Timeout=>f.write_str("network timeout"),
            FailureKind::Dns=>f.write_str("DNS resolution failed"),
            FailureKind::Tls=>f.write_str("TLS handshake or certificate validation failed"),
            FailureKind::Connection=>f.write_str("connection lost or refused"),
            FailureKind::Transport=>f.write_str("HTTP transport or protocol error"),
            FailureKind::Http(code)=>write!(f,"HTTP {code}"),
            FailureKind::InvalidSse=>f.write_str("provider did not return an SSE stream"),
        }
    }
}
impl std::error::Error for ApiFailure{}
fn api_error(kind:FailureKind,phase:&'static str,retryable:bool)->io::Error{
    io::Error::other(ApiFailure{kind,phase,retryable,retry_after:None})
}
pub(super) fn api_failure(error:&io::Error)->bool{
    error.get_ref().is_some_and(|e|e.is::<ApiFailure>())
}
fn retryable_api_failure(error:&io::Error)->bool{
    error.get_ref().and_then(|e|e.downcast_ref::<ApiFailure>()).is_some_and(|e|e.retryable)
}
fn network_kind(error:&(dyn std::error::Error+'static),fallback:FailureKind)->FailureKind{
    // Use underlying I/O kinds when available. Some ureq/rustls failures
    // wrap the TLS error in a generic I/O error; inspect only for
    // classification, never surface the raw message.
    let mut current=Some(error);
    let mut kind=fallback;
    while let Some(e)=current{
        if let Some(io)=e.downcast_ref::<io::Error>(){
            match io.kind(){
                io::ErrorKind::TimedOut|io::ErrorKind::WouldBlock=>return FailureKind::Timeout,
                io::ErrorKind::ConnectionReset|io::ErrorKind::ConnectionAborted|io::ErrorKind::ConnectionRefused|io::ErrorKind::BrokenPipe|io::ErrorKind::UnexpectedEof=>kind=FailureKind::Connection,
                _=>{},
            }
        }
        let detail=e.to_string().to_ascii_lowercase();
        if detail.contains("certificate")||detail.contains("tls")||detail.contains("rustls"){return FailureKind::Tls}
        if detail.contains("timed out")||detail.contains("timeout"){return FailureKind::Timeout}
        current=e.source();
    }
    kind
}
fn transient(kind:FailureKind)->bool{
    matches!(kind,FailureKind::Timeout|FailureKind::Dns|FailureKind::Connection|FailureKind::Http(408|502|503|504))
}
fn http_failure(code:u16,retry_after:Option<&str>)->io::Error{
    let kind=FailureKind::Http(code);
    // No automatic generation replay for rate limits. Honor delta-seconds
    // Retry-After for new admissions; use a short cooldown if absent/invalid.
    let delay=(code==429).then(||retry_after.and_then(|v|v.trim().parse::<u64>().ok()).unwrap_or(30).max(1));
    io::Error::other(ApiFailure{kind,phase:"opening stream",retryable:transient(kind)&&retry_after.is_none(),retry_after:delay})
}
// In-memory admission backoff keyed by the local node identity, not a
// credential or model. Existing workers are not cancelled or replayed.
static RATE_LIMITS:std::sync::LazyLock<std::sync::Mutex<BTreeMap<String,std::time::Instant>>>=std::sync::LazyLock::new(||std::sync::Mutex::new(BTreeMap::new()));
pub(super) fn cooldown_seconds(node:&str)->u64{
    let now=std::time::Instant::now();
    let Ok(mut limits)=RATE_LIMITS.lock() else{return 30};
    limits.retain(|_,until|*until>now);
    limits.get(node).map(|until|{
        let remaining=until.saturating_duration_since(now);
        remaining.as_secs().saturating_add(u64::from(remaining.subsec_nanos()!=0))
    }).unwrap_or(0)
}
pub(super) fn observe_rate_limit(node:&str,error:&io::Error){
    let Some(seconds)=error.get_ref().and_then(|e|e.downcast_ref::<ApiFailure>()).and_then(|e|e.retry_after) else{return};
    let now=std::time::Instant::now();
    let until=now.checked_add(Duration::from_secs(seconds)).unwrap_or(now+Duration::from_secs(30));
    if let Ok(mut limits)=RATE_LIMITS.lock(){
        limits.retain(|_,deadline|*deadline>now);
        limits.entry(node.to_owned()).and_modify(|previous|*previous=(*previous).max(until)).or_insert(until);
    }
}
struct SseReader<R>(R);
impl<R:Read> Read for SseReader<R>{
    fn read(&mut self,buf:&mut [u8])->io::Result<usize>{
        self.0.read(buf).map_err(|error|api_error(network_kind(&error,FailureKind::Transport),"reading stream",false))
    }
}
/// Raw SSE is also consumed by Pi's SDK through the private Client broker.
pub(super) fn open_sse(url:&str,token:&str,body:Value,stop:&AtomicBool)->io::Result<impl Read + use<>>{
    cancelled(stop)?;
    let agent=ureq::AgentBuilder::new().try_proxy_from_env(false).redirects(0)
        .timeout_connect(Duration::from_secs(8)).timeout_read(Duration::from_secs(125))
        .timeout_write(Duration::from_secs(15)).build();
    let mut req=agent.post(url).set("Accept","text/event-stream");
    if !token.is_empty(){req=req.set("Authorization",&format!("Bearer {token}"));}
    let res=match req.send_json(body){
        Ok(res) if res.status()==200=>res,
        Ok(res)=>return Err(http_failure(res.status(),res.header("Retry-After"))),
        Err(ureq::Error::Status(code,res))=>return Err(http_failure(code,res.header("Retry-After"))),
        Err(ureq::Error::Transport(error))=>{
            let fallback=match error.kind(){
                ureq::ErrorKind::Dns=>FailureKind::Dns,
                ureq::ErrorKind::ConnectionFailed=>FailureKind::Connection,
                _=>FailureKind::Transport,
            };
            let kind=network_kind(&error,fallback);
            return Err(api_error(kind,"opening stream",transient(kind)));
        }
    };
    if !res.header("Content-Type").is_some_and(|s|s.split(';').next().is_some_and(|t|t.trim().eq_ignore_ascii_case("text/event-stream"))){
        return Err(api_error(FailureKind::InvalidSse,"opening stream",false))
    }
    cancelled(stop)?;
    Ok(SseReader(res.into_reader()))
}
const API_ATTEMPTS:usize=3;
fn retry_open<T>(stop:&AtomicBool,check:&dyn Fn()->io::Result<()>,mut open:impl FnMut()->io::Result<T>,mut pause:impl FnMut(usize)->io::Result<()>)->io::Result<T>{
    for attempt in 1..=API_ATTEMPTS{
        cancelled(stop)?;check()?;
        match open(){
            Ok(value)=>return Ok(value),
            Err(error) if attempt<API_ATTEMPTS&&retryable_api_failure(&error)=>{
                pause(attempt)?;
            }
            Err(error)=>return Err(error),
        }
    }
    unreachable!("bounded attempts")
}
/// Retry only the same stateless inference request before accepting the SSE
/// response. The Pi worker and its confirmed tool history remain unchanged.
/// The existing outer watchdog and cancellation still bound the operation.
pub(super) fn open_sse_retry(url:&str,token:&str,body:Value,stop:&AtomicBool,check:&dyn Fn()->io::Result<()>)->io::Result<impl Read + use<>>{
    retry_open(stop,check,||open_sse(url,token,body.clone(),stop),|attempt|{
        for _ in 0..attempt*10{
            cancelled(stop)?;check()?;
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn transient_api_open_retries_only_before_acceptance(){
        let stop=AtomicBool::new(false);
        let mut calls=0;
        let mut pauses=Vec::new();
        let value=retry_open(&stop,&||Ok(()),||{
            calls+=1;
            if calls<3{Err(api_error(FailureKind::Connection,"opening stream",true))}else{Ok(7)}
        },|n|{pauses.push(n);Ok(())}).unwrap();
        assert_eq!(value,7);assert_eq!(calls,3);assert_eq!(pauses,vec![1,2]);
        for kind in [FailureKind::Tls,FailureKind::Http(401),FailureKind::Http(429)]{
            calls=0;
            assert!(retry_open::<()>(&stop,&||Ok(()),||{calls+=1;Err(api_error(kind,"opening stream",transient(kind)))},|_|panic!("permanent failure")).is_err());
            assert_eq!(calls,1);
        }
        assert!(!retryable_api_failure(&http_failure(503,Some("2"))));
        let limited=http_failure(429,Some("75"));
        assert!(!retryable_api_failure(&limited));
        observe_rate_limit("test-rate-limited",&limited);
        assert!(cooldown_seconds("test-rate-limited")>=74);
        assert_eq!(cooldown_seconds("test-not-rate-limited"),0);
        assert!(retryable_api_failure(&http_failure(503,None)));
        assert!(!retryable_api_failure(&api_error(FailureKind::Connection,"reading stream",false)));
        calls=0;
        assert!(retry_open::<()>(&stop,&||Ok(()),||{calls+=1;Err(api_error(FailureKind::Timeout,"opening stream",true))},|_|{stop.store(true,Ordering::Release);Ok(())}).is_err());
        assert_eq!(calls,1);
    }
    fn parse_protocol(reader:impl Read,protocol:Protocol,stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{parse_with_tools(reader,protocol,false,stop,publish)}
    fn payload(protocol:Protocol,model:&str,messages:&[Value],options:Options)->(&'static str,Value){payload_with_tools(protocol,model,messages,options,&[])}
    fn parse(reader:impl Read,stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{parse_protocol(reader,Protocol::Compatible,stop,publish)}
    #[test]fn hub_api_done_marker_alone_does_not_confirm_completion(){
        let event=json!({"choices":[{"index":0,"delta":{"content":"partial"}}]});
        let wire=format!("data: {event}\n\ndata: [DONE]\n\n");
        assert!(parse(wire.as_bytes(),&AtomicBool::new(false),|_|{}).is_err());
    }
    #[test]fn hub_api_stream_reasoning_text_usage_and_terminal(){
        let wire=concat!(
            ": heartbeat\r\n\r\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"think\"}}]}\r\n\r\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello \"}}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"world\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\n",
            "data: [DONE]\n\n"
        );
        let mut seen=Vec::new();
        let out=parse(wire.as_bytes(),&AtomicBool::new(false),|o|seen.push(o.text.clone())).unwrap();
        assert_eq!(out.text,"Hello world");assert_eq!(out.reasoning,"think");assert_eq!(out.usage.unwrap()["total_tokens"],5);
        assert!(seen.iter().any(|s|s=="Hello "));
    }
    #[test]fn hub_api_responses_semantic_stream_and_private_history(){
        let items=json!([
            {"type":"reasoning","id":"rs_1","summary":[{"type":"summary_text","text":"Summary"}],"encrypted_content":"opaque-secret-item"},
            {"type":"message","id":"msg_1","status":"completed","role":"assistant","content":[{"type":"output_text","text":"Answer","annotations":[]}]}
        ]);
        let events=[
            json!({"type":"response.created","response":{"id":"resp_1"}}),
            json!({"type":"response.reasoning_summary_text.delta","delta":"Summary"}),
            json!({"type":"response.output_text.delta","delta":"Ans"}),
            json!({"type":"response.output_text.delta","delta":"wer"}),
            json!({"type":"response.completed","response":{"id":"resp_1","status":"completed","output":items,"usage":{"input_tokens":10,"output_tokens":5,"total_tokens":15,"output_tokens_details":{"reasoning_tokens":2}}}})
        ];
        let wire=events.iter().map(|v|format!("event: {}\r\ndata: {v}\r\n\r\n",v["type"].as_str().unwrap())).collect::<String>();
        let mut live=Vec::new();
        let out=parse_protocol(wire.as_bytes(),Protocol::Openai,&AtomicBool::new(false),|o|live.push(o.text.clone())).unwrap();
        assert!(live.iter().any(|s|s=="Ans"));assert_eq!(out.text,"Answer");assert_eq!(out.reasoning,"Summary");
        assert_eq!(out.items,items.as_array().unwrap().clone());assert_eq!(out.usage.as_ref().unwrap()["reasoning_tokens"],2);
        assert!(!serde_json::to_string(&out).unwrap().contains("opaque-secret-item"));
        let mut input=vec![json!({"role":"user","content":"First"})];input.extend(out.items);input.push(json!({"role":"user","content":"Next"}));
        let (endpoint,body)=payload(Protocol::Openai,"gpt-test",&input,Options{effort:Some(Effort::High),summary:true});
        assert_eq!(endpoint,"responses");assert_eq!(body["store"],false);assert_eq!(body["reasoning"]["effort"],"high");assert_eq!(body["reasoning"]["summary"],"auto");assert_eq!(body["input"][1]["encrypted_content"],"opaque-secret-item");assert!(body.get("messages").is_none());
        let (_,default)=payload(Protocol::Openai,"gpt-test",&input,Options::default());assert!(default.get("reasoning").is_none());
    }
    #[test]fn hub_api_responses_requires_matching_terminal_and_rejects_tools(){
        let created=json!({"type":"response.created","response":{"id":"resp_1"}});
        let run=|event:Value|{
            let wire=format!("data: {created}\n\ndata: {event}\n\n");
            parse_protocol(wire.as_bytes(),Protocol::Openai,&AtomicBool::new(false),|_|{})
        };
        assert!(run(json!({"type":"response.output_text.delta","delta":"partial"})).is_err());
        assert!(run(json!({"type":"response.completed","response":{"id":"resp_other","status":"completed","output":[]}})).is_err());
        assert!(run(json!({"type":"response.output_item.added","item":{"type":"function_call"}})).is_err());
        assert!(run(json!({"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[{"type":"reasoning","summary":[]}]}})).is_err());
        let partial=run(json!({"type":"response.incomplete","response":{"id":"resp_1","status":"incomplete","output":[],"incomplete_details":{"reason":"max_output_tokens"}}})).unwrap();
        assert_eq!(partial.finish_reason.as_deref(),Some("length"));
    }
    #[test]fn hub_api_compatible_tool_fragments_require_complete_terminal(){
        let events=[
            json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"lookup","arguments":"{\"key\":\""}}]}}]}),
            json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"value\"}"}}]}}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]})
        ];
        let wire=events.iter().map(|v|format!("data: {v}\n\n")).collect::<String>();
        let stop=AtomicBool::new(false);
        let out=parse_with_tools(wire.as_bytes(),Protocol::Compatible,true,&stop,|_|{}).unwrap();
        assert_eq!(out.calls.len(),1);assert_eq!(out.calls[0].arguments,r#"{"key":"value"}"#);
        assert_eq!(out.items[0]["tool_calls"][0]["id"],"call_1");
        assert!(parse_with_tools(wire.as_bytes(),Protocol::Compatible,false,&stop,|_|{}).is_err());
        let truncated=format!("data: {}\n\ndata: [DONE]\n\n",events[0]);
        assert!(parse_with_tools(truncated.as_bytes(),Protocol::Compatible,true,&stop,|_|{}).is_err());
    }
    #[test]fn hub_api_responses_tools_only_from_completed_output(){
        let created=json!({"type":"response.created","response":{"id":"resp_1"}});
        let added=json!({"type":"response.output_item.added","item":{"type":"function_call","call_id":"call_1","name":"lookup","arguments":""}});
        let item=json!({"type":"function_call","call_id":"call_1","name":"lookup","arguments":"{\"key\":\"value\"}","status":"completed"});
        let terminal=json!({"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[item]}});
        let wire=format!("data: {created}\n\ndata: {added}\n\ndata: {terminal}\n\n");
        let stop=AtomicBool::new(false);
        let out=parse_with_tools(wire.as_bytes(),Protocol::Openai,true,&stop,|_|{}).unwrap();
        assert_eq!(out.finish_reason.as_deref(),Some("tool_calls"));assert_eq!(out.calls[0].id,"call_1");assert_eq!(out.items[0],item);
        let truncated=format!("data: {created}\n\ndata: {added}\n\n");
        assert!(parse_with_tools(truncated.as_bytes(),Protocol::Openai,true,&stop,|_|{}).is_err());
        let incomplete=json!({"type":"response.incomplete","response":{"id":"resp_1","status":"incomplete","output":[item]}});
        let wire=format!("data: {created}\n\ndata: {incomplete}\n\n");
        let out=parse_with_tools(wire.as_bytes(),Protocol::Openai,true,&stop,|_|{}).unwrap();
        assert!(out.calls.is_empty());assert_ne!(out.finish_reason.as_deref(),Some("tool_calls"));
    }
    #[test]fn hub_api_stream_error_finish_is_not_a_successful_completion(){
        let mut out=Output::default();
        let data=json!({"choices":[{"index":0,"delta":{},"finish_reason":"error"}]});
        assert!(event(&data.to_string(),&mut out,false).is_err());
        assert_ne!(out.finish_reason.as_deref(),Some("stop"));
    }
    #[test]fn hub_api_stream_accepts_inert_post_terminal_usage_trailers(){
        let events=[
            json!({"choices":[{"index":0,"delta":{"reasoning_content":"think"}}]}),
            json!({"choices":[{"index":0,"delta":{"content":"LYRA_OK"},"finish_reason":"stop"}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
            json!({"choices":[{"index":0,"delta":{"content":"","reasoning_content":null,"tool_calls":[]},"finish_reason":null}],"usage":{"prompt_tokens":42,"completion_tokens":19,"total_tokens":61}}),
        ];
        let wire=events.iter().map(|v|format!("data: {v}\n\n")).collect::<String>()+"data: [DONE]\n\n";
        let out=parse(wire.as_bytes(),&AtomicBool::new(false),|_|{}).unwrap();
        assert_eq!(out.text,"LYRA_OK");assert_eq!(out.reasoning,"think");assert_eq!(out.finish_reason.as_deref(),Some("stop"));
        assert_eq!(out.usage.unwrap()["total_tokens"],61);
    }
    #[test]fn hub_api_stream_rejects_late_payload_and_conflicting_terminal(){
        let terminal=json!({"choices":[{"index":0,"delta":{"content":"done"},"finish_reason":"stop"}]});
        for late in [
            json!({"index":0,"delta":{"content":"late"}}),
            json!({"index":0,"delta":{"reasoning_content":"late"}}),
            json!({"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{}"}}]}}),
            json!({"index":0,"delta":{"function_call":{}}}),
            json!({"index":0,"delta":{"audio":{}}}),
            json!({"index":0,"delta":{},"finish_reason":"length"}),
            json!({"index":0,"delta":{},"finish_reason":"tool_calls"}),
            json!({"index":0,"delta":{},"message":{"content":"late"}}),
        ]{
            let wire=format!("data: {terminal}\n\ndata: {}\n\ndata: [DONE]\n\n",json!({"choices":[late]}));
            assert!(parse_with_tools(wire.as_bytes(),Protocol::Compatible,true,&AtomicBool::new(false),|_|{}).is_err());
        }
    }
    #[test]fn hub_api_stream_tool_terminal_trailer_never_changes_arguments(){
        let first=json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"lookup","arguments":"{}"}}]},"finish_reason":"tool_calls"}]});
        let empty=json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"total_tokens":10}});
        let wire=format!("data: {first}\n\ndata: {empty}\n\ndata: [DONE]\n\n");
        let out=parse_with_tools(wire.as_bytes(),Protocol::Compatible,true,&AtomicBool::new(false),|_|{}).unwrap();
        assert_eq!(out.calls.len(),1);assert_eq!(out.calls[0].arguments,"{}");
        let late=json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"x"}}]}}]});
        let wire=format!("data: {first}\n\ndata: {late}\n\ndata: [DONE]\n\n");
        assert!(parse_with_tools(wire.as_bytes(),Protocol::Compatible,true,&AtomicBool::new(false),|_|{}).is_err());
    }
    #[test]fn hub_api_stream_truncation_tools_and_cancellation(){
        let stop=AtomicBool::new(false);
        let wire=b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\n";
        let mut seen=String::new();assert!(parse(&wire[..],&stop,|o|seen=o.text.clone()).is_err());assert_eq!(seen,"partial");
        let tools=b"data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{}]}}]}\n\n";
        assert!(parse(&tools[..],&stop,|_|{}).is_err());
        assert!(parse(&vec![b'x';MAX_EVENT+1][..],&stop,|_|{}).is_err());
        stop.store(true,Ordering::Release);assert!(parse(&wire[..],&stop,|_|panic!("cancelled stream published")).is_err());
    }
}
