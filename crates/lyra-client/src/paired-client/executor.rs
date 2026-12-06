//! Local Work execution. Every provider uses Client Pi and a durable Client receipt.
use std::{io,time::Duration};
use lyra_protocol::client_link::Handle;
use serde_json::json;
use super::task_queue::Queue;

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
    let stop=queue.stop_flag(&id)?;
    let queue_for_worker=queue.clone();
    let result=tokio::task::spawn_blocking(move||{
        if stop.load(std::sync::atomic::Ordering::Acquire){return Err(io::Error::other(super::pi_runner::SettledCancellation))}
        // Never silently ignore old remote-only assignment options.
        if work.assignment.context_tokens.is_some()||work.assignment.follow_up.is_some(){
            return Err(io::Error::other("Client Pi currently uses Compute context settings and explicit graph dependencies; remove per-task context_tokens/follow_up"));
        }
        let mode=if work.assignment.role.as_deref()==Some("review"){Mode::Review}else{Mode::Work};
        let scope=Scope{project_id:work.client_project_id,mode};
        let access=Access::acquire_compute(&projects,&queue_for_worker,&work.id,&work.assignment.node_id,&scope)?.with_role(work.assignment.role.as_deref()).with_group(queue_for_worker.clone(),&scope.project_id,work.group_id.clone());
        let prompt=work.prompt;
        let mut last_publish:Option<std::time::Instant>=None;let mut last_tools=Vec::new();let mut last_phase=None;let mut last_watchdog_active=false;let mut last_wire_count=0;
        let result=access.run_pi(&runtime,handle,&scope.project_id,&work.assignment.model,&prompt,work.assignment.thinking.clone(),&stop,|part|{
            if matches!(part.phase,Some("finishing"|"inference_idle_cleanup"|"loop_cleanup"))||last_phase!=part.phase||last_watchdog_active!=part.watchdog.is_some()||last_wire_count!=part.wire_file_previews.len()||last_tools!=part.tool_activity||last_publish.is_none_or(|last|last.elapsed()>=Duration::from_millis(150)){
                queue_for_worker.publish_work_preview(&work.id,&work.assignment.node_id,&part.text,&part.reasoning,&part.tool_activity,&part.preview_timeline(),part.phase,part.watchdog);
                last_tools.clone_from(&part.tool_activity);last_phase=part.phase;last_watchdog_active=part.watchdog.is_some();last_wire_count=part.wire_file_previews.len();last_publish=Some(std::time::Instant::now());
            }
        },|receipt,usage|queue_for_worker.record_finish_task_with_usage(&work.id,&work.assignment.node_id,"pi",receipt,usage));
        if let Ok(part)=&result{
            queue_for_worker.publish_work_preview(&work.id,&work.assignment.node_id,&part.text,&part.reasoning,&part.tool_activity,&part.preview_timeline(),part.phase,part.watchdog);
        }
        result
    }).await;
    finish_local(&queue,&id,&node,"pi",result)
}

