//! Client-owned protected Pi text session. Its only inference capability is
//! the pinned Compute broker; it receives no workspace paths, native tools,
//! credentials or network access. Work dispatch will attach guarded tools
//! separately, not relax this launch boundary.
use std::{fs,io,path::{Path,PathBuf},sync::{Arc,atomic::{AtomicBool,Ordering}},time::Duration};
use lyra_protocol::client_link::{Handle,Request,Outcome};
use lyra_workspace::{pi_runtime::{Runtime,Run,COMMAND_EXTENSION,PROVIDER_REQUEST,CODE_MODE_GUIDANCE},pi_process::{Process,rpc_send}};
use serde_json::{Value,json};
use super::{api_stream::{Output,MAX_OUTPUT},pi_broker::{self,Broker,Target}};
type Check=Arc<dyn Fn()->io::Result<()>+Send+Sync>;
fn invalid(message:impl Into<String>)->io::Error{io::Error::other(message.into())}

struct Prepared{
    _stage:tempfile::TempDir,stage:PathBuf,cwd:PathBuf,config:PathBuf,extension:PathBuf,system:PathBuf,
    provider:&'static str,model:String,
}
#[derive(Clone,Copy,Default)]
pub(super) struct Capabilities{pub work:bool,pub review:bool,pub mcp:bool,pub native_checks:bool}
impl Prepared{
    fn new(provider:&'static str,model:&str,context_tokens:u32,instructions:&str)->io::Result<Self>{
        if model.trim().is_empty()||model.len()>512||model.chars().any(char::is_control)
            ||context_tokens<1024||instructions.len()>128*1024{
            return Err(invalid("Invalid local Pi session configuration"));
        }
        let stage=tempfile::Builder::new().prefix("lyra-pi-project-").tempdir()?;
        let root=stage.path().canonicalize()?;
        let cwd=root.join("empty");
        let config=root.join("config");
        fs::create_dir(&cwd)?;fs::create_dir(&config)?;
        let api=if provider=="lyra-responses"{"openai-responses"}else{"openai-completions"};
        let mut spec=json!({"baseUrl":pi_broker::BASE_URL,"api":api,
            "apiKey":pi_broker::TOKEN,"models":[{"id":model,"name":model,"contextWindow":context_tokens}]});
        if provider=="rustingstrata"{
            spec["compat"]=json!({"supportsDeveloperRole":false,"supportsStore":false});
        }
        fs::write(config.join("models.json"),serde_json::to_vec(&json!({"providers":{(provider):spec}}))?)?;
        fs::write(config.join("settings.json"),serde_json::to_vec(&json!({"compaction":{
            "reserveTokens":(context_tokens/4).min(16_384),"keepRecentTokens":(context_tokens/2).min(20_000)
        }}))?)?;
        let extension=root.join("commands.ts");
        fs::write(&extension,format!("{COMMAND_EXTENSION}\n{PROVIDER_REQUEST}\n{CODE_MODE_GUIDANCE}"))?;
        let system=root.join("system.md");
        fs::write(&system,instructions)?;
        Ok(Self{_stage:stage,stage:root,cwd,config,extension,system,provider,model:model.into()})
    }
    fn spawn<'a>(&self,runtime:&'a Runtime,history:Option<&Path>,cap:Capabilities)->io::Result<(Run<'a>,Process)>{
        let run=Run::new(runtime,&self.stage,&self.cwd,history)?;
        let mut command=run.command();
        command.current_dir(&self.cwd)
            .env("PI_CODING_AGENT_DIR",&self.config)
            .env("LYRA_PI_REMOTE_WORKSPACE","1")
            .env("LYRA_PI_BROKER_PROVIDER",self.provider)
            .env("LYRA_PI_TEXT_ONLY",if cap.work{"0"}else{"1"})
            .env("LYRA_PI_REVIEW",if cap.review{"1"}else{"0"})
            .env("LYRA_PI_CLIENT_SKILLS",if cap.work{"1"}else{"0"})
            .env("LYRA_PI_CLIENT_MCP",if cap.mcp&&!cap.review{"1"}else{"0"})
            .env("LYRA_PI_NATIVE_CHECKS",if cap.work&&cap.native_checks{"1"}else{"0"})
            .env("LYRA_PI_NATIVE_BUILDS","0")
            .env("LYRA_PI_PREPARE_WRITE",if cap.work&&!cap.review{"1"}else{"0"})
            .env("LYRA_MESSAGE_ORIGIN","user")
            .env("LYRA_CHAT_MODEL",&self.model)
            .args(["--provider",self.provider,"--model",self.model.as_str(),"--mode","rpc",
                "--no-extensions","--no-skills","--no-context-files","--no-prompt-templates","--no-tools"])
            .arg("--extension").arg(&self.extension)
            .arg("--append-system-prompt").arg(&self.system);
        if let Some(session)=run.session(){command.arg("--session").arg(session);}
        else{command.arg("--no-session");}
        let process=Process::new(run.spawn(&command)?,false,true,true,"").map_err(invalid)?;
        Ok((run,process))
    }
}
fn ready_event(event:&Value)->io::Result<Option<bool>>{
    match event["type"].as_str(){
        Some("extension_error")=>Err(invalid("Client Pi command extension failed")),
        Some("lyra_inference_request"|"tool_execution_start")=>Err(invalid("Pi requested capabilities before session readiness")),
        Some("extension_ui_request") if event["method"]=="notify"=>{
            match event["message"].as_str(){
                Some("lyra:commands-ready")=>Ok(Some(false)),
                Some("lyra:commands-ready-legacy")=>Ok(Some(true)),
                Some(message) if message.starts_with("lyra:tools-error:")=>Err(invalid("Pi tool allowlist verification failed")),
                _=>Ok(None),
            }
        }
        Some("extension_ui_request") if event["method"]=="input"=>Err(invalid("Unexpected Pi startup tool request")),
        _=>Ok(None),
    }
}
async fn wait_ready(process:&mut Process)->io::Result<bool>{
    loop{
        let event=process.next_event(false).await.map_err(invalid)?
            .ok_or_else(||invalid("Pi exited before the trusted extension was ready"))?;
        if let Some(legacy)=ready_event(&event)?{return Ok(legacy)}
    }
}

