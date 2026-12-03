//! One bounded text stream per authenticated connection epoch. No Pi session,
//! workspace tool, arbitrary URL or project history is created on Compute.
use std::{sync::Arc,time::Duration};
use lyra_protocol::client_link::{Outcome,TextMessage,valid_text_request,valid_inference_request};
use serde_json::{Value,json};
use tokio::sync::{mpsc,watch};
use super::{App,compute_inference::{Broker,validate_body},context_policy::plan_context,providers::{ModelRef,Provider},projects};
use crate::run::{DelegationScope,RunPhase};

pub(super) struct Stream{
    id:String,rx:mpsc::Receiver<Value>,stop:watch::Sender<bool>,
}
impl Stream{
    pub(super) fn start(app:Arc<App>,id:String,project:String,model:String,messages:Vec<TextMessage>,workers:&mut tokio::task::JoinSet<()>)->Result<Self,String>{
        if !valid_text_request(&id,&project,&model,&messages){return Err("Invalid text request".into())}
        Self::start_body(app,id,project,model,json!({"messages":messages}),None,false,workers)
    }
    pub(super) fn start_inference(app:Arc<App>,id:String,project:String,model:String,context_tokens:u32,work:bool,body:Value,workers:&mut tokio::task::JoinSet<()>)->Result<Self,String>{
        if !valid_inference_request(&id,&project,&model,&body){return Err("Invalid client inference request".into())}
        // Validate function schemas, roles and media before reserving an engine.
        let mut checked=body.clone();
        checked["model"]=json!(model);
        checked["stream"]=json!(true);
        validate_body(&checked,&model)?;
        if !work && (body.get("tools").is_some_and(|tools|!tools.as_array().is_some_and(Vec::is_empty))||body["messages"].as_array().is_some_and(|messages|messages.iter().any(|m|matches!(m["role"].as_str(),Some("tool"|"function"))||m.get("tool_calls").is_some_and(|calls|!calls.is_null()&&!calls.as_array().is_some_and(Vec::is_empty))))){return Err("Text-only inference cannot use tools".into())}
        Self::start_body(app,id,project,model,body,Some(context_tokens),work,workers)
    }
    fn start_body(app:Arc<App>,id:String,project:String,model:String,body:Value,expected:Option<u32>,work:bool,workers:&mut tokio::task::JoinSet<()>)->Result<Self,String>{
        if !app.compute.as_ref().is_some_and(|c|c.roots.read().expect("compute roots").values().any(|r|r.id==project)){
            return Err("Project is not granted on this connection".into())
        }
        let (tx,rx)=mpsc::channel(4);
        let (stop,mut cancelled)=watch::channel(false);
        workers.spawn(async move{
            let result=run(app,model,body,expected,work,&tx,&mut cancelled).await;
            // Terminal is published only after releasing the real engine
            // worker and its resource reservation.
            let terminal=match result{
                Ok(())=>json!({"done":true}),
                Err(error)=>json!({"done":true,"error":error}),
            };
            let _=tokio::time::timeout(Duration::from_secs(30),tx.send(terminal)).await;
        });
        Ok(Self{id,rx,stop})
    }
    pub(super) fn poll(&mut self,id:&str)->Result<(Value,bool),String>{
        if self.id!=id{return Err("Text stream identity mismatch".into())}
        match self.rx.try_recv(){
            Ok(value)=>{let terminal=value["done"]==true;Ok((value,terminal))}
            Err(mpsc::error::TryRecvError::Empty)=>Ok((json!({"pending":true}),false)),
            Err(mpsc::error::TryRecvError::Disconnected)=>Ok((json!({"done":true,"error":"Text worker closed without terminal receipt"}),true)),
        }
    }
    pub(super) fn stop(&self,id:&str)->Result<(),String>{
        if self.id!=id{return Err("Text stream identity mismatch".into())}
        self.stop.send_replace(true);Ok(())
    }
}
impl Drop for Stream{fn drop(&mut self){self.stop.send_replace(true);}}