pub(super) async fn execute_api(
    queue:std::sync::Arc<Queue>,projects:std::sync::Arc<super::projects::Live>,
    reservation:ExternalReservation,work:super::task_queue::ApiDispatch,
)->io::Result<()>{
    use super::api_workspace::{Access,Scope,Mode};
    let id=work.id.clone();let node=work.assignment.node_id.clone();
    let stop=queue.stop_flag(&id)?;
    let queue_for_worker=queue.clone();
    let result=tokio::task::spawn_blocking(move||{
        if stop.load(std::sync::atomic::Ordering::Acquire){return Err(io::Error::other(super::pi_runner::SettledCancellation))}
        let mode=if work.assignment.role.as_deref()==Some("review"){Mode::Review}else{Mode::Work};
        let scope=Scope{project_id:work.client_project_id,mode};
        let access=Access::acquire_assignment(&projects,&queue_for_worker,&work.id,&work.assignment.node_id,&scope)?.with_role(work.assignment.role.as_deref()).with_group(queue_for_worker.clone(),&scope.project_id,work.group_id.clone());
        let prompt=work.prompt;
        let mut last_publish:Option<std::time::Instant>=None;
        let mut last_tools=Vec::new();let mut last_phase=None;let mut last_watchdog_active=false;let mut last_wire_count=0;
        let publish=|part:&super::api_stream::Output|{
                if matches!(part.phase,Some("finishing"|"inference_idle_cleanup"|"loop_cleanup"))||last_phase!=part.phase||last_watchdog_active!=part.watchdog.is_some()||last_wire_count!=part.wire_file_previews.len()||last_tools!=part.tool_activity||last_publish.is_none_or(|last|last.elapsed()>=Duration::from_millis(150)){
                    queue_for_worker.publish_work_preview(&work.id,&work.assignment.node_id,&part.text,&part.reasoning,&part.tool_activity,&part.preview_timeline(),part.phase,part.watchdog);
                    last_tools.clone_from(&part.tool_activity);last_phase=part.phase;last_watchdog_active=part.watchdog.is_some();last_wire_count=part.wire_file_previews.len();
                    last_publish=Some(std::time::Instant::now());
                }
            };
        let output=match &reservation{
            ExternalReservation::Api(r)=>{
                let runtime=super::client_runtime::selected(&crate::data_directory())?;
                access.run_pi_target(&runtime,super::pi_broker::Target::Api(r.profile.clone()),&scope.project_id,&work.assignment.model,&prompt,None,&stop,publish,|receipt,usage|queue_for_worker.record_finish_task_with_usage(&work.id,&work.assignment.node_id,"api",receipt,usage))
            },
            ExternalReservation::Webui(r)=>{
                let runtime=super::client_runtime::selected(&crate::data_directory())?;
                // A failed task is not evidence that a previously verified
                // model lost its tool-calling capability. Preserve eligibility;
                // finish_local still handles uncertain outcomes and cancellation.
                access.run_pi_target(&runtime,super::pi_broker::Target::Webui(r.clone()),&scope.project_id,&work.assignment.model,&prompt,None,&stop,publish,|receipt,usage|queue_for_worker.record_finish_task_with_usage(&work.id,&work.assignment.node_id,"api",receipt,usage))
            },
        }?;
        queue_for_worker.publish_work_preview(&work.id,&work.assignment.node_id,&output.text,&output.reasoning,&output.tool_activity,&output.preview_timeline(),output.phase,output.watchdog);
        Ok::<_,io::Error>(output)
        // The reservation and workspace lease outlive the actual worker.
    }).await;
    finish_local(&queue,&id,&node,"api",result)
}

