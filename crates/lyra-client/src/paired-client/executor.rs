//! One execution lifecycle for Client-owned assignments. The scheduler owns
//! dependencies and admission; adapters own submission, receipts and observation.
//! The existing durable receipt format is Compute-specific for now.
use std::{io,time::Duration};
use lyra_protocol::client_link::{Handle,Outcome,Request as Rpc};
use serde_json::{Value,json};
use super::task_queue::{Dispatch,Queue};

trait Adapter:Sync{
    async fn submit(&self,work:&Dispatch)->Result<Value,String>;
    async fn observe(&self,id:&str,project:u64,ids:&[u64],seconds:u64)->Result<Value,String>;
    async fn recover(&self,id:&str,project:u64,ids:&[u64])->Result<Value,String>;
}

/// Bind all calls to the original authorized connection epoch. Resolve the
/// handle again before AND after each call, including terminal observations.
/// A changed epoch is uncertainty, not a reason to submit again.
pub(super) struct Compute<F>{resolve:F,epoch:u64}

impl<F:Fn()->Option<Handle>+Sync> Compute<F>{
    pub(super) fn new(resolve:F)->Result<Self,String>{
        let epoch=resolve().ok_or("Original node and project mapping unavailable")?.local_epoch();
        Ok(Self{resolve,epoch})
    }
    fn handle(&self)->Result<Handle,String>{
        (self.resolve)().filter(|h|h.local_epoch()==self.epoch)
            .ok_or_else(||"Original node connection or project authorization changed; reconcile without replaying work".into())
    }
    async fn call(&self,message:Value)->Result<Value,String>{
        let handle=self.handle()?;
        let expected=message["id"].clone();
        let reply=tokio::spawn(async move{handle.call(Rpc::Mcp{message},Duration::from_secs(60)).await})
            .await.map_err(|_|"Remote call outcome unknown")?.map_err(|_|"Remote call outcome unknown")?;
        self.handle()?;
        let Outcome::Ok(reply)=reply else{return Err("Remote rejected assignment or outcome unavailable".into())};
        decode_reply(&reply,&expected)
    }
}
fn decode_reply(reply:&Value,expected:&Value)->Result<Value,String>{
    if reply["jsonrpc"]!="2.0"||reply["id"]!=*expected{return Err("Remote queue response identity mismatch".into())}
    if reply["result"]["isError"]==true||!reply["error"].is_null(){return Err("Remote tool rejected assignment; inspect original host before retrying".into())}
    reply["result"]["content"][0]["text"].as_str().and_then(|s|serde_json::from_str(s).ok()).ok_or_else(||"Invalid remote queue response".into())
}
fn original_ids(rows:&Value,project:u64)->Result<Vec<u64>,String>{
    let rows=rows.as_array().ok_or("Invalid remote task list")?;
    if rows.len()!=1||rows[0]["project_id"].as_u64()!=Some(project){return Err("Original single-task submission not found or ambiguous; do not replay".into())}
    Ok(vec![rows[0]["project_session_id"].as_u64().filter(|id|*id!=0).ok_or("Invalid original task ID")?])
}
fn request(id:&str,name:&str,args:Value)->Value{
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}})
}
fn submission(work:&Dispatch)->Value{
    let a=&work.assignment;
    let mut task=json!({"name":a.name,"model":a.model,"prompt":work.prompt,"node_id":"compute","parallel":false});
    if let Some(v)=&a.model_reason{task["model_reason"]=json!(v);}
    if let Some(v)=a.context_tokens{task["context_tokens"]=json!(v);}
    if let Some(v)=&a.role{task["role"]=json!(v);}
    if let Some(v)=&a.follow_up{task["follow_up"]=v.clone();}
    request(&work.id,"enqueue_project_tasks",json!({"project_id":work.remote_project_id,"batch_id":format!("client-{}",work.id),"tasks":[task]}))
}
impl<F:Fn()->Option<Handle>+Sync> Adapter for Compute<F>{
    async fn submit(&self,work:&Dispatch)->Result<Value,String>{
        let rows=self.call(submission(work)).await?;
        let ids=original_ids(&rows,work.remote_project_id)?;
        Ok(json!({"project_id":work.remote_project_id,"task_ids":ids,"reason":"timeout","tasks":rows}))
    }
    async fn observe(&self,id:&str,project:u64,ids:&[u64],seconds:u64)->Result<Value,String>{
        self.call(request(id,"await_project_tasks",json!({"project_id":project,"task_ids":ids,"timeout_seconds":seconds}))).await
    }
    async fn recover(&self,id:&str,project:u64,ids:&[u64])->Result<Value,String>{
        let ids=if ids.is_empty(){
            let rows=self.call(request(id,"get_project_tasks",json!({"project_id":project,"batch_id":format!("client-{id}")}))).await?;
            original_ids(&rows,project)?
        }else{ids.to_vec()};
        self.observe(id,project,&ids,1).await
    }
}
async fn drive(adapter:&impl Adapter,queue:&Queue,work:&Dispatch)->Result<(),String>{
    let mut outcome=adapter.submit(work).await?;
    loop{
        if queue.record(&work.id,outcome.clone()).map_err(|e|e.to_string())?{return Ok(())}
        let ids=outcome["task_ids"].as_array().ok_or("Missing remote IDs")?.iter().filter_map(Value::as_u64).collect::<Vec<_>>();
        outcome=adapter.observe(&work.id,work.remote_project_id,&ids,2).await?;
    }
}
pub(super) async fn execute<F:Fn()->Option<Handle>+Sync>(queue:&Queue,work:&Dispatch,resolve:F)->io::Result<()>{
    let result=match Compute::new(resolve){
        Ok(adapter)=>drive(&adapter,queue,work).await,
        Err(error)=>Err(error),
    };
    queue.clear_progress(&work.id);
    if let Err(error)=result{queue.unknown(&work.id,&error)?;}
    Ok(())
}
pub(super) async fn reconcile<F:Fn()->Option<Handle>+Sync>(queue:&Queue,id:&str,project:u64,ids:&[u64],resolve:F)->Result<Value,String>{
    let adapter=Compute::new(resolve)?;
    let outcome=adapter.recover(id,project,ids).await?;
    queue.record(id,outcome.clone()).map_err(|e|e.to_string())?;
    Ok(outcome)
}

