//! One exact pinned link per text generation. Never reconnect, retry a
//! submission or transfer its outstanding stream to a replacement epoch.
use std::{io::{self,Read},sync::atomic::{AtomicBool,Ordering},time::{Duration,Instant}};
use base64::{Engine as _,engine::general_purpose::STANDARD};
use lyra_protocol::client_link::{Handle,Outcome,Request};
use serde_json::Value;

const CLEANUP_LIMIT:Duration=Duration::from_secs(300);
fn invalid(s:impl Into<String>)->io::Error{io::Error::other(s.into())}
fn id()->io::Result<String>{
    let mut bytes=[0u8;16];getrandom::fill(&mut bytes).map_err(|e|invalid(e.to_string()))?;
    Ok(bytes.iter().map(|b|format!("{b:02x}")).collect())
}
struct Reader<'a>{
    handle:Handle,stream:String,runtime:tokio::runtime::Handle,
    check:&'a dyn Fn()->io::Result<()>,stop:&'a AtomicBool,on_recovery:&'a dyn Fn(&str),
    pending:std::io::Cursor<Vec<u8>>,ended:bool,terminal_error:Option<String>,long_poll:bool,
}
impl Reader<'_>{
    fn call(&self,request:Request)->io::Result<Value>{
        match self.runtime.block_on(self.handle.call(request,Duration::from_secs(10)))?{
            Outcome::Ok(v)=>Ok(v),Outcome::Error(e)=>Err(invalid(e)),
        }
    }
    fn poll(&mut self)->io::Result<Option<Vec<u8>>>{
        let value=self.call(Request::TextPoll{stream_id:self.stream.clone()})?;
        if value["done"]==true{
            self.ended=true;
            if let Some(error)=value["error"].as_str(){self.terminal_error=Some(error.to_owned());return Err(invalid(error))}
            return Ok(None)
        }
        if value["pending"]==true{
            if let Some(status @ ("recovering"|"reloaded"|"failed"|"skipped"))=value["performance_recovery"].as_str(){
                (self.on_recovery)(status);
            }
            return Ok(None)
        }
        let chunk=value["chunk"].as_str().filter(|s|s.len()<=24*1024).ok_or_else(||invalid("Invalid Compute stream chunk"))?;
        let bytes=STANDARD.decode(chunk).map_err(|_|invalid("Invalid Compute stream encoding"))?;
        if bytes.is_empty()||bytes.len()>16*1024{return Err(invalid("Invalid Compute stream chunk size"))}
        Ok(Some(bytes))
    }
    fn settle(&mut self)->io::Result<()>{
        if self.ended{return Ok(())}
        // SSE may terminate before the HTTP reader exits. Ask the original
        // host to stop/drain, then wait for its terminal cleanup receipt.
        let result=(||{
            let reply=self.call(Request::TextStop{stream_id:self.stream.clone()})?;
            if reply["stopping"]!=true{return Err(invalid("Compute stop not acknowledged"))}
            let deadline=Instant::now()+CLEANUP_LIMIT;
            while !self.ended{
                if Instant::now()>=deadline{return Err(invalid("Compute cleanup timed out"))}
                // Drain buffered data immediately. Back off only for an
                // empty response (also compatible with older Compute builds).
                let chunk=self.poll()?;
                if chunk.is_none()&&!self.ended&&!self.long_poll{std::thread::sleep(Duration::from_millis(100));}
            }
            Ok(())
        })();
        if result.is_err()&&!self.ended{self.handle.close();}
        result
    }
}
impl Read for Reader<'_>{
    fn read(&mut self,buf:&mut [u8])->io::Result<usize>{
        if buf.is_empty(){return Ok(0)}
        loop{
            if self.stop.load(Ordering::Acquire){return Err(invalid("Generation stopped locally"))}
            (self.check)()?;
            let count=self.pending.read(buf)?;
            if count!=0||self.ended{return Ok(count)}
            if let Some(bytes)=self.poll()?{self.pending=std::io::Cursor::new(bytes);}
            else if !self.ended&&!self.long_poll{std::thread::sleep(Duration::from_millis(100));}
        }
    }
}
/// Raw SSE bridge for the client agent. Preserve tool-call deltas and usage
/// exactly; Pi, not Compute, will own the completion and tool loop.
pub(super) fn inference_stream<T>(handle:Handle,project:&str,model:&str,context_tokens:u32,work:bool,thinking:Option<String>,body:Value,check:&dyn Fn()->io::Result<()>,stop:&AtomicBool,on_recovery:&dyn Fn(&str),consume:impl FnOnce(&mut dyn Read)->io::Result<T>)->io::Result<T>{
    let stream=id()?;
    if !lyra_protocol::client_link::valid_inference_request(&stream,project,model,&body){return Err(invalid("Invalid client inference request"))}
    let request=Request::InferenceStart{stream_id:stream.clone(),project_id:project.into(),model:model.into(),context_tokens,work,body,thinking};
    with_stream(handle,stream,request,check,stop,on_recovery,|reader|consume(reader))
}
fn with_stream<T>(handle:Handle,stream:String,request:Request,check:&dyn Fn()->io::Result<()>,stop:&AtomicBool,on_recovery:&dyn Fn(&str),consume:impl FnOnce(&mut Reader<'_>)->io::Result<T>)->io::Result<T>{
    check()?;
    if stop.load(Ordering::Acquire){return Err(invalid("Generation stopped locally"))}
    let mut reader=Reader{handle,stream,runtime:tokio::runtime::Handle::current(),check,stop,on_recovery,pending:Default::default(),ended:false,terminal_error:None,long_poll:false};
    let start=reader.call(request);
    // An uncertain start must not leave a live remote stream behind.
    let response=match start{
        Ok(v)=>v,
        Err(e)=>{
            // A timeout or lost acknowledgement does not prove that the
            // host rejected the start. Close this exact authenticated
            // epoch so its stream is stopped and physical admission drains.
            reader.handle.close();
            return Err(e)
        }
    };
    if response["started"]!=true{reader.handle.close();return Err(invalid("Compute start not acknowledged"))}
    // Old Compute returns immediately on an empty poll; keep the legacy
    // backoff for that case. New Compute already waits on its receiver.
    reader.long_poll=response["poll_wait_ms"].as_u64().is_some_and(|ms|(100..=1000).contains(&ms));
    let result=consume(&mut reader);
    let cleanup=reader.settle();
    cleanup?;
    check()?;
    if let Some(error)=reader.terminal_error{return Err(invalid(error))}
    result
}

#[cfg(test)]
mod tests{
    use super::*;
    use lyra_protocol::client_link::{Link,Role};
    use serde_json::json;
    use super::super::{api_catalog::Protocol,api_stream};
    #[tokio::test]
    async fn hub_compute_text_streams_over_exact_link_and_waits_for_cleanup(){
        let (client,host)=tokio::io::duplex(128*1024);
        let client=Link::start(Role::Client,client);
        let mut host=Link::start(Role::Compute,host);
        let worker=tokio::spawn(async move{
            let (request,reply)=host.recv().await.unwrap().into_parts();
            let Request::InferenceStart{stream_id,project_id,model,context_tokens,work,body,thinking}=request else{panic!("expected inference start")};
            assert_eq!(project_id,"a".repeat(32));assert_eq!(model,"rustingstrata::example");
            assert_eq!(context_tokens,8192);assert!(!work);assert_eq!(thinking.as_deref(),Some("low"));assert_eq!(body["messages"][0]["content"],"Question");
            reply.send(Outcome::Ok(json!({"started":true,"poll_wait_ms":250}))).unwrap();
            for status in ["recovering","reloaded"]{
                let (request,reply)=host.recv().await.unwrap().into_parts();
                assert!(matches!(request,Request::TextPoll{stream_id:ref id} if id==&stream_id));
                reply.send(Outcome::Ok(json!({"pending":true,"performance_recovery":status}))).unwrap();
            }
            let parts=[
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Part \"}}]}\n\n",
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"two\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
            ];
            for part in parts{
                let (request,reply)=host.recv().await.unwrap().into_parts();
                assert!(matches!(request,Request::TextPoll{stream_id:ref id} if id==&stream_id));
                reply.send(Outcome::Ok(json!({"chunk":STANDARD.encode(part)}))).unwrap();
            }
            let (request,reply)=host.recv().await.unwrap().into_parts();
            assert!(matches!(request,Request::TextStop{stream_id:ref id} if id==&stream_id));
            reply.send(Outcome::Ok(json!({"stopping":true}))).unwrap();
            let (request,reply)=host.recv().await.unwrap().into_parts();
            assert!(matches!(request,Request::TextPoll{stream_id:ref id} if id==&stream_id));
            reply.send(Outcome::Ok(json!({"pending":true}))).unwrap();
            let (request,reply)=host.recv().await.unwrap().into_parts();
            assert!(matches!(request,Request::TextPoll{stream_id:ref id} if id==&stream_id));
            reply.send(Outcome::Ok(json!({"done":true}))).unwrap();
            // The link must remain alive until its final frame is delivered.
            let _=host.recv().await;
        });
        let handle=client.handle();
        let out=tokio::time::timeout(Duration::from_secs(8),tokio::task::spawn_blocking(move||{
            let mut saw_partial=false;
            let notices=std::cell::RefCell::new(Vec::new());
            let stop=AtomicBool::new(false);
            let out=inference_stream(handle,&"a".repeat(32),"rustingstrata::example",8192,false,Some("low".into()),json!({"messages":[{"role":"user","content":"Question"}]}),&||Ok(()),&stop,&|status|notices.borrow_mut().push(status.to_owned()),|reader|{
                api_stream::parse_with_tools(reader,Protocol::Compatible,false,&stop,|out|{if out.text=="Part "{saw_partial=true;}})
            }).unwrap();
            assert!(saw_partial);
            assert_eq!(notices.into_inner(),vec!["recovering".to_owned(),"reloaded".to_owned()]);out
        })).await.unwrap().unwrap();
        assert_eq!(out.text,"Part two");assert_eq!(out.finish_reason.as_deref(),Some("stop"));
        drop(client);worker.await.unwrap();
    }
}