fn finish_local(queue:&Queue,id:&str,node:&str,adapter:&str,result:Result<io::Result<super::api_stream::Output>,tokio::task::JoinError>)->io::Result<()>{
    // A finish_task receipt is already durable. Only the optional UI report
    // may change now, even when Pi or the report inference fails.
    if queue.has_finish_task_receipt(id,node)?{
        let report=match result{
            Ok(Ok(output)) if output.finish_reason.as_deref()==Some("stop")=>Ok(output.text),
            Ok(Ok(output))=>Err(format!("Report incomplete: {}",output.finish_reason.as_deref().unwrap_or("missing stop reason"))),
            Ok(Err(error))=>Err(error.to_string()),
            Err(_)=>Err("Report worker terminated unexpectedly".into()),
        };
        let saved=queue.record_finish_report(id,node,report);
        queue.clear_progress(id);queue.clear_stop(id);
        // Report persistence is optional; the durable receipt remains valid.
        // Do not shut down the queue or reclassify the completed execution.
        if let Err(error)=saved{eprintln!("Could not save final report for {id}: {error}");}
        return Ok(())
    }
    // A failed receipt write may have reserved the report slot; do not leak it.
    queue.release_report_slot(id);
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
        // Once the worker starts, even an ordinary I/O error can follow
        // a committed mutation or owner-approved MCP side effect. Do not
        // release this assignment as a normal failed/retryable task.
        Ok(Err(error)) if super::pi_runner::settled_cancellation(&error)=>queue.record_cancelled(id,node),
        Ok(Err(error)) if super::pi_runner::settled_loop(&error)=>queue.record_api(id,node,false,json!({"adapter":adapter,"reason":"model_loop"}),Some(error.to_string())),
        Ok(Err(error)) if super::pi_runner::settled_tool_rejection(&error)=>queue.record_api(id,node,false,json!({"adapter":adapter,"reason":"invalid_tool_batch"}),Some(error.to_string())),
        Ok(Err(error)) if super::pi_runner::settled_worker_failure(&error)=>queue.record_api(id,node,false,json!({"adapter":adapter,"reason":"worker_failed"}),Some(error.to_string())),
        Ok(Err(error)) if super::pi_runner::settled_api_failure(&error)=>queue.record_api(id,node,false,json!({"adapter":adapter,"reason":"api_inference_failed"}),Some(error.to_string())),
        Ok(Err(error)) if super::pi_broker::settled_idle(&error)=>queue.record_api(id,node,false,json!({"adapter":adapter,"reason":"inference_idle"}),Some(error.to_string())),
        Ok(Err(error)) if super::pi_broker::settled_wire_limit(&error)=>queue.record_api(id,node,false,json!({"adapter":adapter,"reason":"inference_wire_limit"}),Some(error.to_string())),
        Ok(Err(error))=>queue.unknown(id,&format!("{error}; Client execution outcome is uncertain. Inspect project files and any tool effects before owner resolution. Do not replay.")),
        Err(error)=>{
            // Keep the outcome conservative; distinguish a Rust panic from
            // task cancellation without exposing arbitrary panic payloads.
            let cause=if error.is_panic(){"Client worker panicked (internal Rust error)"}else{"Client worker was cancelled unexpectedly"};
            lyra_protocol::client_connection::connection_log(&format!("client: {cause}; adapter={adapter}"));
            queue.unknown(id,&format!("{cause}; inspect local files and tool effects before owner resolution. Do not replay."))
        },
    };
    queue.clear_progress(id);
    if recorded.is_ok(){queue.clear_stop(id);}
    recorded
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn interrupted_worker_requires_owner_resolution_before_new_work(){
        let d=tempfile::tempdir().unwrap();let q=Queue::open(d.path()).unwrap();
        let p="a".repeat(32);let n=format!("pc:{}","b".repeat(64));
        let input=serde_json::from_value(json!({"client_project_id":p,"batch_id":"interrupted","tasks":[{"key":"a","node_id":n,"name":"A","model":"test","prompt":"Implement"}]})).unwrap();
        q.enqueue_allowed(input,|_|true).unwrap();
        let projects=std::collections::BTreeSet::from([p.clone()]);
        let models=["test".into()];
        let work=q.claim_pi(&n,&projects,&models,|_,_|true).unwrap().unwrap();
        finish_local(&q,&work.id,&n,"pi",Ok(Err(io::Error::other("Link lost after write")))).unwrap();
        assert_eq!(q.snapshot(Some(&p),None,false)[0]["tasks"][0]["status"],"unknown");
        let next=serde_json::from_value(json!({"client_project_id":p,"batch_id":"next","tasks":[{"key":"b","node_id":n,"name":"B","model":"test","prompt":"Continue"}]})).unwrap();
        q.enqueue_allowed(next,|_|true).unwrap();
        assert!(q.claim_pi(&n,&projects,&models,|_,_|true).unwrap().is_none());
        q.abandon_api(&work.id,|_|true).unwrap();
        assert!(q.claim_pi(&n,&projects,&models,|_,_|true).unwrap().is_some());
    }
    #[test]fn settled_api_failure_does_not_lock_project(){
        let d=tempfile::tempdir().unwrap();let q=Queue::open(d.path()).unwrap();
        let p="a".repeat(32);let n=format!("pc:{}","b".repeat(64));
        let input=serde_json::from_value(json!({"client_project_id":p,"batch_id":"api-failure","tasks":[{"key":"a","node_id":n,"name":"A","model":"test","prompt":"Implement"}]})).unwrap();
        q.enqueue_allowed(input,|_|true).unwrap();
        let projects=std::collections::BTreeSet::from([p.clone()]);
        let models=["test".into()];
        let work=q.claim_pi(&n,&projects,&models,|_,_|true).unwrap().unwrap();
        finish_local(&q,&work.id,&n,"api",Ok(Err(io::Error::other(super::super::pi_runner::SettledApiFailure("API connection lost".into()))))).unwrap();
        assert_eq!(q.snapshot(Some(&p),None,false)[0]["tasks"][0]["status"],"failed");
        let next=serde_json::from_value(json!({"client_project_id":p,"batch_id":"continue","tasks":[{"key":"b","node_id":n,"name":"B","model":"test","prompt":"Remaining work"}]})).unwrap();
        q.enqueue_allowed(next,|_|true).unwrap();
        assert!(q.claim_pi(&n,&projects,&models,|_,_|true).unwrap().is_some());
    }
    #[test]fn incomplete_read_only_worker_does_not_lock_project(){
        let d=tempfile::tempdir().unwrap();let q=Queue::open(d.path()).unwrap();
        let p="a".repeat(32);let n=format!("pc:{}","b".repeat(64));
        let input=serde_json::from_value(json!({"client_project_id":p,"batch_id":"read-only","tasks":[{"key":"a","node_id":n,"name":"A","model":"test","prompt":"Describe image"}]})).unwrap();
        q.enqueue_allowed(input,|_|true).unwrap();
        let projects=std::collections::BTreeSet::from([p.clone()]);
        let models=["test".into()];
        let work=q.claim_pi(&n,&projects,&models,|_,_|true).unwrap().unwrap();
        finish_local(&q,&work.id,&n,"pi",Ok(Err(io::Error::other(super::super::pi_runner::SettledWorkerFailure("Pi exited without a terminal agent outcome".into()))))).unwrap();
        assert_eq!(q.snapshot(Some(&p),None,false)[0]["tasks"][0]["status"],"failed");
        let next=serde_json::from_value(json!({"client_project_id":p,"batch_id":"next","tasks":[{"key":"b","node_id":n,"name":"B","model":"test","prompt":"Continue"}]})).unwrap();
        q.enqueue_allowed(next,|_|true).unwrap();
        assert!(q.claim_pi(&n,&projects,&models,|_,_|true).unwrap().is_some());
    }
    #[test]fn cancellation_receipt_requires_confirmed_cleanup(){
        for confirmed in [true,false]{
            let d=tempfile::tempdir().unwrap();let q=Queue::open(d.path()).unwrap();
            let p="a".repeat(32);let n=format!("pc:{}","b".repeat(64));
            let input=serde_json::from_value(json!({"client_project_id":p,"batch_id":"test","tasks":[{"key":"a","node_id":n,"name":"A","model":"test","prompt":"Implement"}]})).unwrap();
            q.enqueue_allowed(input,|_|true).unwrap();
            let work=q.claim_pi(&n,&std::collections::BTreeSet::from([p.clone()]),&["test".into()],|_,_|true).unwrap().unwrap();
            q.request_cancel(&work.id).unwrap();
            let error=if confirmed{io::Error::other(super::super::pi_runner::SettledCancellation)}else{io::Error::other("Unconfirmed cleanup")};
            finish_local(&q,&work.id,&n,"pi",Ok(Err(error))).unwrap();
            assert_eq!(q.snapshot(Some(&p),None,false)[0]["tasks"][0]["status"],if confirmed{"cancelled"}else{"unknown"});
        }
    }
    #[test]fn report_failure_cannot_downgrade_accepted_finish_task(){
        let d=tempfile::tempdir().unwrap();let q=Queue::open(d.path()).unwrap();
        let p="a".repeat(32);let n=format!("pc:{}","b".repeat(64));
        let input=serde_json::from_value(json!({"client_project_id":p,"batch_id":"report","tasks":[{"key":"a","node_id":n,"name":"A","model":"test","prompt":"Implement"}]})).unwrap();
        let initial=q.enqueue_allowed(input,|_|true).unwrap();
        let chat=initial["tasks"][0]["chat_id"].as_str().unwrap().to_owned();
        let work=q.claim_pi(&n,&std::collections::BTreeSet::from([p.clone()]),&["test".into()],|_,_|true).unwrap().unwrap();
        q.record_finish_task(&work.id,&n,"pi",&json!({"status":"completed","summary":"verified"})).unwrap();
        finish_local(&q,&work.id,&n,"pi",Ok(Err(io::Error::other("report disconnected")))).unwrap();
        assert_eq!(q.snapshot(Some(&p),None,false)[0]["tasks"][0]["status"],"completed");
        assert_eq!(q.read_chat(&p,Some(&chat)).unwrap()["turns"][0]["ui_summary"]["error"],"report disconnected");
        assert!(!q.scheduling_snapshot().0.contains_key(&n));
    }
    #[test]fn local_executor_requires_confirmed_completion(){
        let d=tempfile::tempdir().unwrap();let q=Queue::open(d.path()).unwrap();
        let p="a".repeat(32);let n=format!("pc:{}","b".repeat(64));
        let input=serde_json::from_value(json!({"client_project_id":p,"batch_id":"test","tasks":[{"key":"a","node_id":n,"name":"A","model":"test","prompt":"Implement"}]})).unwrap();
        q.enqueue_allowed(input,|_|true).unwrap();
        let work=q.claim_pi(&n,&std::collections::BTreeSet::from([p.clone()]),&["test".into()],|_,_|true).unwrap().unwrap();
        let mut output=super::super::api_stream::Output::default();
        output.text="unconfirmed".into();output.finish_reason=Some("stop".into());
        finish_local(&q,&work.id,&n,"pi",Ok(Ok(output))).unwrap();
        assert_eq!(q.snapshot(Some(&p),None,false)[0]["tasks"][0]["status"],"failed");
    }
}
