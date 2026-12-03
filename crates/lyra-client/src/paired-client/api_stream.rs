//! Text-only streaming transport. No tools or automatic retries.
use std::{io::{self,BufRead,BufReader,Read},sync::atomic::{AtomicBool,Ordering},time::Duration};
use serde::Serialize;
use serde_json::{Value,json};
use super::api_catalog::Profile;

const MAX_WIRE:u64=8*1024*1024;
const MAX_EVENT:usize=256*1024;
pub(super) const MAX_OUTPUT:usize=128*1024;
fn invalid(s:&str)->io::Error{io::Error::other(s)}
#[derive(Clone,Default,Serialize)]
pub(super) struct Output{
    pub text:String,
    pub reasoning:String,
    pub usage:Option<Value>,
    pub finish_reason:Option<String>,
}
fn append(target:&mut String,delta:&str)->io::Result<()>{
    if target.len().saturating_add(delta.len())>MAX_OUTPUT{return Err(invalid("API output limit reached"))}
    target.push_str(delta);Ok(())
}
fn cancelled(stop:&AtomicBool)->io::Result<()>{
    if stop.load(Ordering::Acquire){Err(invalid("Generation stopped locally"))}else{Ok(())}
}
fn event(data:&str,out:&mut Output)->io::Result<bool>{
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
    let delta=&choice["delta"];
    if !delta["tool_calls"].is_null()&&!delta["tool_calls"].as_array().is_some_and(Vec::is_empty)||!delta["function_call"].is_null(){
        return Err(invalid("Provider requested an unsupported tool call"))
    }
    if let Some(text)=delta["content"].as_str(){append(&mut out.text,text)?;}
    if let Some(text)=delta["reasoning_content"].as_str().or_else(||delta["reasoning"].as_str()){
        append(&mut out.reasoning,text)?;
    }
    if let Some(reason)=choice["finish_reason"].as_str(){
        if out.finish_reason.is_some(){return Err(invalid("Duplicate terminal API choice"))}
        out.finish_reason=Some(match reason{"stop"=>"stop","length"=>"length","content_filter"=>"content_filter","tool_calls"|"function_call"=>return Err(invalid("Provider requested an unsupported tool call")),_=>"other"}.into());
    }
    Ok(false)
}
fn parse(reader:impl Read,stop:&AtomicBool,mut publish:impl FnMut(&Output))->io::Result<Output>{
    let mut reader=BufReader::new(reader.take(MAX_WIRE+1));
    let mut out=Output::default();
    let mut data=String::new();
    let mut line=Vec::new();
    let mut bytes=0u64;
    let mut done=false;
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
                done=event(&data,&mut out)?;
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
    if !done&&out.finish_reason.is_none(){return Err(invalid("API stream ended without a terminal marker"))}
    if out.finish_reason.is_none(){out.finish_reason=Some("stop".into());}
    Ok(out)
}

pub(super) fn generate(p:&Profile,model:&str,messages:&[Value],stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    cancelled(stop)?;
    let agent=ureq::AgentBuilder::new().try_proxy_from_env(false).redirects(0)
        .timeout_connect(Duration::from_secs(8)).timeout_read(Duration::from_secs(30))
        .timeout_write(Duration::from_secs(15)).timeout(Duration::from_secs(300)).build();
    let mut req=agent.post(&format!("{}/chat/completions",p.base_url)).set("Accept","text/event-stream");
    if !p.api_key.is_empty(){req=req.set("Authorization",&format!("Bearer {}",p.api_key));}
    let res=match req.send_json(json!({"model":model,"messages":messages,"stream":true})){
        Ok(res) if res.status()==200=>res,
        Ok(res)=>return Err(io::Error::other(format!("API generation returned HTTP {}",res.status()))),
        Err(ureq::Error::Status(code,_))=>return Err(io::Error::other(format!("API generation returned HTTP {code}"))),
        Err(_)=>return Err(invalid("API generation failed (network, TLS or timeout)")),
    };
    if !res.header("Content-Type").is_some_and(|s|s.split(';').next().is_some_and(|t|t.trim().eq_ignore_ascii_case("text/event-stream"))){
        return Err(invalid("Provider did not return an SSE stream; no automatic fallback"))
    }
    parse(res.into_reader(),stop,publish)
}

#[cfg(test)]
mod tests{
    use super::*;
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