/// API execution is local to the Client, so the durable assignment ID is
/// the receipt. A lost worker is uncertain; a joined worker cannot mutate
/// after it exits. No provider retry or substitute model is attempted.
pub(super) enum ExternalReservation{Api(super::api_catalog::Reservation),Webui(std::sync::Arc<super::webui_session::Reservation>)}
pub(super) async fn execute_pi(
    queue:std::sync::Arc<Queue>,projects:std::sync::Arc<super::projects::Live>,
    runtime:lyra_workspace::pi_runtime::Runtime,handle:Handle,work:super::task_queue::ApiDispatch,
)->io::Result<()>{
    use super::api_workspace::{Access,Scope,Mode};
    let id=work.id.clone();let node=work.assignment.node_id.clone();
    let queue_for_worker=queue.clone();
    let result=tokio::task::spawn_blocking(move||{
        // Never silently ignore old remote-only assignment options.
        if work.assignment.context_tokens.is_some()||work.assignment.follow_up.is_some(){
            return Err(io::Error::other("Client Pi currently uses Compute context settings and explicit graph dependencies; remove per-task context_tokens/follow_up"));
        }
        let mode=if work.assignment.role.as_deref()==Some("review"){Mode::Review}else{Mode::Work};
        let scope=Scope{project_id:work.client_project_id,mode};
        let access=Access::acquire_compute(&projects,&queue_for_worker,&work.assignment.node_id,&scope)?.with_role(work.assignment.role.as_deref());
        let stop=std::sync::atomic::AtomicBool::new(false);
        let mut prompt=work.prompt;
        prompt.push_str("\n\nReturn the final handoff with changed paths, actual checks and unresolved requirements. Report only checks actually performed using authorized tools.");
        let mut last_publish:Option<std::time::Instant>=None;let mut last_tools=Vec::new();
        access.run_pi(&runtime,handle,&scope.project_id,&work.assignment.model,&prompt,&stop,|part|{
            if last_tools!=part.tool_activity||last_publish.is_none_or(|last|last.elapsed()>=Duration::from_millis(150)){
                queue_for_worker.publish_api_progress(&work.id,&work.assignment.node_id,&part.text,&part.reasoning,&part.tool_activity);
                last_tools.clone_from(&part.tool_activity);last_publish=Some(std::time::Instant::now());
            }
        })
    }).await;
    finish_local(&queue,&id,&node,"pi",result)
}