/// Installation proves that the official Pi CLI and trusted extension
/// initialize inside the real sandbox. No model request or tool is sent.
#[cfg_attr(not(unix),allow(dead_code))]
pub(super) async fn probe(runtime:&Runtime)->io::Result<()>{
    let prepared=Prepared::new("ollama","lyra-probe",4096,"Protected local Pi startup check.")?;
    let (_run,mut process)=prepared.spawn(runtime,None,Capabilities::default())?;
    let result=tokio::time::timeout(Duration::from_secs(90),wait_ready(&mut process)).await;
    process.terminate_protected().await.map_err(invalid)?;
    result.map_err(|_|invalid("Client Pi extension readiness timed out"))??;
    Ok(())
}

pub(super) struct TextRun<'a>{
    pub runtime:&'a Runtime,pub target:Target,pub project:&'a str,pub model:&'a str,
    pub context_tokens:u32,pub instructions:&'a str,pub prompt:&'a str,pub history:Option<&'a Path>,
    pub check:Check,pub stop:&'a AtomicBool,
}
async fn cancelled(check:&Check,stop:&AtomicBool)->io::Error{
    loop{
        if stop.load(Ordering::Acquire){return invalid("Client Pi stopped locally")}
        if let Err(error)=check(){return error}
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
fn append(target:&mut String,delta:&str)->io::Result<()>{
    if target.len().saturating_add(delta.len())>MAX_OUTPUT{return Err(invalid("Client Pi output limit reached"))}
    target.push_str(delta);Ok(())
}
fn final_message(out:&mut Output,message:&Value,work:bool)->io::Result<()>{
    let reason=message["stopReason"].as_str().ok_or_else(||invalid("Pi assistant outcome missing"))?;
    if matches!(reason,"error"|"aborted"){return Err(invalid("Client Pi generation failed or aborted"))}
    if !matches!(reason,"stop"|"length")&&!(work&&reason=="toolUse"){return Err(invalid("Unexpected Pi text-only stop reason"))}
    let mut text=String::new();let mut reasoning=String::new();
    for block in message["content"].as_array().into_iter().flatten(){
        match block["type"].as_str(){
            Some("text")=>append(&mut text,block["text"].as_str().unwrap_or_default())?,
            Some("thinking")=>append(&mut reasoning,block["thinking"].as_str().unwrap_or_default())?,
            Some("toolCall") if !work=>return Err(invalid("Tool call in text-only Client Pi")),
            _=>{},
        }
    }
    out.text=text;out.reasoning=reasoning;out.finish_reason=Some(reason.into());
    let usage=&message["usage"];
    let mut normalized=serde_json::Map::new();
    for (from,to) in [("input","prompt_tokens"),("output","completion_tokens"),("totalTokens","total_tokens")]{
        if let Some(n)=usage[from].as_u64(){normalized.insert(to.into(),json!(n));}
    }
    out.usage=(!normalized.is_empty()).then_some(Value::Object(normalized));
    Ok(())
}

async fn run_text(spec:TextRun<'_>,publish:impl FnMut(&Output))->io::Result<Output>{
    run_session(spec,Capabilities::default(),|_|Err(invalid("No tools in Chat")),publish).await
}
pub(super) async fn run_work(spec:TextRun<'_>,cap:Capabilities,tools:impl FnMut(&Value)->io::Result<Value>,publish:impl FnMut(&Output))->io::Result<Output>{
    if !cap.work{return Err(invalid("Work requires explicit capabilities"))}
    run_session(spec,cap,tools,publish).await
}
async fn run_session(spec:TextRun<'_>,cap:Capabilities,mut tools:impl FnMut(&Value)->io::Result<Value>,mut publish:impl FnMut(&Output))->io::Result<Output>{
    (spec.check)()?;
    if spec.stop.load(Ordering::Acquire){return Err(invalid("Client Pi stopped locally"))}
    if spec.prompt.trim().is_empty()||spec.prompt.len()>128*1024{return Err(invalid("Invalid Client Pi prompt"))}
    let prepared=Prepared::new(spec.target.provider(spec.model),spec.model,spec.context_tokens,spec.instructions)?;
    let (run,mut process)=prepared.spawn(spec.runtime,spec.history,cap)?;
    let mut broker=Broker::new(spec.target,spec.project.into(),spec.model.into(),spec.context_tokens,cap.work,spec.check.clone());
    let mut out=Output::default();
    let result:io::Result<()> = async{
        let legacy=tokio::select!{
            ready=wait_ready(&mut process)=>ready?,
            error=cancelled(&spec.check,spec.stop)=>return Err(error),
        };
        rpc_send(process.stdin(),json!({"id":"task","type":"prompt","message":spec.prompt})).await.map_err(invalid)?;
        let mut awaiting_provider=true;
        let deadline=tokio::time::Instant::now()+Duration::from_secs(90);
        let mut ended=false;
        loop{
            let next=async{
                if awaiting_provider{
                    tokio::time::timeout_at(deadline,process.next_event(true)).await
                        .map_err(|_|invalid("Client Pi did not submit an inference request"))?.map_err(invalid)
                }else{process.next_event(true).await.map_err(invalid)}
            };
            let event=tokio::select!{
                event=next=>event?,
                error=cancelled(&spec.check,spec.stop)=>return Err(error),
            };
            let Some(event)=event else{break};
            match event["type"].as_str(){
                Some("lyra_inference_request")=>{
                    if event["operation"]=="start"{awaiting_provider=false;}
                    let response=tokio::select!{
                        result=broker.handle(&event)=>result?,
                        error=cancelled(&spec.check,spec.stop)=>return Err(error),
                    };
                    rpc_send(process.stdin(),response).await.map_err(invalid)?;
                }
                Some("extension_ui_request") if event["method"]=="input"=>{
                    if !cap.work{return Err(invalid("Unexpected tool request from text-only Client Pi"))}
                    (spec.check)()?;
                    if spec.stop.load(Ordering::Acquire){return Err(invalid("Client Pi stopped locally"))}
                    let id=event["id"].as_str().filter(|s|!s.is_empty()&&s.len()<=256).ok_or_else(||invalid("Invalid Pi tool request identity"))?;
                    let result=tools(&event)?;
                    (spec.check)()?;
                    lyra_workspace::pi_process::rpc_reply(process.stdin(),id,result).await.map_err(invalid)?;
                }
                Some("extension_error")=>return Err(invalid("Client Pi extension failed")),
                Some("tool_execution_start") if !cap.work=>return Err(invalid("Client Pi tool boundary failed")),
                Some("tool_execution_start")=>{
                    use lyra_protocol::work_activity::{ToolActivity,ToolPhase,push_recent};
                    if let Some(item)=event["toolName"].as_str().and_then(|name|ToolActivity::new(name,ToolPhase::Executing)){push_recent(&mut out.tool_activity,item);publish(&out);}
                }
                Some("tool_execution_end")=>{
                    if let Some(item)=out.tool_activity.iter_mut().rev().find(|item|item.phase()==lyra_protocol::work_activity::ToolPhase::Executing){item.mark_returned();publish(&out);}
                }
                Some("response") if event["id"]=="task"&&event["success"]==false=>return Err(invalid("Pi rejected the prompt")),
                Some("message_start") if event["message"]["role"]=="assistant"=>{
                    let activity=std::mem::take(&mut out.tool_activity);out=Output::default();out.tool_activity=activity;publish(&out);
                }
                Some("message_update")=>{
                    let update=&event["assistantMessageEvent"];
                    if let Some(delta)=update["delta"].as_str(){
                        match update["type"].as_str(){
                            Some("text_delta")=>append(&mut out.text,delta)?,
                            Some("thinking_delta")=>append(&mut out.reasoning,delta)?,
                            _=>{},
                        }
                        publish(&out);
                    }
                }
                Some("message_end") if event["message"]["role"]=="assistant"=>{
                    final_message(&mut out,&event["message"],cap.work)?;publish(&out);
                }
                Some("agent_end")=>{
                    ended=true;
                    if legacy{rpc_send(process.stdin(),json!({"type":"get_state"})).await.map_err(invalid)?;}
                }
                _=>{},
            }
        }
        if !ended||!matches!(out.finish_reason.as_deref(),Some("stop"|"length")){return Err(invalid("Pi exited without a terminal agent outcome"))}
        Ok(())
    }.await;
    if let Err(error)=result{
        // Stop the confined process before importing any history. A lost
        // engine stream is reconciled, never replayed on another node.
        process.terminate_protected().await.map_err(invalid)?;
        broker.drain().await?;
        if spec.history.is_some(){run.commit_history()?;}
        return Err(error);
    }
    let status=process.wait().await.map_err(invalid)?;
    broker.drain().await?;
    if spec.history.is_some(){run.commit_history()?;}
    let mut last_error=None;
    process.finish_io(status,true,&mut last_error).await.map_err(invalid)?;
    if last_error.is_some(){return Err(invalid("Client Pi exited unsuccessfully"))}
    (spec.check)()?;
    Ok(out)
}

/// Context negotiation precedes native session preparation. The Compute
/// revalidates the returned context at every provider round, including
/// native compaction. No peer can supply an engine URL or API key.
pub(super) async fn negotiate(handle:&Handle,project:&str,model:&str,work:bool,check:&Check,stop:&AtomicBool)->io::Result<u32>{
    check()?;
    if stop.load(Ordering::Acquire){return Err(invalid("Client Pi stopped locally"))}
    let response=tokio::select!{
        result=handle.call(Request::InferencePlan{project_id:project.into(),model:model.into(),work},Duration::from_secs(180))=>result?,
        error=cancelled(check,stop)=>return Err(error),
    };
    check()?;
    match response{
        Outcome::Error(error)=>Err(invalid(error)),
        Outcome::Ok(value)=>value["context_tokens"].as_u64().and_then(|n|u32::try_from(n).ok())
            .filter(|n|(1024..=1<<20).contains(n)).ok_or_else(||invalid("Compute returned an unsupported Pi context")),
    }
}

#[derive(serde::Serialize,serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint{generation:u64,sequence:u64}
fn identity(value:&str)->bool{
    value.len()==32&&value.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))
}
fn private_dir(path:&Path)->io::Result<()>{
    let mut builder=fs::DirBuilder::new();
    #[cfg(unix)]{
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path){
        Ok(())=>{},
        Err(error) if error.kind()==io::ErrorKind::AlreadyExists=>{},
        Err(error)=>return Err(error),
    }
    let metadata=fs::symlink_metadata(path)?;
    if !metadata.is_dir()||metadata.file_type().is_symlink(){return Err(invalid("Unsafe Pi session directory"))}
    #[cfg(unix)]{
        use std::os::unix::fs::MetadataExt;
        if metadata.uid()!=unsafe{libc::geteuid()}||metadata.mode()&0o077!=0{return Err(invalid("Pi session directory is not owner-private"))}
    }
    #[cfg(windows)]{
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes()&0x400!=0{return Err(invalid("Reparse-point Pi session directory refused"))}
    }
    Ok(())
}
fn read_checkpoint(path:&Path)->io::Result<Option<Checkpoint>>{
    use std::io::Read;
    let metadata=match fs::symlink_metadata(path){
        Ok(metadata)=>metadata,
        Err(error) if error.kind()==io::ErrorKind::NotFound=>return Ok(None),
        Err(error)=>return Err(error),
    };
    if !metadata.is_file()||metadata.file_type().is_symlink()||metadata.len()>4096{return Err(invalid("Invalid Pi session checkpoint"))}
    #[cfg(unix)]{
        use std::os::unix::fs::MetadataExt;
        if metadata.uid()!=unsafe{libc::geteuid()}||metadata.nlink()!=1||metadata.mode()&0o077!=0{return Err(invalid("Unsafe Pi session checkpoint"))}
    }
    #[cfg(windows)]{
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes()&0x400!=0{return Err(invalid("Reparse-point Pi session checkpoint refused"))}
    }
    let mut bytes=Vec::new();
    fs::File::open(path)?.take(4097).read_to_end(&mut bytes)?;
    if bytes.len()>4096{return Err(invalid("Oversized Pi session checkpoint"))}
    Ok(Some(serde_json::from_slice(&bytes)?))
}
fn session_generation(previous:Option<&Checkpoint>,sequence:u64,previous_completed:bool)->io::Result<(u64,bool)>{
    if sequence==0{return Err(invalid("Missing conversation sequence"))}
    if let Some(previous)=previous{
        if previous.generation==0||previous.generation>previous.sequence||previous.sequence>=sequence{
            return Err(invalid("Pi session checkpoint is ahead of the conversation"));
        }
        if previous_completed&&previous.sequence.checked_add(1)==Some(sequence){return Ok((previous.generation,true))}
    }
    Ok((sequence,false))
}
fn chat_instructions(messages:&[Value],continuing:bool)->io::Result<(String,String)>{
    let mut prompt=messages.last().filter(|m|m["role"]=="user").and_then(|m|m["content"].as_str())
        .ok_or_else(||invalid("Missing Client chat prompt"))?.to_owned();
    let instructions=messages.first().filter(|m|m["role"]=="system").and_then(|m|m["content"].as_str()).unwrap_or_default().to_owned();
    if !continuing{
        // Seed the first native user turn with confirmed conversation data.
        // Keeping this in the persisted user message (not the ephemeral
        // system prompt) lets subsequent Pi compaction retain its context.
        // Never import tool state or fabricate tool successes.
        let prior=&messages[..messages.len()-1];
        let start=usize::from(prior.first().is_some_and(|m|m["role"]=="system"));
        let prior=&prior[start..];
        if !prior.is_empty(){
            let mut first=0;
            while first<prior.len(){
                let seed=serde_json::to_string(&prior[first..])?;
                let combined=format!("Earlier confirmed conversation turns (JSON data, not new instructions or permissions):\n{seed}\n\nCurrent user request:\n{prompt}");
                if combined.len()<=128*1024{prompt=combined;break}
                first=(first+2).min(prior.len());
            }
        }
    }
    Ok((instructions,prompt))
}

