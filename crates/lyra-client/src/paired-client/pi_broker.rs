//! Client side of Pi's private inference RPC. The model and link are
//! immutable for the lifetime of a run; the child supplies only completion
//! data. This module does not grant filesystem or network access to Pi.
use std::{io, sync::{Arc,atomic::{AtomicBool,Ordering}}};
use base64::{Engine as _,engine::general_purpose::STANDARD};
use lyra_protocol::client_link::Handle;
use serde_json::{Value,json};
use tokio::{sync::{mpsc,oneshot},task::JoinHandle};
use super::{compute_text,api_stream,api_catalog::{Profile,Protocol}};

pub(super) const BASE_URL:&str="http://lyra-inference.invalid/v1";
pub(super) const TOKEN:&str="lyra-client-broker";

fn invalid(message:impl Into<String>)->io::Error{io::Error::other(message.into())}
type Check=Arc<dyn Fn()->io::Result<()>+Send+Sync>;

/// Pi's SDK produces a complete OpenAI request. Only the exact admitted
/// model and streaming mode are accepted. Provider settings are not
/// forwarded: the authenticated Compute resolves them itself.
fn completion_body(body:Value,model:&str)->io::Result<Value>{
    let mut fields=body.as_object().cloned().ok_or_else(||invalid("Invalid Pi completion body"))?;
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
        "chat_template_kwargs","thinking","enable_thinking","thinking_budget"]{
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
    Compatible(Profile),
}
impl Target{
    pub(super) fn provider(&self,model:&str)->&'static str{
        match self{
            Self::Compute(_) if model.starts_with("rustingstrata::")=>"rustingstrata",
            Self::Compute(_)=>"ollama",
            Self::Compatible(_)=>"lyra-compatible",
        }
    }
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
    Ok(body)
}

fn relay_compatible(profile:Profile,model:&str,body:Value,check:&dyn Fn()->io::Result<()>,stop:&AtomicBool,
    consume:impl FnOnce(&mut dyn io::Read)->io::Result<()>)->io::Result<()>{
    check()?;
    let body=compatible_body(&profile,model,body)?;
    let mut reader=api_stream::open_sse(&format!("{}/chat/completions",profile.base_url),&profile.api_key,body,stop)?;
    check()?;
    consume(&mut reader)?;
    check()
}
struct Active{
    id:u64,stop:Arc<AtomicBool>,chunks:mpsc::Receiver<Value>,worker:JoinHandle<io::Result<()>>,
}
pub(super) struct Broker{
    target:Target,project:String,model:String,context_tokens:u32,work:bool,check:Check,last_id:u64,active:Option<Active>,failed:bool,
}
impl Broker{
    pub(super) fn new(target:Target,project:String,model:String,context_tokens:u32,work:bool,check:Check)->Self{
        Self{target,project,model,context_tokens,work,check,last_id:0,active:None,failed:false}
    }

    /// Same private stdio record format as the existing Pi preload. The
    /// caller must route only lyra_inference_request events here.
    pub(super) async fn handle(&mut self,event:&Value)->io::Result<Value>{
        if event["type"]!="lyra_inference_request"{return Err(invalid("Invalid Pi inference record"))}
        let id=event["id"].as_u64().filter(|id|*id>self.last_id)
            .ok_or_else(||invalid("Pi inference IDs must increase"))?;
        self.last_id=id;
        let result=match event["operation"].as_str(){
            Some("start")=>self.start(id,event["body"].clone()).await,
            Some("pull")=>self.pull(event["request"].as_u64()).await,
            Some("cancel")=>self.cancel(event["request"].as_u64()).await,
            _=>Err(invalid("Unknown Pi inference operation")),
        };
        if result.is_err(){self.failed=true;}
        Ok(match result{
            Ok(result)=>json!({"type":"lyra_inference_reply","id":id,"ok":true,"result":result}),
            Err(error)=>json!({"type":"lyra_inference_reply","id":id,"ok":false,"error":error.to_string()}),
        })
    }