pub(super) async fn execute_api(
    queue:std::sync::Arc<Queue>,projects:std::sync::Arc<super::projects::Live>,
    reservation:ExternalReservation,work:super::task_queue::ApiDispatch,
)->io::Result<()>{
    use super::api_workspace::{Access,Scope,Mode};
    let id=work.id.clone();let node=work.assignment.node_id.clone();
    let queue_for_worker=queue.clone();
    let result=tokio::task::spawn_blocking(move||{
        let mode=if work.assignment.role.as_deref()==Some("review"){Mode::Review}else{Mode::Work};
        let scope=Scope{project_id:work.client_project_id,mode};
        let access=Access::acquire_assignment(&projects,&queue_for_worker,&work.assignment.node_id,&scope)?.with_role(work.assignment.role.as_deref());
        let mut prompt=work.prompt;
        prompt.push_str("\n\nReturn a concise handoff: completed work, exact changed paths, actual checks, remaining blockers. Do not claim tests ran; this adapter has no native command capability.");
        let mut last_publish:Option<std::time::Instant>=None;
        let mut last_tools=Vec::new();
        let stop=std::sync::atomic::AtomicBool::new(false);
        let publish=|part:&super::api_stream::Output|{
                if last_tools!=part.tool_activity||last_publish.is_none_or(|last|last.elapsed()>=Duration::from_millis(150)){
                    queue_for_worker.publish_api_progress(&work.id,&work.assignment.node_id,&part.text,&part.reasoning,&part.tool_activity);
                    last_tools.clone_from(&part.tool_activity);
                    last_publish=Some(std::time::Instant::now());
                }
            };
        let output=match &reservation{
            ExternalReservation::Api(r)=>{
                let runtime=super::client_runtime::selected(&crate::data_directory())?;
                access.run_pi_target(&runtime,super::pi_broker::Target::Api(r.profile.clone()),&scope.project_id,&work.assignment.model,&prompt,&stop,publish)
            },
            ExternalReservation::Webui(r)=>{
                let runtime=super::client_runtime::selected(&crate::data_directory())?;
                let result=access.run_pi_target(&runtime,super::pi_broker::Target::Webui(r.clone()),&scope.project_id,&work.assignment.model,&prompt,&stop,publish);
                if result.as_ref().is_err()||result.as_ref().is_ok_and(|out|out.finish_reason.as_deref()!=Some("stop")){r.invalidate_work_model(&work.assignment.model);}
                result
            },
        }?;
        Ok::<_,io::Error>(output)
        // The reservation and workspace lease outlive the actual worker.
    }).await;
    finish_local(&queue,&id,&node,"api",result)
}