struct Admission{app:Arc<App>,id:u64,success:bool}
impl Drop for Admission{
    fn drop(&mut self){
        self.app.task.send_modify(|s|s.finish_delegation(self.id,self.success));
        self.app.fifo.wake();
    }
}
async fn stopped(stop:&mut watch::Receiver<bool>){let _=stop.wait_for(|v|*v).await;}
// Plan against the same FIFO and admission lock used for actual generation.
// A plan is advisory, never a resource lease. Every subsequent round must
// independently pass admission with the exact same effective context.
pub(super) async fn plan(app:Arc<App>,project:String,model:String,work:bool)->Result<Value,String>{
    if !app.compute.as_ref().is_some_and(|c|c.roots.read().expect("compute roots").values().any(|r|r.id==project)){
        return Err("Project is not granted on this connection".into())
    }
    let _admission=projects::queue::direct_admission(&app).await?;
    let (engine,manual,_)=settings(&app,&model,work).await?;
    let selection=plan_context(&app,engine,&model,manual,1,1).await?.ok_or("No safe context available")?;
    let tokens=selection.tokens.ok_or(selection.reason)?;
    Ok(json!({"context_tokens":tokens,"source":selection.source,"reason":selection.reason}))
}
async fn settings(app:&Arc<App>,requested:&str,work:bool)->Result<(Provider,Option<u32>,Option<crate::ollama::Think>),String>{
    let store=app.clone();let model=requested.to_owned();
    tokio::task::spawn_blocking(move||{
        let engine=ModelRef::parse(&model)?.provider;
        if !engine.catalog(&store)?.contains(&model){return Err("Select an exact installed model".to_owned())}
        let worker=engine.pi(Some(&store))?;
        let (tokens,think,_)=engine.dispatch_settings(&store,&worker,&model,None,!work,true)?;
        Ok((engine,tokens,think))
    }).await.map_err(|_|"Model selection failed".to_owned())?
}
async fn run(app:Arc<App>,requested:String,mut body:Value,expected:Option<u32>,work:bool,tx:&mpsc::Sender<Value>,stop:&mut watch::Receiver<bool>)->Result<(),String>{
    let lock=tokio::select!{
        result=projects::queue::direct_admission(&app)=>result?,
        _=stopped(stop)=>return Ok(()),
    };
    let (engine,manual,think)=settings(&app,&requested,work).await?;
    if *stop.borrow()||app.task.borrow().closed(){return Ok(())}
    let selection=plan_context(&app,engine,&requested,manual,1,1).await?
        .ok_or("No safe context available")?;
    let tokens=selection.tokens.ok_or(selection.reason)?;
    if expected.is_some_and(|expected|expected!=tokens){
        return Err(format!("Compute context changed to {tokens}; start a new Client Pi turn to negotiate context. No completion was submitted."));
    }
    if *stop.borrow()||app.task.borrow().closed(){return Ok(())}
    let mut id=None;
    app.task.send_if_modified(|s|{
        id=s.begin_delegation(&requested,DelegationScope::Project{session_id:None,work});
        if let Some(id)=id{
            s.set_delegation_context_tokens(id,Some(tokens));
            s.set_context_selection(id,tokens,selection.source,selection.reason);
        }
        id.is_some()
    });
    let mut reservation=Admission{app:app.clone(),id:id.ok_or("Compute is busy")?,success:false};
    drop(lock);
    let id=reservation.id;
    app.task.send_modify(|s|{s.set_delegation_phase(id,RunPhase::PreparingProvider);});
    let store=app.clone();let model=requested.clone();
    let (provider,backend)=tokio::task::spawn_blocking(move||{
        let provider=engine.prepare_worker(&store,&model,tokens)?;
        let backend=ModelRef::parse(&model)?.backend_id(Some(tokens))?;
        Ok::<_,String>((provider,backend))
    }).await.map_err(|_|"Model preparation failed".to_owned())??;
    if *stop.borrow()||app.task.borrow().closed(){return Ok(())}
    let mut broker=Broker::new(&provider,&backend)?;
    // The host alone resolves the backend ID and effective engine options.
    body["model"]=json!(backend);
    body["stream"]=json!(true);
    // Use the effective model setting, never a peer-provided provider option.
    if provider.token_limit=="minus-one"{body["max_tokens"]=json!(-1);}
    if let Some(think)=think{
        match (engine,think){
            (Provider::RustingStrata,crate::ollama::Think::Enabled(enabled))=>body["chat_template_kwargs"]=json!({"enable_thinking":enabled}),
            (Provider::RustingStrata,crate::ollama::Think::Level(_))=>{},
            (Provider::Ollama,crate::ollama::Think::Enabled(true))=>body["reasoning_effort"]=json!("medium"),
            (Provider::Ollama,crate::ollama::Think::Enabled(false))=>body["reasoning_effort"]=json!("none"),
            (Provider::Ollama,crate::ollama::Think::Level(level))=>body["reasoning_effort"]=json!(level),
        }
    }
    app.task.send_modify(|s|{s.set_delegation_phase(id,RunPhase::AwaitingProvider);});
    let result=async{
        let header=tokio::select!{result=broker.start(1,body)=>result?,_=stopped(stop)=>return Ok(false)};
        if header["status"]!=200||!header["content_type"].as_str().is_some_and(|s|s.split(';').next().is_some_and(|v|v.trim().eq_ignore_ascii_case("text/event-stream"))){
            return Err("Local engine did not return a successful text stream".to_owned())
        }
        app.task.send_modify(|s|{s.set_delegation_phase(id,RunPhase::AwaitingFirstToken);});
        let mut encoded_bytes=0usize;
        loop{
            if app.task.borrow().closed()||app.task.borrow().delegation_stopping(id){return Ok(false)}
            let value=tokio::select!{result=broker.pull(Some(1))=>result?,_=stopped(stop)=>return Ok(false)};
            if value["done"]==true{return Ok(true)}
            let chunk=value["chunk"].as_str().ok_or("Invalid local inference chunk")?;
            encoded_bytes=encoded_bytes.saturating_add(chunk.len());
            if encoded_bytes>12*1024*1024{return Err("Local inference stream size limit reached".into())}
            app.task.send_modify(|s|{s.set_delegation_phase(id,RunPhase::Generating);});
            // Bound backpressure: a disconnected or stalled reader cannot
            // leave a full buffer and a model reservation indefinitely.
            tokio::select!{
                result=tokio::time::timeout(Duration::from_secs(30),tx.send(value))=>{
                    if !matches!(result,Ok(Ok(()))){return Err("Text stream reader stopped consuming".into())}
                }
                _=stopped(stop)=>return Ok(false),
            }
        }
    }.await;
    app.task.send_modify(|s|{s.set_delegation_phase(id,RunPhase::Finishing);});
    let drained=broker.drain().await;
    reservation.success=matches!(&result,Ok(true))&&drained.is_ok();
    drained?;
    result.map(|_|())
}

pub(super) fn response(result:Result<Value,String>)->Outcome{
    match result{Ok(value)=>Outcome::Ok(value),Err(error)=>Outcome::Error(error)}
}