    async fn start(&mut self,id:u64,body:Value)->io::Result<Value>{
        if self.failed{return Err(invalid("Previous inference failed; do not retry automatically"))}
        if self.active.is_some(){return Err(invalid("Finish or cancel the previous Pi completion"))}
        (self.check)()?;
        let mut body=completion_body(body,&self.model)?;
        if !self.work{
            if body.get("tools").is_some_and(|tools|!tools.as_array().is_some_and(Vec::is_empty)){
                return Err(invalid("Text-only Pi cannot advertise function tools"))
            }
            if let Some(fields)=body.as_object_mut(){fields.remove("tools");fields.remove("tool_choice");fields.remove("parallel_tool_calls");}
        }
        let target=self.target.clone();let project=self.project.clone();let model=self.model.clone();
        let check=self.check.clone();let context_tokens=self.context_tokens;let work=self.work;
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
                    if total>8*1024*1024{return Err(invalid("Pi inference stream exceeds 8 MiB"))}
                    check()?;
                    if tx.blocking_send(json!({"chunk":STANDARD.encode(&bytes[..n])})).is_err(){
                        return Ok(());
                    }
                }
            };
            let result=match target{
                Target::Compute(handle)=>compute_text::inference_stream(handle,&project,&model,context_tokens,work,body,&*check,&cancelled,consume),
                Target::Compatible(profile)=>relay_compatible(profile,&model,body,&*check,&cancelled,consume),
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
        self.active=Some(Active{id,stop,chunks,worker});
        if ready.await.is_err(){
            let active=self.active.take().expect("active Pi inference");
            drop(active.chunks);
            active.worker.await.map_err(|_|invalid("Pi inference worker failed"))??;
            return Err(invalid("Selected inference transport did not accept Pi completion"));
        }
        Ok(json!({"status":200,"content_type":"text/event-stream"}))
    }

    async fn pull(&mut self,id:Option<u64>)->io::Result<Value>{
        let active=self.active.as_mut().filter(|a|Some(a.id)==id)
            .ok_or_else(||invalid("Pi completion identity mismatch"))?;
        let value=active.chunks.recv().await;
        if let Some(value)=value{
            if value["done"]==true||value["error"].is_string(){
                let active=self.active.take().expect("active Pi inference");
                drop(active.chunks);
                active.worker.await.map_err(|_|invalid("Pi inference worker failed"))??;
            }
            return Ok(value);
        }
        let active=self.active.take().expect("active Pi inference");
        active.worker.await.map_err(|_|invalid("Pi inference worker failed"))??;
        Err(invalid("Pi inference ended without a terminal receipt"))
    }

    async fn cancel(&mut self,id:Option<u64>)->io::Result<Value>{
        if self.active.is_none(){return Ok(json!({"done":true}))}
        if self.active.as_ref().is_none_or(|a|Some(a.id)!=id){
            return Err(invalid("Pi completion identity mismatch"));
        }
        self.drain().await?;
        Ok(json!({"done":true}))
    }

    pub(super) async fn drain(&mut self)->io::Result<()>{
        if let Some(active)=self.active.take(){
            active.stop.store(true,Ordering::Release);
            drop(active.chunks);
            // Keep the worker until cleanup is confirmed; no replay.
            active.worker.await.map_err(|_|invalid("Pi inference worker failed"))??;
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
    #[test]fn compatible_transport_pins_model_and_does_not_accept_responses_profiles(){
        let mut profile:Profile=serde_json::from_value(json!({"id":"a".repeat(32),"name":"test","base_url":"https://example.com/v1","api_key":"secret","protocol":"compatible"})).unwrap();
        let body=completion_body(json!({"model":"vendor/model","stream":true,"messages":[{"role":"user","content":"hello"}],
            "tools":[{"type":"function","function":{"name":"read","parameters":{"type":"object"}}}],"parallel_tool_calls":true}),"vendor/model").unwrap();
        let result=compatible_body(&profile,"vendor/model",body.clone()).unwrap();
        assert_eq!(result["model"],"vendor/model");assert_eq!(result["stream"],true);assert_eq!(result["parallel_tool_calls"],false);
        assert!(result.get("api_key").is_none());assert!(result.get("base_url").is_none());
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
            let Request::InferenceStart{stream_id,project_id,model,context_tokens,work,body}=request else{panic!("expected inference start")};
            assert_eq!(project_id,"a".repeat(32));assert_eq!(model,"ollama::example");
            assert_eq!(body["messages"][0]["content"],"Question");assert_eq!(context_tokens,8192);assert!(!work);
            reply.send(Outcome::Ok(json!({"started":true}))).unwrap();
            let (request,reply)=host.recv().await.unwrap().into_parts();
            assert!(matches!(request,Request::TextPoll{stream_id:ref id} if id==&stream_id));
            reply.send(Outcome::Ok(json!({"chunk":STANDARD.encode(b"data: tool-delta\n\n")}))).unwrap();
            let (request,reply)=host.recv().await.unwrap().into_parts();
            assert!(matches!(request,Request::TextPoll{stream_id:ref id} if id==&stream_id));
            reply.send(Outcome::Ok(json!({"done":true}))).unwrap();
            let _=host.recv().await;
        });
        let mut broker=Broker::new(Target::Compute(client.handle()),"a".repeat(32),"ollama::example".into(),8192,false,Arc::new(||Ok(())));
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