fn finish_local(queue:&Queue,id:&str,node:&str,adapter:&str,result:Result<io::Result<super::api_stream::Output>,tokio::task::JoinError>)->io::Result<()>{
    let recorded=match result{
        Ok(Ok(output))=>{
            let completed=output.finish_reason.as_deref()==Some("stop")&&output.worker_receipt.as_ref().is_some_and(|r|r["status"]=="completed")&&!output.text.trim().is_empty();
            let end=output.text.floor_char_boundary(output.text.len().min(24000));
            let mut handoff=json!({"adapter":adapter,"assignment_id":id,"text":&output.text[..end],"truncated":end<output.text.len(),"worker_receipt":output.worker_receipt,"usage":output.usage,"finish_reason":output.finish_reason});
            // Reasoning is optional and must not displace a valid handoff.
            if !output.reasoning.is_empty(){
                let end=output.reasoning.floor_char_boundary(output.reasoning.len().min(8000));
                handoff["reasoning"]=json!(&output.reasoning[..end]);
                if handoff.to_string().len()>65536{handoff.as_object_mut().expect("handoff object").remove("reasoning");}
            }
            queue.record_api(id,node,completed,handoff,(!completed).then(||"Client response incomplete; inspect changes before any new assignment".into()))
        },
        Ok(Err(error))=>queue.record_api(id,node,false,json!({"adapter":adapter,"assignment_id":id,"reason":"execution_failed"}),Some(format!("{error}; inspect project state, changes are not rolled back"))),
        Err(_)=>queue.unknown(id,"Client worker terminated unexpectedly; inspect local files before owner resolution. Do not replay."),
    };
    queue.clear_progress(id);
    recorded
}

#[cfg(test)]
mod tests{
    use super::*;
    use std::sync::atomic::{AtomicUsize,Ordering};
    struct Fake{calls:AtomicUsize,fail:bool}
    impl Adapter for Fake{
        async fn submit(&self,work:&Dispatch)->Result<Value,String>{
            assert_eq!(self.calls.fetch_add(1,Ordering::SeqCst),0);
            Ok(json!({"project_id":work.remote_project_id,"task_ids":[11],"reason":"timeout","tasks":[{"project_session_id":11,"status":"queued"}]}))
        }
        async fn observe(&self,_:&str,project:u64,ids:&[u64],_:u64)->Result<Value,String>{
            assert_eq!(ids,[11]);assert_eq!(self.calls.fetch_add(1,Ordering::SeqCst),1);
            if self.fail{return Err("lost observation".into())}
            Ok(json!({"project_id":project,"task_ids":[11],"reason":"completed","tasks":[{"project_session_id":11,"status":"completed"}]}))
        }
        async fn recover(&self,_:&str,_:u64,_:&[u64])->Result<Value,String>{panic!("driver must not recover automatically")}
    }
    #[tokio::test]
    async fn hub_executor_preserves_receipt_and_does_not_repeat_submission(){
        for fail in [false,true]{
            let d=tempfile::tempdir().unwrap();let queue=Queue::open(d.path()).unwrap();
            let p="a".repeat(32);let n=format!("pc:{}","b".repeat(64));
            let input=serde_json::from_value(json!({"client_project_id":p,"batch_id":"test","tasks":[{"key":"a","node_id":n,"name":"A","model":"test","prompt":"Implement"}]})).unwrap();
            queue.enqueue_allowed(input,|_|true).unwrap();
            let work=queue.claim_available(&n,&std::collections::BTreeMap::from([(p.clone(),7)]),|_,_|true).unwrap().unwrap();
            let adapter=Fake{calls:AtomicUsize::new(0),fail};
            if let Err(error)=drive(&adapter,&queue,&work).await{assert!(fail);queue.unknown(&work.id,&error).unwrap();}
            let row=&queue.snapshot(Some(&p),None,false)[0]["tasks"][0];
            assert_eq!(row["remote_task_ids"],json!([11]));assert_eq!(row["status"],if fail{"unknown"}else{"completed"});
            assert_eq!(adapter.calls.load(Ordering::SeqCst),2);
        }
    }
    #[test]fn hub_executor_rejects_mismatched_response_identity(){
        let reply=json!({"jsonrpc":"2.0","id":"a","result":{"content":[{"type":"text","text":"[]"}]}});
        assert_eq!(decode_reply(&reply,&json!("a")).unwrap(),json!([]));
        assert!(decode_reply(&reply,&json!("b")).is_err());
    }
}