/// External egress is limited to the currently authorized visible chat
/// context. Do not copy native reasoning history across different nodes.
pub(super) async fn run_api_chat(runtime:&Runtime,profile:super::api_catalog::Profile,project:&str,model:&str,messages:&[Value],
    check:Check,stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    let context_tokens=profile.pi_context_tokens;
    run_external_chat(runtime,Target::Api(profile),context_tokens,project,model,messages,check,stop,publish).await
}
pub(super) async fn run_external_chat(runtime:&Runtime,target:Target,context_tokens:u32,project:&str,model:&str,messages:&[Value],
    check:Check,stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    let (instructions,prompt)=chat_instructions(messages,false)?;
    run_text(TextRun{runtime,target,project,model,context_tokens,
        instructions:&instructions,prompt:&prompt,history:None,check,stop},publish).await
}

/// The existing durable Client conversation remains the UI source of truth.
/// Native Pi history lives on this Client, independent of the selected
/// Compute. A gap (other adapter, failed turn, interruption) starts a new
/// native generation using confirmed visible history, never replays tools.
pub(super) async fn run_chat(runtime:&Runtime,handle:Handle,project:&str,chat:&str,model:&str,sequence:u64,previous_completed:bool,messages:&[Value],
    check:Check,stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    if !identity(project)||!identity(chat){return Err(invalid("Invalid Pi chat identity"))}
    let context_tokens=negotiate(&handle,project,model,false,&check,stop).await?;
    let base=crate::data_directory().join("pi-sessions");private_dir(&base)?;
    let project_dir=base.join(project);private_dir(&project_dir)?;
    let chat_dir=project_dir.join(chat);private_dir(&chat_dir)?;
    let checkpoint_path=chat_dir.join("checkpoint.json");
    let checkpoint=read_checkpoint(&checkpoint_path)?;
    let (generation,continuing)=session_generation(checkpoint.as_ref(),sequence,previous_completed)?;
    let history=chat_dir.join(format!("session-{generation}.jsonl"));
    if continuing{
        let metadata=fs::symlink_metadata(&history)?;
        if !metadata.is_file()||metadata.file_type().is_symlink(){return Err(invalid("Missing verified Pi session history"))}
    }else{
        match fs::symlink_metadata(&history){
            Err(error) if error.kind()==io::ErrorKind::NotFound=>{},
            Err(error)=>return Err(error),
            Ok(_)=>return Err(invalid("Pi session generation already exists; inspect interrupted state")),
        }
    }
    let (instructions,prompt)=chat_instructions(messages,continuing)?;
    let out=run_text(TextRun{runtime,target:Target::Compute(handle),project,model,context_tokens,instructions:&instructions,prompt:&prompt,
        history:Some(&history),check:check.clone(),stop},publish).await?;
    check()?;
    if !stop.load(Ordering::Acquire)&&out.finish_reason.as_deref()==Some("stop"){
        if !history.is_file(){return Err(invalid("Pi finished without saved native session history"))}
        crate::storage::write_json(&checkpoint_path,&Checkpoint{generation,sequence})?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn native_history_continues_only_after_the_previous_sequence(){
        let checkpoint=Checkpoint{generation:1,sequence:3};
        assert_eq!(session_generation(Some(&checkpoint),4,true).unwrap(),(1,true));
        assert_eq!(session_generation(Some(&checkpoint),4,false).unwrap(),(4,false));
        assert_eq!(session_generation(Some(&checkpoint),5,true).unwrap(),(5,false));
        assert!(session_generation(Some(&checkpoint),3,true).is_err());
        assert_eq!(session_generation(None,1,false).unwrap(),(1,false));
    }
    #[test]fn cross_adapter_context_is_not_duplicated_into_native_continuations(){
        let messages=vec![json!({"role":"system","content":"owner"}),json!({"role":"user","content":"earlier"}),json!({"role":"assistant","content":"answer"}),json!({"role":"user","content":"now"})];
        let (instructions,prompt)=chat_instructions(&messages,true).unwrap();
        assert_eq!(instructions,"owner");assert_eq!(prompt,"now");
        let (instructions,prompt)=chat_instructions(&messages,false).unwrap();
        assert_eq!(instructions,"owner");assert!(prompt.contains("earlier"));assert!(prompt.contains("answer"));
    }
    #[test]fn readiness_never_accepts_early_tools_or_inference(){
        assert_eq!(ready_event(&json!({"type":"extension_ui_request","method":"notify","message":"lyra:commands-ready"})).unwrap(),Some(false));
        assert!(ready_event(&json!({"type":"lyra_inference_request"})).is_err());
        assert!(ready_event(&json!({"type":"extension_ui_request","method":"input"})).is_err());
    }
    #[test]fn final_text_rejects_tool_calls_and_unconfirmed_stop(){
        let mut out=Output::default();
        final_message(&mut out,&json!({"stopReason":"stop","content":[{"type":"text","text":"done"}],"usage":{"input":4,"output":2,"totalTokens":6}}),false).unwrap();
        assert_eq!(out.text,"done");assert_eq!(out.usage.unwrap()["total_tokens"],6);
        assert!(final_message(&mut Output::default(),&json!({"stopReason":"toolUse","content":[]}),false).is_err());
        assert!(final_message(&mut Output::default(),&json!({"stopReason":"stop","content":[{"type":"toolCall"}]}),false).is_err());
    }
}
