//! One bounded text stream per authenticated connection epoch. No Pi session,
//! workspace tool, arbitrary URL or project history is created on Compute.
use std::{sync::Arc,time::{Duration,Instant}};
use lyra_protocol::client_link::{Outcome,valid_inference_request};
use serde_json::{Value,json};
use base64::{Engine as _,engine::general_purpose::STANDARD};
use tokio::sync::{mpsc,watch};
use super::{App,compute_inference::{Broker,CHUNK,validate_body},context_policy::plan_context,providers::{ModelRef,Provider},inference_admission};
use crate::run::RunPhase;

enum Packet{Chunk(Vec<u8>),Recovery(&'static str),Terminal(Option<String>)}

pub(super) struct Stream{
    id:String,rx:mpsc::Receiver<Packet>,stop:watch::Sender<bool>,pending:Option<Packet>,
}
impl Stream{
    pub(super) fn start_inference(app:Arc<App>,id:String,project:String,model:String,context_tokens:u32,work:bool,thinking:Option<String>,mut body:Value,workers:&mut tokio::task::JoinSet<()>)->Result<Self,String>{
        if !valid_inference_request(&id,&project,&model,&body){return Err("Invalid client inference request".into())}
        // Validate function schemas, roles and media before reserving an engine.
        body["model"]=json!(model);
        body["stream"]=json!(true);
        validate_body(&body,&model)?;
        if !work && (body.get("tools").is_some_and(|tools|!tools.as_array().is_some_and(Vec::is_empty))||body["messages"].as_array().is_some_and(|messages|messages.iter().any(|m|matches!(m["role"].as_str(),Some("tool"|"function"))||m.get("tool_calls").is_some_and(|calls|!calls.is_null()&&!calls.as_array().is_some_and(Vec::is_empty))))){return Err("Text-only inference cannot use tools".into())}
        Self::start_body(app,id,model,body,context_tokens,work,thinking,workers)
    }
    fn start_body(app:Arc<App>,id:String,model:String,body:Value,expected:u32,work:bool,thinking:Option<String>,workers:&mut tokio::task::JoinSet<()>)->Result<Self,String>{
        let (tx,rx)=mpsc::channel(8);
        let (stop,mut cancelled)=watch::channel(false);
        workers.spawn(async move{
            let result=run(app,model,body,expected,work,thinking,&tx,&mut cancelled).await;
            // Terminal is published only after releasing the real engine
            // worker and its resource reservation.
            let terminal=Packet::Terminal(result.err());
            let _=tokio::time::timeout(Duration::from_secs(30),tx.send(terminal)).await;
        });
        Ok(Self{id,rx,stop,pending:None})
    }
    pub(super) fn validate_id(&self,id:&str)->Result<(),String>{
        if self.id!=id{return Err("Text stream identity mismatch".into())}
        Ok(())
    }
    // A single outstanding poll waits for data rather than sampling an empty
    // queue. recv is cancellation-safe when the epoch select handles other RPCs.
    pub(super) async fn poll_until(&mut self,deadline:tokio::time::Instant)->(Value,bool){
        let packet=match self.pending.take(){
            Some(packet)=>packet,
            None=>match tokio::time::timeout_at(deadline,self.rx.recv()).await{
                Ok(Some(packet))=>packet,
                Err(_)=>return (json!({"pending":true}),false),
                Ok(None)=>return (json!({"done":true,"error":"Text worker closed without terminal receipt"}),true),
            }
        };
        match packet{
            Packet::Terminal(error)=>match error{
                Some(error)=>(json!({"done":true,"error":error}),true),
                None=>(json!({"done":true}),true),
            },
            // Optional control metadata is not provider SSE. Older Clients
            // already understand pending=true and safely ignore the extra field.
            Packet::Recovery(status)=>(json!({"pending":true,"performance_recovery":status}),false),
            Packet::Chunk(mut bytes)=>{
                // Never wait to fill a batch. Drain only already-queued bytes
                // within the existing client chunk limit. Preserve a terminal
                // or oversized next chunk for the next poll, in exact order.
                while bytes.len()<CHUNK{
                    match self.rx.try_recv(){
                        Ok(Packet::Chunk(next)) if bytes.len()+next.len()<=CHUNK=>bytes.extend_from_slice(&next),
                        Ok(packet)=>{self.pending=Some(packet);break},
                        Err(_)=>break,
                    }
                }
                (json!({"chunk":STANDARD.encode(&bytes)}),false)
            }
        }
    }
    pub(super) fn stop(&self,id:&str)->Result<(),String>{
        self.validate_id(id)?;
        self.stop.send_replace(true);Ok(())
    }
}
impl Drop for Stream{fn drop(&mut self){self.stop.send_replace(true);}}

struct Admission{app:Arc<App>,id:u64,success:bool}
impl Drop for Admission{
    fn drop(&mut self){
        self.app.task.send_modify(|s|s.finish_delegation(self.id,self.success));
    }
}
async fn stopped(stop:&mut watch::Receiver<bool>){let _=stop.wait_for(|v|*v).await;}
async fn recovery_notice(tx:&mpsc::Sender<Packet>,stop:&mut watch::Receiver<bool>,status:&'static str)->bool{
    if *stop.borrow(){return false;}
    tokio::select!{
        result=tokio::time::timeout(Duration::from_secs(30),tx.send(Packet::Recovery(status)))=>matches!(result,Ok(Ok(()))),
        _=stopped(stop)=>false,
    }
}
// Plan against the same FIFO and admission lock used for actual generation.
// A plan is advisory, never a resource lease. Every subsequent round must
// independently pass admission with the exact same effective context.
pub(super) async fn plan(app:Arc<App>,model:String,work:bool,thinking:Option<String>,mut closed:watch::Receiver<bool>)->Result<Value,String>{
    let _admission=tokio::select!{
        result=inference_admission::acquire(&app)=>result?,
        _=stopped(&mut closed)=>return Err("Client disconnected".into()),
    };
    let (engine,manual,applied)=settings(&app,&model,work,thinking).await?;
    if *closed.borrow(){return Err("Client disconnected".into())}
    // Manual context negotiation is advisory and does not displace a warm
    // generator. Auto negotiation needs actual free memory, not a guess.
    if manual.is_none(){release_generator(&app).await?;}
    if *closed.borrow(){return Err("Client disconnected".into())}
    let selection=plan_context(&app,engine,&model,manual,1,1).await?.ok_or("No safe context available")?;
    let tokens=selection.tokens.ok_or(selection.reason)?;
    Ok(json!({"context_tokens":tokens,"source":selection.source,"reason":selection.reason,"thinking":applied}))
}
async fn release_generator(app:&Arc<App>)->Result<(),String>{
    let store=app.clone();
    if tokio::task::spawn_blocking(move||store.comfyui_service.release_generation_for_text()).await.map_err(|e|e.to_string())??{
        app.metrics.lock().await.invalidate();
    }
    Ok(())
}
async fn settings(app:&Arc<App>,requested:&str,work:bool,thinking:Option<String>)->Result<(Provider,Option<u32>,Option<crate::ollama::Think>),String>{
    if !app.project_models.mode().await.allows_model(requested){
        return Err("Model is outside the active Compute engine profile".into());
    }
    let store=app.clone();let model=requested.to_owned();
    tokio::task::spawn_blocking(move||{
        let engine=ModelRef::parse(&model)?.provider;
        if !engine.catalog(&store)?.contains(&model){return Err("Select an exact installed model".to_owned())}
        let worker=engine.pi(Some(&store))?;
        let (tokens,think,_)=engine.dispatch_settings(&store,&worker,&model,None,thinking.as_deref(),!work,true)?;
        Ok((engine,tokens,think))
    }).await.map_err(|_|"Model selection failed".to_owned())?
}
async fn run(app:Arc<App>,requested:String,mut body:Value,expected:u32,work:bool,thinking:Option<String>,tx:&mpsc::Sender<Packet>,stop:&mut watch::Receiver<bool>)->Result<(),String>{
    let started=Instant::now();
    let lock=tokio::select!{
        result=inference_admission::acquire(&app)=>result?,
        _=stopped(stop)=>return Ok(()),
    };
    let admission_ms=started.elapsed().as_millis();
    let phase=Instant::now();
    let (engine,manual,think)=settings(&app,&requested,work,thinking).await?;
    let settings_ms=phase.elapsed().as_millis();
    let phase=Instant::now();
    if *stop.borrow()||app.task.borrow().closed(){return Ok(())}
    release_generator(&app).await?;
    if *stop.borrow()||app.task.borrow().closed(){return Ok(())}
    let selection=plan_context(&app,engine,&requested,manual,1,1).await?
        .ok_or("No safe context available")?;
    let tokens=selection.tokens.ok_or(selection.reason)?;
    let context_ms=phase.elapsed().as_millis();
    if expected!=tokens{
        return Err(format!("Compute context changed to {tokens}; start a new Client Pi turn to negotiate context. No completion was submitted."));
    }
    if *stop.borrow()||app.task.borrow().closed(){return Ok(())}
    let mut id=None;
    app.task.send_if_modified(|s|{
        id=s.begin_delegation(&requested);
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
    let phase=Instant::now();
    let (mut provider,backend,performance)=tokio::task::spawn_blocking(move||{
        let (provider,reused)=if engine==Provider::RustingStrata{
            let provider=engine.pi(Some(&store))?;
            let reused=store.strata_models.prepare(&store,&provider,&model,tokens)?;
            (provider,reused)
        }else{(engine.prepare_worker(&store,&model,tokens)?,false)};
        let backend=ModelRef::parse(&model)?.backend_id(Some(tokens))?;
        let performance=if engine==Provider::RustingStrata{
            store.strata_models.performance_plan(&store,&provider,&model,tokens,reused)
        }else{None};
        Ok::<_,String>((provider,backend,performance))
    }).await.map_err(|_|"Model preparation failed".to_owned())??;
    let prepare_ms=phase.elapsed().as_millis();
    if *stop.borrow()||app.task.borrow().closed(){return Ok(())}
    if let Some((key,Some(incident)))=&performance{
        let key=key.clone();let incident=*incident;
        if !recovery_notice(tx,stop,"recovering").await{return Ok(())}
        let store=app.clone();let model=requested.clone();let worker=provider.clone();
        let cancelled=stop.clone();
        let recovered=tokio::task::spawn_blocking(move||{
            store.strata_models.recover_performance(&store,&worker,&model,tokens,||!*cancelled.borrow())
        }).await;
        app.metrics.lock().await.invalidate();
        let status=match recovered{
            Ok(Ok(true))=>{
                app.strata_models.performance_reloaded(&key,incident);
                "reloaded"
            },
            Ok(Ok(false))=>"skipped",
            Ok(Err(error))=>{
                eprintln!("Performance recovery failed: {error}");
                "failed"
            },
            Err(_)=>"failed",
        };
        lyra_protocol::client_connection::connection_log(&format!("compute: performance recovery {status}, baseline={:.1} observed={:.1}",incident.baseline,incident.observed.prefill));
        if !recovery_notice(tx,stop,status).await{return Ok(())}
        if *stop.borrow()||app.task.borrow().closed(){return Ok(())}
        if status!="reloaded"{
            // A failed or skipped unload is not proof of residency. Recheck
            // the selected runner using the regular admission path. The
            // actual completion has not been submitted, so no replay occurs.
            let store=app.clone();let model=requested.clone();
            provider=tokio::task::spawn_blocking(move||engine.prepare_worker(&store,&model,tokens))
                .await.map_err(|_|"Model preparation failed after recovery".to_owned())??;
        }
    }
    if *stop.borrow()||app.task.borrow().closed(){return Ok(())}
    let probe=if performance.is_some(){app.strata_models.performance_probe(&backend)}else{None};
    // Error diagnostics must also work when the performance watchdog is disabled.
    let failure_probe=if engine==Provider::RustingStrata{app.strata_models.performance_probe(&backend)}else{None};
    let mut broker=Broker::new(&provider,&backend)?;
    // The host alone resolves the backend ID and effective engine options.
    body["model"]=json!(backend);
    body["stream"]=json!(true);
    // Use the effective model setting, never a peer-provided provider option.
    if provider.token_limit=="minus-one"{body["max_tokens"]=json!(-1);}
    if let Some(think)=think{
        match (engine,think){
            (Provider::RustingStrata,crate::ollama::Think::Enabled(enabled))=>body["chat_template_kwargs"]=json!({"enable_thinking":enabled}),
            (Provider::RustingStrata,crate::ollama::Think::Level(level))=>body["reasoning_effort"]=json!(level),
            (Provider::Ollama,crate::ollama::Think::Enabled(true))=>body["reasoning_effort"]=json!("medium"),
            (Provider::Ollama,crate::ollama::Think::Enabled(false))=>body["reasoning_effort"]=json!("none"),
            (Provider::Ollama,crate::ollama::Think::Level(level))=>body["reasoning_effort"]=json!(level),
        }
    }
    app.task.send_modify(|s|{s.set_delegation_phase(id,RunPhase::AwaitingProvider);});
    let submitted=Instant::now();
    let mut first_chunk_ms=None;
    let result=async{
        let header=tokio::select!{result=broker.start(1,body)=>result?,_=stopped(stop)=>return Ok(false)};
        if header.status!=200||!header.content_type.split(';').next().is_some_and(|v|v.trim().eq_ignore_ascii_case("text/event-stream")){
            return Err("Local engine did not return a successful text stream".to_owned())
        }
        app.task.send_modify(|s|{s.set_delegation_phase(id,RunPhase::AwaitingFirstToken);});
        let mut encoded_bytes=0usize;
        loop{
            if app.task.borrow().closed(){return Ok(false)}
            let chunk=tokio::select!{result=broker.pull(Some(1))=>result?,_=stopped(stop)=>return Ok(false)};
            let Some(chunk)=chunk else{return Ok(true)};
            if first_chunk_ms.is_none(){
                first_chunk_ms=Some(submitted.elapsed().as_millis());
                app.task.send_modify(|s|{s.set_delegation_phase(id,RunPhase::Generating);});
            }
            // Preserve the original per-upstream-chunk encoded size budget.
            encoded_bytes=encoded_bytes.saturating_add(chunk.len().div_ceil(3)*4);
            if encoded_bytes>12*1024*1024{return Err("Local inference stream size limit reached".into())}
            // Bound backpressure: a disconnected or stalled reader cannot
            // leave a full buffer and a model reservation indefinitely.
            tokio::select!{
                result=tokio::time::timeout(Duration::from_secs(30),tx.send(Packet::Chunk(chunk)))=>{
                    if !matches!(result,Ok(Ok(()))){return Err("Text stream reader stopped consuming".into())}
                }
                _=stopped(stop)=>return Ok(false),
            }
        }
    }.await;
    app.task.send_modify(|s|{s.set_delegation_phase(id,RunPhase::Finishing);});
    let phase=Instant::now();
    let drained=broker.drain().await;
    lyra_protocol::client_connection::connection_log(&format!(
        "compute: inference round admission_ms={admission_ms} settings_ms={settings_ms} context_ms={context_ms} prepare_ms={prepare_ms} first_chunk_ms={first_chunk_ms:?} drain_ms={} total_ms={}",
        phase.elapsed().as_millis(),started.elapsed().as_millis()));
    // The engine may emit [DONE] before writing its detailed error to disk.
    // Read only after the upstream worker has exited, while holding admission.
    if drained.is_ok(){
        if let Some(probe)=failure_probe{
            if let Ok(Some(error))=tokio::task::spawn_blocking(move||probe.inference_error()).await{
                return Err(error);
            }
        }
    }
    reservation.success=matches!(&result,Ok(true))&&drained.is_ok();
    // Pi may acknowledge [DONE] before HTTP EOF; a matching complete local
    // log record, not the stop bit, establishes a usable measurement.
    if drained.is_ok()&&result.is_ok(){
        if let (Some((key,_)),Some(probe))=(performance,probe){
            let store=app.clone();
            if let Ok(Some(observation))=tokio::task::spawn_blocking(move||store.strata_models.performance_observe(&key,probe)).await{
                use super::rustingstrata::watchdog::Observation;
                let (status,incident)=match observation{
                    Observation::Degraded(v)=>("degraded",v),Observation::Verified(v)=>("verified",v),Observation::StillSlow(v)=>("still_slow",v),
                };
                let hardware=if status!="verified"{
                    tokio::time::timeout(Duration::from_secs(2),super::runtime::sample_metrics(&app,false)).await.ok().map(|m|m.hardware_summary())
                }else{None};
                lyra_protocol::client_connection::connection_log(&format!("compute: performance {status} baseline={:.1} prefill={:.1} decode={:.1} prompt={} cached={} hardware={}",incident.baseline,incident.observed.prefill,incident.observed.decode,incident.observed.prompt,incident.observed.cached,json!(hardware)));
            }
        }
    }
    drained?;
    result.map(|_|())
}

#[cfg(test)]
mod tests{
    use super::*;
    #[tokio::test]
    async fn long_poll_preserves_order_identity_and_terminal(){
        let (tx,rx)=mpsc::channel(8);
        let (stop,mut cancelled)=watch::channel(false);
        let mut stream=Stream{id:"stream".into(),rx,stop,pending:None};
        assert!(stream.validate_id("other").is_err());
        let deadline=tokio::time::Instant::now()+Duration::from_secs(2);
        // Cancelling an empty wait must not consume later stream bytes.
        assert!(tokio::time::timeout(Duration::from_millis(5),stream.poll_until(deadline)).await.is_err());
        tx.send(Packet::Chunk(b"first".to_vec())).await.unwrap();
        tx.send(Packet::Chunk(b"second".to_vec())).await.unwrap();
        tx.send(Packet::Terminal(None)).await.unwrap();
        assert_eq!(stream.poll_until(deadline).await,(json!({"chunk":STANDARD.encode(b"firstsecond")}),false));
        assert!(stream.stop("other").is_err());
        stream.stop("stream").unwrap();
        cancelled.changed().await.unwrap();
        assert!(*cancelled.borrow());
        assert_eq!(stream.poll_until(deadline).await,(json!({"done":true}),true));
    }

    #[tokio::test]
    async fn coalescing_respects_wire_limit_and_preserves_binary_tail_and_errors(){
        let (tx,rx)=mpsc::channel(8);
        let (stop,_)=watch::channel(false);
        let mut stream=Stream{id:"stream".into(),rx,stop,pending:None};
        let deadline=tokio::time::Instant::now()+Duration::from_secs(2);
        let full=vec![b'a';CHUNK-1];
        // A UTF-8 code point may span HTTP chunks. Preserve exact bytes.
        let first=vec![0xf0,0x9f];let second=vec![0x92,0xa1];
        tx.send(Packet::Chunk(full.clone())).await.unwrap();
        tx.send(Packet::Chunk(first.clone())).await.unwrap();
        tx.send(Packet::Chunk(second.clone())).await.unwrap();
        tx.send(Packet::Terminal(Some("provider error".into()))).await.unwrap();
        assert_eq!(stream.poll_until(deadline).await,(json!({"chunk":STANDARD.encode(full)}),false));
        assert_eq!(stream.poll_until(deadline).await,(json!({"chunk":STANDARD.encode([first,second].concat())}),false));
        assert_eq!(stream.poll_until(deadline).await,(json!({"done":true,"error":"provider error"}),true));
    }

    #[tokio::test]
    async fn recovery_notices_stay_out_of_provider_bytes_and_keep_order(){
        let (tx,rx)=mpsc::channel(8);let (stop,_)=watch::channel(false);
        let mut stream=Stream{id:"stream".into(),rx,stop,pending:None};
        let deadline=tokio::time::Instant::now()+Duration::from_secs(2);
        tx.send(Packet::Recovery("recovering")).await.unwrap();
        tx.send(Packet::Recovery("reloaded")).await.unwrap();
        tx.send(Packet::Chunk(b"data".to_vec())).await.unwrap();
        tx.send(Packet::Terminal(None)).await.unwrap();
        assert_eq!(stream.poll_until(deadline).await,(json!({"pending":true,"performance_recovery":"recovering"}),false));
        assert_eq!(stream.poll_until(deadline).await,(json!({"pending":true,"performance_recovery":"reloaded"}),false));
        assert_eq!(stream.poll_until(deadline).await,(json!({"chunk":STANDARD.encode(b"data")}),false));
        assert_eq!(stream.poll_until(deadline).await,(json!({"done":true}),true));
    }
    #[tokio::test]
    async fn isolated_chunk_does_not_wait_for_a_batch(){
        let (tx,rx)=mpsc::channel(8);
        let (stop,_)=watch::channel(false);
        let mut stream=Stream{id:"stream".into(),rx,stop,pending:None};
        tx.send(Packet::Chunk(vec![1,2,3])).await.unwrap();
        let reply=tokio::time::timeout(Duration::from_millis(50),stream.poll_until(tokio::time::Instant::now()+Duration::from_secs(1))).await.unwrap();
        assert_eq!(reply,(json!({"chunk":STANDARD.encode([1,2,3])}),false));
    }

    #[tokio::test]
    async fn empty_poll_times_out_and_disconnect_is_terminal(){
        let (tx,rx)=mpsc::channel(4);
        let (stop,_)=watch::channel(false);
        let mut stream=Stream{id:"stream".into(),rx,stop,pending:None};
        assert_eq!(stream.poll_until(tokio::time::Instant::now()).await,(json!({"pending":true}),false));
        drop(tx);
        let (value,terminal)=stream.poll_until(tokio::time::Instant::now()+Duration::from_secs(1)).await;
        assert!(terminal);
        assert!(value["error"].is_string());
    }
}

pub(super) fn response(result:Result<Value,String>)->Outcome{
    match result{Ok(value)=>Outcome::Ok(value),Err(error)=>Outcome::Error(error)}
}
