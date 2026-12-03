//! One exact pinned link per text generation. Never reconnect, retry a
//! submission or transfer its outstanding stream to a replacement epoch.
use std::{io::{self,Read},sync::atomic::{AtomicBool,Ordering},time::{Duration,Instant}};
use base64::{Engine as _,engine::general_purpose::STANDARD};
use lyra_protocol::client_link::{Handle,Outcome,Request,TextMessage};
use serde_json::Value;
use super::{api_catalog::Protocol,api_stream::{self,Output},node_access::Admission};

const LIMIT:Duration=Duration::from_secs(300);
fn invalid(s:impl Into<String>)->io::Error{io::Error::other(s.into())}
fn id()->io::Result<String>{
    let mut bytes=[0u8;16];getrandom::fill(&mut bytes).map_err(|e|invalid(e.to_string()))?;
    Ok(bytes.iter().map(|b|format!("{b:02x}")).collect())
}
struct Reader<'a>{
    handle:Handle,stream:String,runtime:tokio::runtime::Handle,
    admission:&'a Admission,stop:&'a AtomicBool,
    pending:std::io::Cursor<Vec<u8>>,ended:bool,deadline:Instant,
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
            if let Some(error)=value["error"].as_str(){return Err(invalid(error))}
            return Ok(None)
        }
        if value["pending"]==true{return Ok(None)}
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
            let deadline=Instant::now()+LIMIT;
            while !self.ended{
                if Instant::now()>=deadline{return Err(invalid("Compute cleanup timed out"))}
                self.poll()?;
                if !self.ended{std::thread::sleep(Duration::from_millis(100));}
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
            self.admission.check()?;
            if Instant::now()>=self.deadline{return Err(invalid("Compute generation deadline exceeded"))}
            let count=self.pending.read(buf)?;
            if count!=0||self.ended{return Ok(count)}
            if let Some(bytes)=self.poll()?{self.pending=std::io::Cursor::new(bytes);}
            else if !self.ended{std::thread::sleep(Duration::from_millis(100));}
        }
    }
}
pub(super) fn generate(handle:Handle,project:&str,model:&str,messages:&[Value],admission:&Admission,stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    admission.check()?;
    if stop.load(Ordering::Acquire){return Err(invalid("Generation stopped locally"))}
    let messages:Vec<TextMessage>=messages.iter().cloned().map(serde_json::from_value).collect::<Result<_,_>>()?;
    let stream=id()?;
    if !lyra_protocol::client_link::valid_text_request(&stream,project,model,&messages){return Err(invalid("Invalid paired text request"))}
    let mut reader=Reader{handle,stream,runtime:tokio::runtime::Handle::current(),admission,stop,pending:Default::default(),ended:false,deadline:Instant::now()+LIMIT};
    let start=reader.call(Request::TextStart{stream_id:reader.stream.clone(),project_id:project.into(),model:model.into(),messages});
    // An uncertain start must not leave a live remote stream behind.
    let response=match start{Ok(v)=>v,Err(e)=>{if *reader.handle.closed().borrow(){reader.handle.close();}return Err(e)}};
    if response["started"]!=true{reader.handle.close();return Err(invalid("Compute start not acknowledged"))}
    let result=api_stream::parse_with_tools(&mut reader,Protocol::Compatible,false,stop,publish);
    let cleanup=reader.settle();
    cleanup?;
    admission.check()?;
    result
}
