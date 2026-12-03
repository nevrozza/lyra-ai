//! Client-owned protected Pi text session. Its only inference capability is
//! the pinned Compute broker; it receives no workspace paths, native tools,
//! credentials or network access. Work dispatch will attach guarded tools
//! separately, not relax this launch boundary.
use std::{fs,io,path::{Path,PathBuf},sync::{Arc,atomic::{AtomicBool,Ordering}},time::Duration};
use lyra_protocol::client_link::Handle;
use lyra_workspace::{pi_runtime::{Runtime,Run,COMMAND_EXTENSION,PROVIDER_REQUEST,CODE_MODE_GUIDANCE},pi_process::{Process,rpc_send}};
use serde_json::{Value,json};
use super::{api_stream::{Output,MAX_OUTPUT},pi_broker::{self,Broker}};
type Check=Arc<dyn Fn()->io::Result<()>+Send+Sync>;
fn invalid(message:impl Into<String>)->io::Error{io::Error::other(message.into())}

struct Prepared{
    _stage:tempfile::TempDir,stage:PathBuf,cwd:PathBuf,config:PathBuf,extension:PathBuf,system:PathBuf,
    provider:&'static str,model:String,
}
impl Prepared{
    fn new(model:&str,context_tokens:u32,instructions:&str)->io::Result<Self>{
        if model.trim().is_empty()||model.len()>512||model.chars().any(char::is_control)
            ||context_tokens<1024||instructions.len()>128*1024{
            return Err(invalid("Invalid local Pi session configuration"));
        }
        let provider=if model.starts_with("rustingstrata::"){"rustingstrata"}else{"ollama"};
        let stage=tempfile::Builder::new().prefix("lyra-pi-project-").tempdir()?;
        let root=stage.path().canonicalize()?;
        let cwd=root.join("empty");
        let config=root.join("config");
        fs::create_dir(&cwd)?;fs::create_dir(&config)?;
        let mut spec=json!({"baseUrl":pi_broker::BASE_URL,"api":"openai-completions",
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
    fn spawn<'a>(&self,runtime:&'a Runtime,history:Option<&Path>)->io::Result<(Run<'a>,Process)>{
        let run=Run::new(runtime,&self.stage,&self.cwd,history)?;
        let mut command=run.command();
        command.current_dir(&self.cwd)
            .env("PI_CODING_AGENT_DIR",&self.config)
            .env("LYRA_PI_REMOTE_WORKSPACE","1")
            .env("LYRA_PI_BROKER_PROVIDER",self.provider)
            .env("LYRA_PI_TEXT_ONLY","1")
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
    let prepared=Prepared::new("lyra-probe",4096,"Protected local Pi startup check.")?;
    let (_run,mut process)=prepared.spawn(runtime,None)?;
    let result=tokio::time::timeout(Duration::from_secs(90),wait_ready(&mut process)).await;
    process.terminate_protected().await.map_err(invalid)?;
    result.map_err(|_|invalid("Client Pi extension readiness timed out"))??;
    Ok(())
}

#[allow(dead_code)] // Activated by the subsequent conversation/session routing change.
pub(super) struct TextRun<'a>{
    pub runtime:&'a Runtime,pub handle:Handle,pub project:&'a str,pub model:&'a str,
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
fn final_message(out:&mut Output,message:&Value)->io::Result<()>{
    let reason=message["stopReason"].as_str().ok_or_else(||invalid("Pi assistant outcome missing"))?;
    if matches!(reason,"error"|"aborted"){return Err(invalid("Client Pi generation failed or aborted"))}
    if !matches!(reason,"stop"|"length"){return Err(invalid("Unexpected Pi text-only stop reason"))}
    let mut text=String::new();let mut reasoning=String::new();
    for block in message["content"].as_array().into_iter().flatten(){
        match block["type"].as_str(){
            Some("text")=>append(&mut text,block["text"].as_str().unwrap_or_default())?,
            Some("thinking")=>append(&mut reasoning,block["thinking"].as_str().unwrap_or_default())?,
            Some("toolCall")=>return Err(invalid("Tool call in text-only Client Pi")),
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

#[allow(dead_code)]
pub(super) async fn run_text(spec:TextRun<'_>,mut publish:impl FnMut(&Output))->io::Result<Output>{
    (spec.check)()?;
    if spec.stop.load(Ordering::Acquire){return Err(invalid("Client Pi stopped locally"))}
    if spec.prompt.trim().is_empty()||spec.prompt.len()>128*1024{return Err(invalid("Invalid Client Pi prompt"))}
    let prepared=Prepared::new(spec.model,spec.context_tokens,spec.instructions)?;
    let (run,mut process)=prepared.spawn(spec.runtime,spec.history)?;
    let mut broker=Broker::new(spec.handle,spec.project.into(),spec.model.into(),spec.context_tokens,false,spec.check.clone());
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
                Some("extension_ui_request") if event["method"]=="input"=>return Err(invalid("Unexpected tool request from text-only Client Pi")),
                Some("extension_error"|"tool_execution_start")=>return Err(invalid("Client Pi extension or tool boundary failed")),
                Some("response") if event["id"]=="task"&&event["success"]==false=>return Err(invalid("Pi rejected the prompt")),
                Some("message_start") if event["message"]["role"]=="assistant"=>{out=Output::default();publish(&out);}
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
                    final_message(&mut out,&event["message"])?;publish(&out);
                }
                Some("agent_end")=>{
                    ended=true;
                    if legacy{rpc_send(process.stdin(),json!({"type":"get_state"})).await.map_err(invalid)?;}
                }
                _=>{},
            }
        }
        if !ended||out.finish_reason.is_none(){return Err(invalid("Pi exited without a terminal agent outcome"))}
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

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn readiness_never_accepts_early_tools_or_inference(){
        assert_eq!(ready_event(&json!({"type":"extension_ui_request","method":"notify","message":"lyra:commands-ready"})).unwrap(),Some(false));
        assert!(ready_event(&json!({"type":"lyra_inference_request"})).is_err());
        assert!(ready_event(&json!({"type":"extension_ui_request","method":"input"})).is_err());
    }
    #[test]fn final_text_rejects_tool_calls_and_unconfirmed_stop(){
        let mut out=Output::default();
        final_message(&mut out,&json!({"stopReason":"stop","content":[{"type":"text","text":"done"}],"usage":{"input":4,"output":2,"totalTokens":6}})).unwrap();
        assert_eq!(out.text,"done");assert_eq!(out.usage.unwrap()["total_tokens"],6);
        assert!(final_message(&mut Output::default(),&json!({"stopReason":"toolUse","content":[]})).is_err());
        assert!(final_message(&mut Output::default(),&json!({"stopReason":"stop","content":[{"type":"toolCall"}]})).is_err());
    }
}
