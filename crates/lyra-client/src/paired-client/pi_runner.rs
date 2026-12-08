//! Client-owned protected Pi session. Inference goes through a pinned broker.
//! Work uses only explicit guarded tool RPC; Pi receives no host paths,
//! credentials or direct network access.
use std::{collections::{BTreeMap,BTreeSet},fs,io,path::{Path,PathBuf},sync::{Arc,atomic::{AtomicBool,Ordering}},time::Duration};
use lyra_protocol::client_link::{Handle,Request,Outcome};
use lyra_workspace::{pi_runtime::{Runtime,Run,COMMAND_EXTENSION,PROVIDER_REQUEST,CODE_MODE_GUIDANCE},pi_process::{Process,rpc_send}};
use serde_json::{Value,json};
use super::{api_stream::{Output,MAX_OUTPUT},pi_broker::{self,Broker,Target}};
#[path="loop_detector.rs"]
pub(super) mod loop_detector;
#[path="media_store.rs"]
pub(crate) mod media_store;
use loop_detector::{Signal,Tools as ToolLoop,Text as TextLoop};
type Check=Arc<dyn Fn()->io::Result<()>+Send+Sync>;
fn invalid(message:impl Into<String>)->io::Error{io::Error::other(message.into())}

struct Prepared{
    _stage:tempfile::TempDir,stage:PathBuf,cwd:PathBuf,config:PathBuf,extension:PathBuf,system:PathBuf,
    provider:&'static str,model:String,
}
#[derive(Clone,Copy,Default)]
pub(super) struct Capabilities{pub work:bool,pub review:bool,pub mcp:bool,pub native_checks:bool,pub group_context:bool,pub code_mode:bool,pub deny_mutation:bool,pub terminal_long_commands:bool,pub multi_root:bool,pub image_input:bool}
impl Prepared{
    fn new(provider:&'static str,model:&str,context_tokens:u32,instructions:&str)->io::Result<Self>{
        if model.trim().is_empty()||model.len()>512||model.chars().any(char::is_control)
            ||context_tokens<1024||instructions.len()>128*1024{
            return Err(invalid("Invalid local Pi session configuration"));
        }
        let stage=crate::pi_stage()?;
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
        fs::write(config.join("settings.json"),serde_json::to_vec(&json!({"retry":{"enabled":false,"maxRetries":0},"compaction":{
            "reserveTokens":(context_tokens/4).min(16_384),"keepRecentTokens":(context_tokens/2).min(20_000)
        }}))?)?;
        let extension=root.join("commands.ts");
        fs::write(&extension,format!("{COMMAND_EXTENSION}\n{PROVIDER_REQUEST}\n{CODE_MODE_GUIDANCE}"))?;
        let system=root.join("system.md");
        fs::write(&system,instructions)?;
        Ok(Self{_stage:stage,stage:root,cwd,config,extension,system,provider,model:model.into()})
    }
    fn spawn<'a>(&self,runtime:&'a Runtime,history:Option<&Path>,cap:Capabilities,chat_quality:Option<media_store::ChatImageQuality>)->io::Result<(Run<'a>,Process)>{
        if cap.work||chat_quality.is_some(){
            // The guarded extension owns quality selection. Do not silently
            // shrink its high/original results a second time in Pi.
            let path=self.config.join("settings.json");
            let mut settings:Value=serde_json::from_slice(&fs::read(&path)?)?;
            settings["images"]=json!({"autoResize":false});
            let model_path=self.config.join("models.json");
            let mut models:Value=serde_json::from_slice(&fs::read(&model_path)?)?;
            models["providers"][self.provider]["models"][0]["input"]=if cap.image_input{json!(["text","image"])}else{json!(["text"])};
            fs::write(model_path,serde_json::to_vec(&models)?)?;
            fs::write(path,serde_json::to_vec(&settings)?)?;
        }
        let run=Run::new(runtime,&self.stage,&self.cwd,history)?;
        let mut command=run.command();
        command.current_dir(&self.cwd)
            .env("PI_CODING_AGENT_DIR",&self.config)
            .env("LYRA_PI_REMOTE_WORKSPACE","1")
            .env("LYRA_PI_CLIENT_IMAGE_QUALITY",if cap.work{"1"}else{"0"})
            .env("LYRA_PI_CHAT_IMAGE_QUALITY",chat_quality.map(|q|q.as_str()).unwrap_or_default())
            .env("LYRA_PI_MULTI_ROOT",if cap.work&&cap.multi_root{"1"}else{"0"})
            .env("LYRA_PI_BROKER_PROVIDER",self.provider)
            .env("LYRA_PI_TEXT_ONLY",if cap.work{"0"}else{"1"})
            .env("LYRA_PI_REVIEW",if cap.review{"1"}else{"0"})
            .env("LYRA_PI_CLIENT_SKILLS",if cap.work{"1"}else{"0"})
            .env("LYRA_PI_GROUP_CONTEXT",if cap.work&&cap.group_context{"1"}else{"0"})
            .env("LYRA_PI_CLIENT_MCP",if cap.mcp&&!cap.review{"1"}else{"0"})
            .env("LYRA_PI_CLIENT_CODE_MODE",if cap.work&&!cap.review&&cap.code_mode{"1"}else{"0"})
            .env("LYRA_PI_NATIVE_CHECKS",if cap.work&&cap.native_checks{"1"}else{"0"})
            .env("LYRA_PI_TERMINAL_LONG",if cap.work&&cap.native_checks&&!cap.review&&cap.terminal_long_commands{"1"}else{"0"})
            .env("LYRA_PI_PREPARE_WRITE",if cap.work&&!cap.review&&!cap.deny_mutation{"1"}else{"0"})
            .env("LYRA_PI_CLIENT_DENY_MUTATION",if cap.deny_mutation{"1"}else{"0"})
            .env("LYRA_MESSAGE_ORIGIN","user")
            .env("LYRA_CHAT_MODEL",&self.model)
            .args(["--provider",self.provider,"--model",self.model.as_str(),"--mode","rpc",
                "--no-extensions","--no-skills","--no-context-files","--no-prompt-templates"])
            .arg(if cap.work{"--no-builtin-tools"}else{"--no-tools"})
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
                Some(message) if message.starts_with("lyra:tools-error:")=>{
                    let detail:String=message.trim_start_matches("lyra:tools-error:").chars().filter(|c|!c.is_control()).take(1200).collect();
                    Err(invalid(format!("Pi tool allowlist verification failed: {detail}")))
                },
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
#[cfg_attr(not(any(unix,windows)),allow(dead_code))]
pub(super) async fn probe(runtime:&Runtime)->io::Result<()>{
    for (mode,cap) in [
        ("Chat",Capabilities::default()),
        ("Work",Capabilities{work:true,group_context:true,code_mode:true,..Default::default()}),
        ("Work without Code Mode",Capabilities{work:true,..Default::default()}),
        ("Work with MCP and native checks",Capabilities{work:true,mcp:true,native_checks:true,..Default::default()}),
        ("Review",Capabilities{work:true,review:true,native_checks:true,group_context:true,..Default::default()}),
    ]{
        let prepared=Prepared::new("ollama","lyra-probe",4096,"Protected local Pi startup check.")?;
        let (_run,mut process)=prepared.spawn(runtime,None,cap,None)?;
        let result=tokio::time::timeout(Duration::from_secs(90),wait_ready(&mut process)).await;
        process.terminate_protected().await.map_err(invalid)?;
        result.map_err(|_|invalid(format!("Client Pi {mode} readiness timed out")))?
            .map_err(|e|invalid(format!("Client Pi {mode} readiness failed: {e}")))?;
    }
    Ok(())
}

pub(super) struct TextRun<'a>{
    pub runtime:&'a Runtime,pub target:Target,pub project:&'a str,pub model:&'a str,
    pub context_tokens:u32,pub thinking:Option<String>,pub instructions:&'a str,pub prompt:&'a str,pub history:Option<&'a Path>,
    pub check:Check,pub stop:&'a AtomicBool,
}
#[derive(Debug)]
struct StopRequested;
impl std::fmt::Display for StopRequested{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str("Client Pi stopped locally")}
}
impl std::error::Error for StopRequested{}
#[derive(Debug)]
pub(super) struct SettledCancellation;
impl std::fmt::Display for SettledCancellation{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str("Client Work cancelled after confirmed cleanup")}
}
impl std::error::Error for SettledCancellation{}
pub(super) fn settled_cancellation(error:&io::Error)->bool{
    error.get_ref().is_some_and(|e|e.is::<SettledCancellation>())
}
fn stop_requested(error:&io::Error)->bool{error.get_ref().is_some_and(|e|e.is::<StopRequested>())}
async fn cancelled(check:&Check,stop:&AtomicBool)->io::Error{
    loop{
        if stop.load(Ordering::Acquire){return io::Error::other(StopRequested)}
        if let Err(error)=check(){return error}
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
// Display only. Never expose MCP arguments, credentials, command arguments,
// or arbitrary provider messages as file previews. Execution uses TurnGuard.
fn preview_text(text:&str,limit:usize)->(&str,bool){
    let end=text.floor_char_boundary(text.len().min(limit));(&text[..end],end<text.len())
}
fn file_preview(name:&str)->bool{matches!(name,"write"|"edit"|"read"|"mkdir"|"delete"|"prepare_write"|"ls")}
// Only the bounded skill identifier is display metadata. Never expose
// arbitrary arguments, skill text, resources or MCP credentials.
fn skill_target(args:&Value)->Option<&str>{
    args["name"].as_str().filter(|name|!name.is_empty()&&name.len()<=64&&name.split('-').all(|part|!part.is_empty()&&part.bytes().all(|b|b.is_ascii_lowercase()||b.is_ascii_digit())))
}
// MCP names are bounded identifiers, not a preview of external arguments.
// Only read the exact two identity fields after the arguments are complete.
fn mcp_target(args:&Value)->Option<String>{
    let server=args["server"].as_str().filter(|s|!s.is_empty()&&s.len()<=128&&s.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'_'|b'-')))?;
    let tool=args["name"].as_str().filter(|s|!s.is_empty()&&s.len()<=128&&s.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'_'|b'-'|b'.'|b':'|b'/')))?;
    Some(format!("{server} · {tool}"))
}
fn preview_row(id:&str,name:&str,args:&Value)->Value{
    let mut row=json!({"id":id,"kind":"tool","name":name,"phase":"queued","status":"pending","argument_bytes":0,"target":""});
    if file_preview(name){
        let raw=args.to_string();let (preview,clipped)=preview_text(&raw,if matches!(name,"write"|"edit"){64*1024}else{16384});
        row["preview"]=json!(preview);row["preview_truncated"]=json!(clipped);row["argument_bytes"]=json!(raw.len());
        row["target"]=json!(preview_text(args["path"].as_str().unwrap_or_default(),1024).0);
    }else if name=="read_image_quality"{
        if media_store::quality_request(args).is_some(){
            let quality=args["quality"].as_str().unwrap_or_default();
            if let Some(region)=args.get("region"){
                row["target"]=json!(format!("original · {}×{} @ {},{}",region["width"],region["height"],region["x"],region["y"]));
            }else{row["target"]=json!(quality);}
        }
    }else if name=="load_skill"{
        row["target"]=json!(skill_target(args).unwrap_or_default());
    }else if name=="call_mcp_tool"{
        row["target"]=json!(mcp_target(args).unwrap_or_default());
    }
    row
}
// UI rows are ordered by the actual Pi content-block sequence. Keep every
// action in the admitted run; storage pressure may shorten bodies, not limit
// the number of cards to a recent tail.
fn row_id(round:usize,index:usize)->String{format!("round-{round}-block-{index}")}
fn text_row(round:usize,index:usize,kind:&str,text:&str,phase:&str)->Value{
    let (body,truncated)=preview_text(text,16384);
    json!({"id":row_id(round,index),"round":round,"kind":kind,"phase":phase,"body":body,"body_truncated":truncated})
}
fn put_row(rows:&mut Vec<Value>,row:Value){
    if let Some(i)=rows.iter().position(|v|v["id"]==row["id"]){rows[i]=row;}else{rows.push(row);}
}
// Private UI history metadata, not a tool, assistant message or model input.
fn record_recovery_phase(out:&mut Output,round:usize,phase:&str){
    let status=match phase{
        "model_recovering"=>"recovering","model_reloaded"=>"reloaded",
        "model_recovery_failed"=>"failed","model_recovery_skipped"=>"skipped",
        _=>return,
    };
    put_row(&mut out.ui_tools,json!({"id":format!("recovery-round-{round}"),"kind":"recovery","phase":"returned","round":round,"status":status}));
}
#[test]
fn recovery_phase_updates_one_system_row(){
    let mut out=Output::default();
    record_recovery_phase(&mut out,2,"model_recovering");
    record_recovery_phase(&mut out,2,"model_reloaded");
    record_recovery_phase(&mut out,2,"generating");
    assert_eq!(out.ui_tools.len(),1);
    assert_eq!(out.ui_tools[0]["kind"],"recovery");
    assert_eq!(out.ui_tools[0]["status"],"reloaded");
    assert!(out.text.is_empty());
    assert!(out.calls.is_empty());
}
fn record_inference_diagnostic(out:&mut Output,round:usize,gap:Option<u64>,mut diagnostic:Value){
    diagnostic["tool_reply_gap_ms"]=json!(gap);
    put_row(&mut out.ui_tools,json!({"id":format!("diagnostic-round-{round}"),"kind":"inference","phase":"returned","round":round,"diagnostic":diagnostic}));
}
fn update_draft_preview(out:&mut Output,update:&Value,round:usize){
    let Some(index)=update["contentIndex"].as_u64().and_then(|i|usize::try_from(i).ok()).filter(|i|*i<128) else{return};
    let Some(block)=update["partial"]["content"].as_array().and_then(|a|a.get(index)) else{return};
    let id=row_id(round,index);
    match update["type"].as_str(){
        Some("thinking_start"|"thinking_delta"|"thinking_end"|"text_start"|"text_delta"|"text_end")=>{
            let kind=if update["type"].as_str().unwrap_or_default().starts_with("thinking"){"thinking"}else{"text"};
            let body=block[kind].as_str().unwrap_or_default();
            if !body.is_empty(){put_row(&mut out.ui_tools,text_row(round,index,kind,body,"generating"));}
        }
        Some("toolcall_start"|"toolcall_delta"|"toolcall_end")=>{
            let Some(name)=block["name"].as_str() else{return};
            let row=if let Some(i)=out.ui_tools.iter().position(|v|v["id"]==id){&mut out.ui_tools[i]}else{
                out.ui_tools.push(json!({"id":id,"round":round,"kind":"tool","name":name,"phase":"generating","status":"pending","target":"","argument_bytes":0,"preview_truncated":false}));
                out.ui_tools.last_mut().expect("preview")
            };
            row["name"]=json!(name);
            if let Some(call_id)=block["id"].as_str(){row["call_id"]=json!(call_id);}
            if file_preview(name){
                if let Some(delta)=update["delta"].as_str(){
                    let old=row["preview"].as_str().unwrap_or_default();
                    let size=row["argument_bytes"].as_u64().unwrap_or_default().saturating_add(delta.len() as u64);
                    let mut raw=old.to_owned();
                    if row["preview_truncated"]!=true{let (part,clipped)=preview_text(delta,(if matches!(name,"write"|"edit"){64usize*1024}else{16384usize}).saturating_sub(raw.len()));raw.push_str(part);row["preview_truncated"]=json!(clipped);}
                    row["preview"]=json!(raw);row["argument_bytes"]=json!(size);
                }
                if let Some(path)=block["arguments"]["path"].as_str(){row["target"]=json!(preview_text(path,1024).0);}
            }else{
                // Never retain an external tool's argument fragments if the
                // provider changes the partially streamed function name.
                if let Some(fields)=row.as_object_mut(){fields.remove("preview");fields.remove("preview_truncated");}
                let target=if update["type"]=="toolcall_end"{
                    match name{
                        "load_skill"=>skill_target(&block["arguments"]).unwrap_or_default().to_owned(),
                        "call_mcp_tool"=>mcp_target(&block["arguments"]).unwrap_or_default(),
                        _=>String::new(),
                    }
                }else{String::new()};
                row["target"]=json!(target);row["argument_bytes"]=json!(0);
            }
        }
        _=>{},
    }
}
#[test]
fn file_previews_are_bounded_and_exclude_external_arguments(){
    let row=preview_row("write-id","write",&json!({"path":"a.rs","content":"x".repeat(70000)}));
    assert_eq!(row["target"],"a.rs");assert_eq!(row["preview_truncated"],true);
    assert!(row["preview"].as_str().unwrap().len()<=64*1024);
    let row=preview_row("mcp-id","call_mcp_tool",&json!({"token":"secret"}));
    assert!(row["preview"].is_null());assert!(!row.to_string().contains("secret"));
}
#[test]
fn skill_preview_keeps_exact_name_without_arguments_or_content(){
    let args=json!({"name":"godot-expert","resource":"references/private.md","offset":0,"secret":"not-displayable"});
    let row=preview_row("skill-id","load_skill",&args);
    assert_eq!(row["target"],"godot-expert");assert!(row["preview"].is_null());
    assert!(!row.to_string().contains("private.md"));assert!(!row.to_string().contains("not-displayable"));
    assert_eq!(preview_row("bad","load_skill",&json!({"name":"../secret"}))["target"],"");
    assert_eq!(preview_row("other","call_mcp_tool",&args)["target"],"");
    let mut out=Output::default();
    let block=json!({"type":"toolCall","id":"skill","name":"load_skill","arguments":{"name":"godot-expert","resource":"references/private.md"}});
    update_draft_preview(&mut out,&json!({"type":"toolcall_end","contentIndex":0,"partial":{"content":[block]}}),1);
    assert_eq!(out.ui_tools[0]["target"],"godot-expert");
    confirmed_previews(&mut out,&json!({"stopReason":"toolUse","content":[block]}),1);
    assert_eq!(out.ui_tools[0]["target"],"godot-expert");
    assert!(out.ui_tools[0]["preview"].is_null());
}
#[test]
fn mcp_preview_keeps_exact_identity_without_payload(){
    let args=json!({"server":"godot-mcp","name":"scene.get_tree","arguments":{"token":"secret-value","path":"private.txt"}});
    let row=preview_row("mcp","call_mcp_tool",&args);
    assert_eq!(row["target"],"godot-mcp · scene.get_tree");
    assert!(row["preview"].is_null());
    assert_eq!(row["argument_bytes"],0);
    assert!(!row.to_string().contains("secret-value"));
    assert!(!row.to_string().contains("private.txt"));
    assert_eq!(preview_row("bad","call_mcp_tool",&json!({"server":"godot","name":"bad\nname"}))["target"],"");
    assert_eq!(preview_row("bad","call_mcp_tool",&json!({"server":"godot","name":"x".repeat(129)}))["target"],"");
    let mut out=Output::default();
    let block=json!({"type":"toolCall","id":"mcp","name":"call_mcp_tool","arguments":args});
    update_draft_preview(&mut out,&json!({"type":"toolcall_delta","contentIndex":0,"partial":{"content":[block.clone()]},"delta":"secret-value"}),1);
    assert_eq!(out.ui_tools[0]["target"],"");
    assert!(out.ui_tools[0]["preview"].is_null());
    update_draft_preview(&mut out,&json!({"type":"toolcall_end","contentIndex":0,"partial":{"content":[block.clone()]}}),1);
    assert_eq!(out.ui_tools[0]["target"],"godot-mcp · scene.get_tree");
    confirmed_previews(&mut out,&json!({"stopReason":"toolUse","content":[block]}),1);
    assert_eq!(out.ui_tools[0]["target"],"godot-mcp · scene.get_tree");
    assert!(!out.ui_tools[0].to_string().contains("secret-value"));
}
fn confirmed_previews(out:&mut Output,message:&Value,round:usize){
    // A provider error may finalize an assistant message with empty or
    // incomplete content. Never erase already observed streaming evidence.
    if matches!(message["stopReason"].as_str(),Some("error"|"aborted")){
        for (index,block) in message["content"].as_array().into_iter().flatten().enumerate(){
            if let Some(kind @ ("thinking"|"text"))=block["type"].as_str(){
                if let Some(body)=block[kind].as_str().filter(|s|!s.is_empty()){
                    let row=text_row(round,index,kind,body,"generating");
                    let longer=out.ui_tools.iter().find(|old|old["id"]==row["id"]).is_none_or(|old|
                        old["body"].as_str().unwrap_or_default().len()<row["body"].as_str().unwrap_or_default().len());
                    if longer{put_row(&mut out.ui_tools,row);}
                }
            }
        }
        return
    }
    let wire=std::mem::take(&mut out.wire_file_previews);
    // Replace only this round's streaming drafts with authoritative blocks;
    // earlier thinking, messages and tool results stay in their exact order.
    let timings=out.ui_tools.iter().filter(|row|row["round"]==json!(round)&&row["kind"]=="tool")
        .filter_map(|row|Some((row["id"].as_str()?.to_owned(),row["generation_ms"].as_u64()?)))
        .collect::<BTreeMap<_,_>>();
    out.ui_tools.retain(|row|row["round"]!=json!(round)||row["phase"]!="generating");
    for (index,block) in message["content"].as_array().into_iter().flatten().enumerate(){
        match block["type"].as_str(){
            Some(kind @ ("thinking"|"text"))=>{
                if let Some(body)=block[kind].as_str().filter(|s|!s.is_empty()){
                    put_row(&mut out.ui_tools,text_row(round,index,kind,body,"returned"));
                }
            },
            Some("toolCall")=>{
                let (Some(id),Some(name))=(block["id"].as_str(),block["name"].as_str())else{continue};
                let mut row=preview_row(&row_id(round,index),name,&block["arguments"]);
                row["round"]=json!(round);row["call_id"]=json!(id);
                if let Some(ms)=timings.get(&row_id(round,index)){row["generation_ms"]=json!(ms);}
                let exact=wire.iter().find(|v|v["round"]==json!(round)&&v["name"]==name&&v["call_id"].as_str()==Some(id));
                let observed=exact.or_else(||{
                    let mut matches=wire.iter().filter(|v|v["round"]==json!(round)&&v["name"]==name);
                    let first=matches.next()?;
                    let confirmed=message["content"].as_array().into_iter().flatten().filter(|v|v["type"]=="toolCall"&&v["name"]==name).count();
                    (matches.next().is_none()&&confirmed==1).then_some(first)
                });
                if let Some(stats)=observed.and_then(|v|v.get("wire_stream")){row["wire_stream"]=stats.clone();}
                put_row(&mut out.ui_tools,row);
            },
            _=>{},
        }
    }
}
#[test]
fn failed_assistant_message_does_not_erase_streamed_preview(){
    let mut out=Output::default();
    update_draft_preview(&mut out,&json!({"type":"thinking_delta","contentIndex":0,"partial":{"content":[{"type":"thinking","thinking":"observed reasoning"}]}}),1);
    update_draft_preview(&mut out,&json!({"type":"text_delta","contentIndex":1,"partial":{"content":[{},{"type":"text","text":"observed text"}]}}),1);
    confirmed_previews(&mut out,&json!({"stopReason":"error","content":[]}),1);
    assert_eq!(out.ui_tools.len(),2);
    assert_eq!(out.ui_tools[0]["body"],"observed reasoning");
    assert_eq!(out.ui_tools[1]["body"],"observed text");
    assert_eq!(out.ui_tools[1]["phase"],"generating");
}
#[test]
fn confirmed_file_tool_preserves_wire_diagnostics_even_with_rewritten_id(){
    let mut out=Output::default();
    let stats=json!({"fragments":3,"argument_bytes":99,"first_argument_ms":10,"last_argument_ms":100});
    out.set_wire_previews(1,&[json!({"wire_index":0,"name":"write","call_id":"upstream","wire_stream":stats})]);
    confirmed_previews(&mut out,&json!({"content":[{"type":"toolCall","id":"pi","name":"write","arguments":{"path":"a","content":"x"}}]}),1);
    assert_eq!(out.ui_tools[0]["wire_stream"],stats);
    assert!(out.wire_file_previews.is_empty());
}
#[test]
fn confirmed_tool_preserves_observed_argument_duration(){
    let mut out=Output::default();
    let draft=json!({"type":"toolcall_start","contentIndex":0,"partial":{"content":[{"type":"toolCall","name":"read"}]}});
    update_draft_preview(&mut out,&draft,1);
    out.ui_tools[0]["generation_ms"]=json!(1234);
    confirmed_previews(&mut out,&json!({"content":[{"type":"toolCall","id":"a","name":"read","arguments":{"path":"main.rs"}}]}),1);
    assert_eq!(out.ui_tools[0]["generation_ms"],1234);
    assert!(out.ui_tools[0]["execution_ms"].is_null());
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

// Sum the provider-reported counters across completed pre-finish rounds.
fn accumulate_execution_usage(total:&mut serde_json::Map<String,Value>,usage:Option<&Value>){
    for key in ["prompt_tokens","completion_tokens","total_tokens"]{
        if let Some(n)=usage.and_then(|v|v[key].as_u64()){
            let old=total.get(key).and_then(Value::as_u64).unwrap_or_default();
            total.insert(key.into(),json!(old.saturating_add(n)));
        }
    }
}
#[test]
fn execution_usage_sums_reported_rounds_without_inventing_missing_counts(){
    let mut total=serde_json::Map::new();
    accumulate_execution_usage(&mut total,Some(&json!({"prompt_tokens":10,"completion_tokens":3})));
    accumulate_execution_usage(&mut total,None);
    accumulate_execution_usage(&mut total,Some(&json!({"prompt_tokens":20,"completion_tokens":7})));
    assert_eq!(total.get("prompt_tokens"),Some(&json!(30)));
    assert_eq!(total.get("completion_tokens"),Some(&json!(10)));
    assert!(!total.contains_key("total_tokens"));
}

// Bound individual tool payloads, not the number of inference rounds or calls.
// Cancellation, idle detection and exact tool authorization still apply.
const MAX_TOOL_BYTES:usize=2*1024*1024;
#[derive(Default)]
struct TurnGuard{
    rounds:usize,
    assistant_confirmed:bool,
    // Provider IDs need only be unique within a response. Keep fingerprints
    // of effectful calls to reject ambiguous exact replays across rounds.
    effectful:BTreeSet<(String,[u8;32])>,
    rejected_replays:BTreeSet<String>,
    batch_rejection:Option<&'static str>,
    pending:BTreeMap<String,(String,Value)>,
    code_parent:Option<(String,usize)>,
    finished:bool,
}
fn call_id(s:&str)->bool{
    !s.is_empty()&&s.len()<=256&&!s.chars().any(|c|c.is_control()||c.is_whitespace())
}
fn allowed_tool(name:&str,cap:Capabilities)->bool{
    cap.work&&match name{
        "read"|"read_many"|"ls"|"grep"|"glob"|"load_skill"|"search_skills"|"finish_task"=>true,
        "read_image_quality"|"list_work_images"=>true,
        "lyra_codemode"=>!cap.review&&cap.code_mode,
        "read_group_context"=>cap.group_context,
        "update_group_context"=>cap.group_context&&!cap.review,
        "write"|"edit"|"mkdir"|"prepare_write"|"delete"=>!cap.review&&!cap.deny_mutation,
        "list_mcp_tools"|"call_mcp_tool"=>!cap.review&&cap.mcp,
        "ast_index"|"run_sandboxed_check"|"terminal_exec"|"terminal_poll"|"terminal_read"|"terminal_list"|"terminal_stop"|"terminal_forget"=>cap.native_checks,
        "terminal_stdin"=>cap.native_checks&&!cap.review,
        _=>false,
    }
}
fn effectful_tool(name:&str)->bool{
    matches!(name,"write"|"edit"|"mkdir"|"delete"|"update_group_context"|"call_mcp_tool"|"ast_index"|"run_sandboxed_check"|"terminal_exec"|"terminal_stdin"|"terminal_stop"|"terminal_forget")
}
fn file_mutation(name:&str)->bool{matches!(name,"write"|"edit"|"mkdir"|"delete"|"update_group_context")}
fn effect_fingerprint(name:&str,args:&Value)->io::Result<[u8;32]>{
    use sha2::{Digest,Sha256};
    let mut hash=Sha256::new();
    hash.update(name.as_bytes());hash.update([0]);
    hash.update(serde_json::to_vec(args)?);
    Ok(hash.finalize().into())
}
#[derive(Debug)]
struct RejectedToolBatch(&'static str);
impl std::fmt::Display for RejectedToolBatch{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str(self.0)}
}
impl std::error::Error for RejectedToolBatch{}
fn reject_batch(reason:&'static str)->io::Error{io::Error::other(RejectedToolBatch(reason))}
#[derive(Debug)]
pub(super) struct SettledToolRejection(String);
impl std::fmt::Display for SettledToolRejection{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{
        write!(f,"Pi rejected an invalid tool batch before execution: {}; previous guarded operations are settled; inspect completed changes and continue with remaining work",self.0)
    }
}
impl std::error::Error for SettledToolRejection{}
pub(super) fn settled_tool_rejection(error:&io::Error)->bool{
    error.get_ref().is_some_and(|e|e.is::<SettledToolRejection>())
}
#[derive(Debug)]
struct IncompleteAgentOutcome(String);
impl std::fmt::Display for IncompleteAgentOutcome{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{write!(f,"Pi exited without a terminal agent outcome ({})",self.0)}
}
impl std::error::Error for IncompleteAgentOutcome{}
/// A compact receipt from the installed extension can survive a missing
/// native agent_end frame. It never substitutes for the assistant message,
/// permits tool execution or converts an unfinished round to success.
fn confirmed_agent_end(native:bool,receipt:Option<(usize,&str)>,round:usize,reason:Option<&str>,inference_active:bool)->bool{
    round>0&&matches!(reason,Some("stop"|"length"))&&
        (native||!inference_active&&receipt.is_some_and(|(r,terminal)|r==round&&Some(terminal)==reason))
}
#[derive(Debug)]
pub(super) struct SettledWorkerFailure(pub(super) String);
impl std::fmt::Display for SettledWorkerFailure{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{
        write!(f,"{}; worker cleanup confirmed, no uncertain effects. Continue the chat with remaining work.",self.0)
    }
}
impl std::error::Error for SettledWorkerFailure{}
pub(super) fn settled_worker_failure(error:&io::Error)->bool{
    error.get_ref().is_some_and(|e|e.is::<SettledWorkerFailure>())
}
#[derive(Debug)]
pub(super) struct SettledApiFailure(pub(super) String);
impl std::fmt::Display for SettledApiFailure{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{
        write!(f,"{}; worker cleanup confirmed; previously confirmed changes remain. Continue with remaining work, not the original mutations.",self.0)
    }
}
impl std::error::Error for SettledApiFailure{}
pub(super) fn settled_api_failure(error:&io::Error)->bool{
    error.get_ref().is_some_and(|e|e.is::<SettledApiFailure>())
}
#[derive(Debug)]
struct LoopStopped;
impl std::fmt::Display for LoopStopped{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str("Lyra stopped repeated model behavior after a loop warning (5+3)")}
}
impl std::error::Error for LoopStopped{}
#[derive(Debug)]
struct SettledLoop;
impl std::fmt::Display for SettledLoop{
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str("Обнаружено зацикливание (5+3). Исполнитель остановлен; ранее подтвержденные изменения сохранены. Продолжите чат с уточненным подходом.")}
}
impl std::error::Error for SettledLoop{}
pub(super) fn settled_loop(error:&io::Error)->bool{error.get_ref().is_some_and(|e|e.is::<SettledLoop>())}
impl TurnGuard{
    fn start_round(&mut self)->io::Result<()>{
        if !self.pending.is_empty(){return Err(invalid(format!("Previous Pi tool round not settled (round {}, {} pending guarded call(s))",self.rounds,self.pending.len())))}
        self.rounds=self.rounds.checked_add(1).ok_or_else(||invalid("Pi round identity overflow"))?;
        self.assistant_confirmed=false;
        self.rejected_replays.clear();
        self.batch_rejection=None;
        Ok(())
    }
    fn assistant(&mut self,message:&Value,cap:Capabilities)->io::Result<()>{
        if !self.pending.is_empty(){return Err(invalid(format!("Previous Pi tool round not settled (round {}, {} pending guarded call(s))",self.rounds,self.pending.len())))}
        let blocks=message["content"].as_array().ok_or_else(||invalid("Invalid Pi assistant content"))?;
        let mut batch=BTreeMap::new();
        let mut effects=BTreeSet::new();
        let mut replays=BTreeSet::new();
        for block in blocks.iter().filter(|b|b["type"]=="toolCall"){
            let id=block["id"].as_str().filter(|s|call_id(s)).ok_or_else(||reject_batch("Invalid Pi tool call ID"))?;
            let name=block["name"].as_str().filter(|s|allowed_tool(s,cap)).ok_or_else(||reject_batch("Unknown or unauthorized Pi tool"))?;
            let args=&block["arguments"];
            if !args.is_object(){return Err(reject_batch("Tool arguments must be a JSON object"))}
            if serde_json::to_vec(args)?.len()>MAX_TOOL_BYTES{return Err(reject_batch("Tool arguments exceed 2 MiB"))}
            if batch.contains_key(id){return Err(reject_batch("Duplicate tool call ID within the same inference round"))}
            if effectful_tool(name){
                let key=(id.to_owned(),effect_fingerprint(name,args)?);
                if self.effectful.contains(&key){replays.insert(id.to_owned());}
                else{effects.insert(key);}
            }
            batch.insert(id.to_owned(),(name.to_owned(),args.clone()));
        }
        if batch.is_empty(){
            if message["stopReason"]=="toolUse"{return Err(invalid("Pi reported tool use without calls"))}
            return Ok(())
        }
        // A length-limited response can contain partial, salvage-parsed tool
        // arguments. Never authorize any of them, even if they look valid.
        if self.rounds==0{return Err(invalid("Unconfirmed Pi tool round: no inference round started"))}
        if self.finished{return Err(reject_batch("Tool calls after confirmed finish_task"))}
        if self.assistant_confirmed{return Err(invalid("Unconfirmed Pi tool round: a second assistant tool batch in the same round"))}
        match message["stopReason"].as_str(){
            Some("toolUse")=>{},
            Some("length")=>return Err(reject_batch("Tool arguments truncated by model output limit; no calls in this batch executed")),
            Some("stop")=>return Err(reject_batch("Provider returned tool calls with stop instead of toolUse; no calls in this batch executed")),
            _=>return Err(invalid("Unconfirmed Pi tool round: missing or unsuccessful assistant outcome")),
        }
        let has=|names:&[&str]|batch.values().any(|(name,_)|names.contains(&name.as_str()));
        // Valid but incorrectly grouped calls receive individual no-execution
        // results. Do not execute *any* member of an invalid batch.
        self.batch_rejection=if batch.len()!=1&&has(&["finish_task","ast_index","run_sandboxed_check","lyra_codemode","terminal_exec","terminal_stdin","terminal_stop","terminal_poll","terminal_read","terminal_list","terminal_forget"]){
            Some("Completion, native checks and Code Mode require separate tool rounds; retry only the necessary calls separately")
        }else if has(&["prepare_write"])&&has(&["write","edit"]){
            Some("prepare_write must precede mutation generation in a separate round; wait for its result before generating write/edit")
        }else{None};
        self.assistant_confirmed=true;
        if self.batch_rejection.is_none(){
            self.effectful.extend(effects);
            self.rejected_replays=replays;
        }
        self.pending=batch;
        Ok(())
    }
    // The parent is confirmed like any other model tool call. Keep it pending
    // until Pi reports the terminal event, and authorize only bounded read RPCs.
    fn begin_code(&mut self,args:&Value)->io::Result<()>{
        if self.finished||self.batch_rejection.is_some()||self.code_parent.is_some()||self.pending.len()!=1{
            return Err(invalid("Code Mode requires one confirmed standalone tool call"));
        }
        let id=args["id"].as_str().filter(|s|call_id(s)).ok_or_else(||invalid("Invalid Code Mode parent"))?;
        let code=args["code"].as_str().filter(|s|!s.trim().is_empty()&&s.len()<=65536)
            .ok_or_else(||invalid("Invalid Code Mode source"))?;
        if args.as_object().map_or(true,|o|o.len()!=2)||self.pending.get(id)!=Some(&("lyra_codemode".to_owned(),json!({"code":code}))){
            return Err(invalid("Code Mode source differs from confirmed assistant call"));
        }
        self.code_parent=Some((id.to_owned(),0));
        Ok(())
    }
    fn nested_code_read(&mut self,args:&Value)->io::Result<Value>{
        if self.finished{return Err(invalid("No tools after finish_task"))}
        let (parent,count)=self.code_parent.as_mut().ok_or_else(||invalid("Code Mode read without confirmed parent"))?;
        if args["id"].as_str()!=Some(parent.as_str())||self.pending.get(parent.as_str()).map(|v|v.0.as_str())!=Some("lyra_codemode")
            ||args.as_object().map_or(true,|o|o.len()!=3)||*count>=32{
            return Err(invalid("Invalid or exhausted Code Mode read capability"));
        }
        let name=args["tool"].as_str().filter(|s|matches!(*s,"read"|"ls"))
            .ok_or_else(||invalid("Only read and ls are allowed inside Code Mode"))?;
        let mut payload=args["arguments"].clone();
        let fields=payload.as_object_mut().ok_or_else(||invalid("Invalid Code Mode read arguments"))?;
        if !fields.get("path").and_then(Value::as_str).is_some_and(|p|!p.is_empty())
            ||fields.keys().any(|k|k!="path"&&(name!="read"||!matches!(k.as_str(),"offset"|"limit"))){
            return Err(invalid("Invalid Code Mode read fields"));
        }
        *count+=1;
        fields.insert("tool".to_owned(),json!(name));
        fields.insert("tool_call_id".to_owned(),json!(format!("{parent}/code/{count}")));
        Ok(json!({"title":"lyra:remote-file","placeholder":payload.to_string()}))
    }
    fn authorize(&mut self,event:&Value)->io::Result<(String,bool)>{
        if self.code_parent.is_some(){return Err(invalid("Direct tools cannot run inside a Code Mode round"))}
        if self.finished{return Err(invalid("No tools after finish_task"))}
        let raw=event["placeholder"].as_str().filter(|s|s.len()<=MAX_TOOL_BYTES)
            .ok_or_else(||invalid("Invalid Pi tool request payload"))?;
        let mut args:Value=serde_json::from_str(raw)?;
        let (id,name)=match event["title"].as_str(){
            Some("lyra:remote-file")=>{
                let fields=args.as_object_mut().ok_or_else(||invalid("Invalid Pi tool arguments"))?;
                let id=fields.remove("tool_call_id").and_then(|v|v.as_str().map(str::to_owned))
                    .filter(|s|call_id(s)).ok_or_else(||invalid("Missing Pi tool call ID"))?;
                let name=fields.remove("tool").and_then(|v|v.as_str().map(str::to_owned))
                    .ok_or_else(||invalid("Missing Pi tool name"))?;
                (id,name)
            }
            Some("lyra:finish-task")=>{
                let (id,(name,_))=if self.batch_rejection.is_some(){
                    self.pending.iter().find(|(_, (name,expected))|name=="finish_task"&&expected==&args)
                }else{self.pending.iter().next().filter(|_|self.pending.len()==1)}
                    .ok_or_else(||invalid("No confirmed finish_task call"))?;
                if name!="finish_task"{return Err(invalid("Unexpected completion request"))}
                (id.clone(),name.clone())
            }
            _=>return Err(invalid("Unexpected Client Pi tool capability")),
        };
        let expected=self.pending.remove(&id).ok_or_else(||invalid("Unconfirmed or repeated Pi tool request"))?;
        if expected!=(name.clone(),args){return Err(invalid("Pi tool RPC differs from confirmed assistant call"))}
        Ok((name,self.rejected_replays.remove(&id)))
    }
    // Pi can reject malformed arguments before the guarded extension is
    // called. Its terminal error event settles that exact pending call,
    // but does not authorize an RPC or claim that a mutation ran.
    fn skipped_tool(&mut self,event:&Value)->io::Result<bool>{
        let Some(id)=event["toolCallId"].as_str() else{return Ok(false)};
        let Some((name,_))=self.pending.get(id) else{return Ok(false)};
        if event["toolName"].as_str()!=Some(name.as_str()){
            return Err(invalid("Pi terminal tool event differs from pending call"))
        }
        if name=="lyra_codemode"&&self.code_parent.as_ref().is_some_and(|(parent,_)|parent==id){
            self.code_parent=None;
            self.pending.remove(id);
            return Ok(true)
        }
        if event["isError"]!=true{
            return Err(invalid("Pi reported success without a guarded tool RPC"))
        }
        let (name,args)=self.pending.remove(id).expect("matched pending tool");
        let replay=self.rejected_replays.remove(id);
        if self.batch_rejection.is_none()&&!replay&&effectful_tool(&name){
            self.effectful.remove(&(id.to_owned(),effect_fingerprint(&name,&args)?));
        }
        Ok(true)
    }
    fn settled(&self)->io::Result<()>{
        if !self.pending.is_empty(){return Err(invalid("Pi exited with unexecuted tool calls"))}
        Ok(())
    }
}

async fn run_text(spec:TextRun<'_>,publish:impl FnMut(&Output))->io::Result<Output>{
    run_session(spec,Capabilities::default(),None,None,|_|Err(invalid("No tools in Chat")),publish,|_,_|Err(invalid("No finish_task in Chat"))).await
}
pub(super) async fn run_work(spec:TextRun<'_>,cap:Capabilities,mcp_diagnostics:&str,tools:impl FnMut(&Value)->io::Result<Value>,publish:impl FnMut(&Output),on_finish:impl FnMut(&Value,Option<Value>)->io::Result<()>)->io::Result<Output>{
    if !cap.work{return Err(invalid("Work requires explicit capabilities"))}
    run_session(spec,cap,Some(mcp_diagnostics),None,tools,publish,on_finish).await
}
async fn run_session(spec:TextRun<'_>,cap:Capabilities,mcp_diagnostics:Option<&str>,visuals:Option<(Vec<Value>,media_store::ChatImageQuality)>,mut tools:impl FnMut(&Value)->io::Result<Value>,mut publish:impl FnMut(&Output),mut on_finish:impl FnMut(&Value,Option<Value>)->io::Result<()>)->io::Result<Output>{
    (spec.check)()?;
    if spec.stop.load(Ordering::Acquire){return Err(io::Error::other(SettledCancellation))}
    if spec.prompt.trim().is_empty()||spec.prompt.len()>128*1024{return Err(invalid("Invalid Client Pi prompt"))}
    let prepared=Prepared::new(spec.target.provider(spec.model),spec.model,spec.context_tokens,spec.instructions)?;
    let (run,mut process)=prepared.spawn(spec.runtime,spec.history,cap,visuals.as_ref().map(|(_,q)|*q))?;
    let api_target=matches!(&spec.target,pi_broker::Target::Api(_)|pi_broker::Target::Webui(_));
    let mut broker=Broker::new(spec.target,spec.project.into(),spec.model.into(),spec.context_tokens,cap.work,spec.thinking,spec.check.clone());
    let mut out=Output::default();
    if let Some(summary)=mcp_diagnostics{
        out.ui_tools.push(json!({"id":"mcp-diagnostics","kind":"tool","name":"mcp_diagnostics","round":0,"phase":"returned","status":"ok","target":if cap.mcp{"Доступен"}else{"Нет инструментов"},"argument_bytes":0,"result":summary}));
        publish(&out);
    }
    let mut guard=TurnGuard::default();
    let mut image_ids=BTreeSet::<String>::new();
    let mut execution_usage=serde_json::Map::new();
    let mut possible_effects=false;
    let mut uncertain_effects=false;
    let mut effect_in_flight=false;
    let mut tool_loop=ToolLoop::default();
    let mut thinking_loop=TextLoop::default();let mut text_loop=TextLoop::default();
    let mut argument_started:BTreeMap<usize,std::time::Instant>=BTreeMap::new();
    let mut prepared_at:Option<std::time::Instant>=None;
    let mut tool_replied_at:Option<std::time::Instant>=None;
    let mut reply_gap_ms:Option<u64>=None;
    let mut text_warning=false;
    let result:io::Result<()> = async{
        let legacy=tokio::select!{
            ready=wait_ready(&mut process)=>ready?,
            error=cancelled(&spec.check,spec.stop)=>return Err(error),
        };
        let visual_chat=visuals.is_some();
        let mut prepared_hashes:Option<Vec<String>>=None;
        let mut prompt=json!({"id":"task","type":"prompt","message":spec.prompt});
        if let Some((images,_))=visuals{prompt["images"]=json!(images);}
        rpc_send(process.stdin(),prompt).await.map_err(invalid)?;
        let mut awaiting_provider=true;
        let deadline=tokio::time::Instant::now()+Duration::from_secs(90);
        let mut ended=false;
        let mut compact_end:Option<(usize,&'static str)>=None;
        loop{
            let next=async{
                if awaiting_provider{
                    tokio::time::timeout_at(deadline,process.next_event(true)).await
                        .map_err(|_|invalid("Client Pi did not submit an inference request"))?.map_err(invalid)
                }else{broker.wait_event(process.next_event(true),|phase,timing,wire|{if let Some(phase)=phase{record_recovery_phase(&mut out,guard.rounds,phase);out.phase=Some(if phase=="generating"&&(tool_loop.warned()||text_warning){"loop_warning"}else{phase});}out.watchdog=Some(timing);if cap.work{out.set_wire_previews(guard.rounds,wire);}publish(&out);}).await?.map_err(invalid)}
            };
            let event=tokio::select!{
                event=next=>event?,
                error=cancelled(&spec.check,spec.stop)=>return Err(error),
            };
            let Some(event)=event else{break};
            match event["type"].as_str(){
                Some("lyra_inference_request")=>{
                    if event["operation"]=="start"{
                        if visual_chat{
                            let expected=prepared_hashes.as_ref().ok_or_else(||invalid("Chat image quality preparation did not complete; no request sent"))?;
                            if &chat_wire_image_hashes(&event["body"])?!=expected{
                                return Err(invalid("Pi changed prepared Chat images; no request sent"))
                            }
                        }
                        if ended{return Err(invalid("Inference after terminal agent outcome"))}
                        guard.start_round()?;
                        compact_end=None;
                        if let Some(prepared)=prepared_at.take(){
                            lyra_protocol::client_connection::connection_log(&format!("client: prepare_write to next inference round={} gap_ms={}",guard.rounds,prepared.elapsed().as_millis()));
                        }
                        reply_gap_ms=tool_replied_at.take().map(|replied|replied.elapsed().as_millis() as u64);
                        if let Some(ms)=reply_gap_ms{
                            lyra_protocol::client_connection::connection_log(&format!("client: tool reply to next inference round={} gap_ms={ms}",guard.rounds));
                        }
                        awaiting_provider=false;
                    }
                    let response=tokio::select!{
                        result=broker.handle_with_progress(&event,|phase,timing,wire|{if let Some(phase)=phase{record_recovery_phase(&mut out,guard.rounds,phase);out.phase=Some(if phase=="generating"&&(tool_loop.warned()||text_warning){"loop_warning"}else{phase});}out.watchdog=Some(timing);if cap.work{out.set_wire_previews(guard.rounds,wire);}publish(&out);})=>result?,
                        error=cancelled(&spec.check,spec.stop)=>return Err(error),
                    };
                    if let Some(diagnostic)=broker.take_diagnostic(){
                        record_inference_diagnostic(&mut out,guard.rounds,reply_gap_ms.take(),diagnostic);publish(&out);
                    }
                    if !broker.has_active_inference()&&out.watchdog.take().is_some(){publish(&out);}
                    let failed=response["ok"]!=true;
                    let error=response["error"].as_str().unwrap_or("Client Pi inference rejected").to_owned();
                    rpc_send(process.stdin(),response).await.map_err(invalid)?;
                    if failed{return Err(invalid(error))}
                }
                Some("extension_ui_request") if event["method"]=="input"&&matches!(event["title"].as_str(),Some("lyra:code-start"|"lyra:code-read"))=>{
                    if !cap.work||cap.review||ended{return Err(invalid("Code Mode is unavailable in this session"))}
                    (spec.check)()?;
                    if spec.stop.load(Ordering::Acquire){return Err(io::Error::other(StopRequested))}
                    let id=event["id"].as_str().filter(|s|!s.is_empty()&&s.len()<=256).ok_or_else(||invalid("Invalid Code Mode RPC identity"))?;
                    let raw=event["placeholder"].as_str().filter(|s|s.len()<=MAX_TOOL_BYTES).ok_or_else(||invalid("Invalid Code Mode RPC payload"))?;
                    let args:Value=serde_json::from_str(raw)?;
                    broker.drain().await?;
                    (spec.check)()?;
                    if spec.stop.load(Ordering::Acquire){return Err(io::Error::other(StopRequested))}
                    let result=if event["title"]=="lyra:code-start"{
                        if let Some(reason)=guard.batch_rejection{
                            let parent=args["id"].as_str().ok_or_else(||invalid("Invalid Code Mode parent"))?;
                            if args.as_object().map_or(true,|o|o.len()!=2)||guard.pending.get(parent)!=Some(&("lyra_codemode".to_owned(),json!({"code":args["code"]}))){
                                return Err(invalid("Code Mode source differs from confirmed assistant call"))
                            }
                            // The SDK emits a terminal error for this rejected
                            // parent; no nested read capability is opened.
                            lyra_workspace::pi_process::rpc_reply(process.stdin(),id,json!({"ok":false,"message":reason})).await.map_err(invalid)?;
                            continue
                        }
                        guard.begin_code(&args)?;
                        if let Some(row)=out.ui_tools.iter_mut().find(|row|row["round"]==json!(guard.rounds)&&row["call_id"]==args["id"]){
                            row["phase"]=json!("executing");
                        }
                        out.watchdog=None;out.phase=Some("executing_tool");publish(&out);
                        json!({"ok":true})
                    }else{
                        let request=guard.nested_code_read(&args)?;
                        tools(&request)?
                    };
                    (spec.check)()?;
                    if spec.stop.load(Ordering::Acquire){return Err(io::Error::other(StopRequested))}
                    let result=if result["image"].as_str().is_some_and(|s|s.len()>1536*1024){
                        json!({"ok":false,"error":"Large image requires a direct read tool call to save the original in Work."})
                    }else{result};
                    if serde_json::to_vec(&result)?.len()>MAX_TOOL_BYTES{return Err(invalid("Code Mode read exceeds transport budget"))}
                    lyra_workspace::pi_process::rpc_reply(process.stdin(),id,result).await.map_err(invalid)?;
                }
                Some("extension_ui_request") if event["method"]=="input"=>{
                    if !cap.work{return Err(invalid("Unexpected tool request from text-only Client Pi"))}
                    (spec.check)()?;
                    if spec.stop.load(Ordering::Acquire){return Err(io::Error::other(StopRequested))}
                    let id=event["id"].as_str().filter(|s|!s.is_empty()&&s.len()<=256).ok_or_else(||invalid("Invalid Pi tool request identity"))?;
                    if ended{return Err(invalid("Tool request after terminal agent outcome"))}
                    let (name,replay_rejected)=guard.authorize(&event)?;
                    // Confirm transport cleanup before any tool effects.
                    let draining_since=std::time::Instant::now();
                    broker.drain().await?;
                    let drain_ms=draining_since.elapsed().as_millis();
                    (spec.check)()?;
                    if spec.stop.load(Ordering::Acquire){return Err(io::Error::other(StopRequested))}
                    use lyra_protocol::work_activity::{ToolActivity,ToolPhase,push_recent};
                    if let Some(item)=ToolActivity::new(&name,ToolPhase::Executing){push_recent(&mut out.tool_activity,item);publish(&out);}
                    let args:Value=serde_json::from_str(event["placeholder"].as_str().unwrap_or_default())?;
                    let call=args["tool_call_id"].as_str();
                    let preview_index=out.ui_tools.iter().position(|v|v["phase"]=="queued"&&call.is_some_and(|id|v["call_id"]==id)).or_else(||if call.is_none(){out.ui_tools.iter().position(|v|v["name"]==name&&v["phase"]=="queued")}else{None});
                    if let Some(i)=preview_index{out.ui_tools[i]["phase"]=json!("executing");publish(&out);}
                    // Only a read-only history can be classified as an ordinary
                    // idle failure after confirmed process/transport cleanup.
                    let prior_possible_effects=possible_effects;
                    effect_in_flight=guard.batch_rejection.is_none()&&!replay_rejected&&effectful_tool(&name);
                    possible_effects|=effect_in_flight;
                    out.watchdog=None;out.phase=Some("executing_tool");publish(&out);
                    let executing_since=std::time::Instant::now();
                    let mut result=if let Some(reason)=guard.batch_rejection{
                        json!({"ok":false,"error":"INVALID_TOOL_ROUND","message":format!("Not executed: {reason}"),"mutation_applied":false})
                    }else if replay_rejected{
                        json!({"ok":false,"error":"REPEATED_TOOL_CALL","message":"Repeated effectful call with the same provider ID and arguments was not executed.","guidance":"Inspect the previous tool result and current file state. Do not replay the old mutation or external action. Continue only with a corrected, necessary operation.","mutation_applied":false})
                    }else if name=="read_image_quality"{
                        let mut arguments=args.clone();
                        if let Some(fields)=arguments.as_object_mut(){fields.remove("tool");fields.remove("tool_call_id");}
                        let mut visual=match media_store::quality_request(&arguments){
                            Some((asset,quality)) if image_ids.contains(asset)=>{
                                match crate::CLIENT_DATA.get().and_then(|base|media_store::quality_result(base,spec.project,asset,quality).ok()){
                                    Some(value)=>value,
                                    None=>json!({"ok":false,"error":"Saved image unavailable"}),
                                }
                            },
                            Some(_)=>tools(&event)?,
                            _=>json!({"ok":false,"error":"Use an exact saved image ID, valid quality and optionally an original pixel region."}),
                        };
                        media_store::attach_image_region(&arguments,&mut visual);
                        visual
                    }else{tools(&event)?};
                    let execution_ms=executing_since.elapsed().as_millis();
                    // A returned guarded file success or an explicit no-write
                    // rejection has a known result. External tools/checks remain
                    // conservative because a return does not prove their effects.
                    let rejected_before_execution=(file_mutation(&name)||name=="call_mcp_tool")&&result["ok"]!=true&&result["mutation_applied"]==false;
                    if rejected_before_execution{possible_effects=prior_possible_effects;}
                    uncertain_effects|=effect_in_flight&&!rejected_before_execution&&(!file_mutation(&name)||result["ok"]!=true);
                    effect_in_flight=false;
                    if spec.stop.load(Ordering::Acquire){return Err(io::Error::other(StopRequested))}
                    (spec.check)()?;
                    // Capture originals before the Pi transport's smaller budget.
                    let base=preview_index.and_then(|_|crate::CLIENT_DATA.get()).map(|p|p.as_path());
                    let captured=media_store::prepare_visual_result(base,spec.project,&name,&mut result)?;
                    for asset in &captured.assets{
                        image_ids.insert(asset.id().to_owned());
                    }
                    // Only trusted image-producing tools use the larger
                    // private pipe. Tool argument and provider budgets stay bounded.
                    let result_limit=if matches!(name.as_str(),"read"|"call_mcp_tool"|"read_image_quality"){
                        media_store::VISUAL_RPC_LIMIT
                    }else{MAX_TOOL_BYTES};
                    (spec.check)()?;
                    if spec.stop.load(Ordering::Acquire){return Err(io::Error::other(StopRequested))}
                    if serde_json::to_vec(&result)?.len()>result_limit{return Err(invalid("Pi tool result exceeds transport budget; do not replay"))}
                    if name=="finish_task"&&result["ok"]==true{guard.finished=true;}
                    let loop_signal=if name=="read"&&result["image"].is_string()&&result["lyra_image_id"].is_string(){
                        tool_loop.observe(&name,&args,&json!({"ok":true,"image_id":result["lyra_image_id"]}))
                    }else{tool_loop.observe(&name,&args,&result)};
                    if loop_signal==Signal::Warn||text_warning{
                        if name!="finish_task"{result["loop_warning"]=json!(loop_detector::NOTICE);}
                        text_warning=false;
                    }
                    if serde_json::to_vec(&result)?.len()>result_limit{return Err(invalid("Pi tool result exceeds transport budget; do not replay"))}
                    if let Some(i)=preview_index{
                        let row=&mut out.ui_tools[i];row["phase"]=json!("returned");row["status"]=json!(if result["ok"]==true&&!(name=="call_mcp_tool"&&result["result"]["is_error"]==true){"ok"}else{"error"});
                        if !replay_rejected{row["execution_ms"]=json!(execution_ms as u64);}
                        row["drain_ms"]=json!(drain_ms as u64);
                        // Only compact references enter the durable timeline.
                        if !captured.assets.is_empty(){row["image_assets"]=json!(captured.assets);}
                        if captured.omitted{row["image_assets_omitted"]=json!(true);}
                        if captured.model_omitted>0{row["image_model_omitted"]=json!(captured.model_omitted);}

                        if name=="list_mcp_tools"&&result["ok"]==true{
                            let names=result["result"]["servers"].as_array().into_iter().flatten().flat_map(|server|server["tools"].as_array().into_iter().flatten().filter_map(move|tool|Some(format!("{} / {}",server["name"].as_str()?,tool["name"].as_str()?)))).collect::<Vec<_>>().join("\n");
                            let (output,clipped)=preview_text(&names,4096);row["result"]=json!(if clipped{format!("{output}\n…")}else{output.to_owned()});
                        }else if name=="list_mcp_tools"&&result["ok"]!=true{
                            row["result"]=json!("MCP catalog unavailable; check the server status in Client settings");
                        }else if name=="call_mcp_tool"&&result["result"]["is_error"]==true{
                            row["result"]=json!("MCP server returned a tool error; the agent received the result. Do not replay blindly.");
                        }else if file_preview(&name)||(result["ok"]!=true&&(name=="terminal_exec"||name=="call_mcp_tool"||guard.batch_rejection.is_some())){
                            let output=result["text"].as_str().or_else(||result["message"].as_str()).or_else(||result["error"].as_str()).unwrap_or_default();
                            let (output,clipped)=preview_text(output,4096);
                            if !output.is_empty(){row["result"]=json!(if clipped{format!("{output}\n… (вывод сокращён)")}else{output.to_owned()});}
                        }
                    }
                    out.phase=Some(if tool_loop.warned(){"loop_warning"}else{"awaiting_provider"});
                    if let Some(item)=out.tool_activity.last_mut(){item.mark_returned();}
                    publish(&out);
                    if name=="finish_task"&&guard.finished{
                        // Persist completion before replying to the tool. A later
                        // report failure must never roll back this accepted receipt.
                        let receipt=result.get("worker_receipt").ok_or_else(||invalid("Missing sealed finish_task receipt"))?;
                        on_finish(receipt,(!execution_usage.is_empty()).then(||Value::Object(execution_usage.clone())))?;
                    }
                    if name=="prepare_write"&&result["ok"]==true{prepared_at=Some(std::time::Instant::now());}
                    let replying_since=std::time::Instant::now();
                    lyra_workspace::pi_process::rpc_reply(process.stdin(),id,result).await.map_err(invalid)?;
                    tool_replied_at=Some(std::time::Instant::now());
                    lyra_protocol::client_connection::connection_log(&format!("client: tool timing round={} drain_ms={drain_ms} execution_ms={execution_ms} reply_ms={}",guard.rounds,replying_since.elapsed().as_millis()));
                    if !guard.finished&&loop_signal==Signal::Stop{return Err(io::Error::other(LoopStopped))}
                }
                Some("extension_ui_request") if visual_chat&&event["method"]=="notify"&&event["message"].as_str().is_some_and(|s|s.starts_with("lyra:chat-images-prepared:"))=>{
                    let raw=event["message"].as_str().unwrap_or_default().trim_start_matches("lyra:chat-images-prepared:");
                    if raw.len()>512||prepared_hashes.is_some(){return Err(invalid("Unexpected Chat image preparation receipt"))}
                    let hashes:Vec<String>=serde_json::from_str(raw)?;
                    if hashes.len()>media_store::MAX_ATTACHMENTS||hashes.iter().any(|id|id.len()!=64||!id.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))){
                        return Err(invalid("Invalid Chat image preparation receipt"))
                    }
                    prepared_hashes=Some(hashes);
                },
                Some("extension_ui_request") if event["method"]=="notify"&&event["message"].as_str().is_some_and(|s|s.starts_with("lyra:agent-end:"))=>{
                    let terminal=match event["message"].as_str(){
                        Some("lyra:agent-end:stop")=>"stop",
                        Some("lyra:agent-end:length")=>"length",
                        Some("lyra:agent-end:error")=>"error",
                        Some("lyra:agent-end:aborted")=>"aborted",
                        Some("lyra:agent-end:unfinished")=>"unfinished",
                        _=>return Err(invalid("Invalid compact Pi agent outcome")),
                    };
                    compact_end=Some((guard.rounds,terminal));
                },
                Some("extension_error")=>return Err(invalid("Client Pi extension failed")),
                Some("tool_execution_start"|"tool_execution_end") if !cap.work=>return Err(invalid("Client Pi tool boundary failed")),
                Some("tool_execution_end")=>{
                    let completed_code=event["toolName"]=="lyra_codemode"&&guard.code_parent.as_ref().is_some_and(|(id,_)|event["toolCallId"].as_str()==Some(id.as_str()));
                    if guard.skipped_tool(&event)?{
                        let call=event["toolCallId"].as_str();
                        if let Some(row)=out.ui_tools.iter_mut().find(|row|row["round"]==json!(guard.rounds)&&(row["phase"]=="queued"||completed_code&&row["phase"]=="executing")&&call.is_some_and(|id|row["call_id"]==id)){
                            row["phase"]=json!("returned");
                            row["status"]=json!(if completed_code&&event["isError"]!=true{"ok"}else{"error"});
                            row["result"]=json!(if completed_code{"Code Mode finished; only guarded reads were permitted."}else{"Pi rejected the tool before guarded execution. No file mutation or external tool call was performed by Lyra."});
                        }
                        if completed_code{out.phase=Some("awaiting_provider");}
                        publish(&out);
                    }
                },
                Some("response") if event["id"]=="task"&&event["success"]==false=>return Err(invalid("Pi rejected the prompt")),
                Some("message_start") if event["message"]["role"]=="assistant"=>{
                    thinking_loop=TextLoop::default();text_loop=TextLoop::default();argument_started.clear();
                    let activity=std::mem::take(&mut out.tool_activity);let previews=std::mem::take(&mut out.ui_tools);let phase=out.phase;let watchdog=out.watchdog;let wire=std::mem::take(&mut out.wire_file_previews);out=Output::default();out.phase=phase;out.watchdog=watchdog;out.wire_file_previews=wire;out.tool_activity=activity;out.ui_tools=previews;publish(&out);
                }
                Some("message_update")=>{
                    let update=&event["assistantMessageEvent"];
                    if cap.work{
                        update_draft_preview(&mut out,update,guard.rounds);
                        if matches!(update["type"].as_str(),Some("toolcall_start"|"toolcall_delta"|"toolcall_end")){
                            if let Some(index)=update["contentIndex"].as_u64().and_then(|i|usize::try_from(i).ok()).filter(|i|*i<128){
                                let started=argument_started.entry(index).or_insert_with(std::time::Instant::now);
                                if let Some(row)=out.ui_tools.iter_mut().find(|row|row["id"]==row_id(guard.rounds,index)&&row["kind"]=="tool"){
                                    row["generation_ms"]=json!(started.elapsed().as_millis() as u64);
                                }
                            }
                        }
                        publish(&out);
                    }
                    if let Some(delta)=update["delta"].as_str(){
                        match update["type"].as_str(){
                            Some("text_delta")=>append(&mut out.text,delta)?,
                            Some("thinking_delta")=>append(&mut out.reasoning,delta)?,
                            _=>{},
                        }
                        let signal=if cap.work{match update["type"].as_str(){
                            Some("thinking_delta")=>thinking_loop.observe(delta),
                            Some("text_delta")=>text_loop.observe(delta),
                            _=>Signal::None,
                        }}else{Signal::None};
                        if signal==Signal::Warn{out.phase=Some("loop_warning");text_warning=true;}
                        if signal==Signal::Stop{publish(&out);return Err(io::Error::other(LoopStopped))}
                        if signal==Signal::None&&out.phase==Some("loop_warning")&&!tool_loop.warned()&&!thinking_loop.warned()&&!text_loop.warned(){out.phase=Some("generating");text_warning=false;}
                        publish(&out);
                    }
                }
                Some("message_end") if event["message"]["role"]=="assistant"=>{
                    if let Err(error)=guard.assistant(&event["message"],cap){
                        if cap.work&&error.get_ref().is_some_and(|e|e.is::<RejectedToolBatch>()){
                            confirmed_previews(&mut out,&event["message"],guard.rounds);
                            for row in out.ui_tools.iter_mut().filter(|v|v["round"]==json!(guard.rounds)&&v["kind"]=="tool"&&v["phase"]=="queued"){
                                row["phase"]=json!("returned");row["status"]=json!("error");row["result"]=json!(format!("Not executed: {error}"));
                            }
                        }
                        return Err(error)
                    }
                    if cap.work{confirmed_previews(&mut out,&event["message"],guard.rounds);}
                    final_message(&mut out,&event["message"],cap.work)?;
                    if cap.work&&!guard.finished{
                        accumulate_execution_usage(&mut execution_usage,out.usage.as_ref());
                    }
                    publish(&out);
                }
                Some("agent_end")=>{
                    guard.settled()?;
                    ended=true;
                    out.watchdog=None;out.phase=Some("finishing");publish(&out);
                    if legacy{rpc_send(process.stdin(),json!({"type":"get_state"})).await.map_err(invalid)?;}
                }
                _=>{},
            }
        }
        guard.settled()?;
        if !confirmed_agent_end(ended,compact_end,guard.rounds,out.finish_reason.as_deref(),broker.has_active_inference()){
            let reason=match out.finish_reason.as_deref(){
                Some("stop")=>"stop",Some("length")=>"length",Some("toolUse")=>"toolUse",_=>"missing",
            };
            let receipt=compact_end.map(|(_,reason)|reason).unwrap_or("missing");
            return Err(io::Error::other(IncompleteAgentOutcome(format!("rounds={}, last assistant={}, native agent_end={}, compact outcome={}, inference active={}",guard.rounds,reason,ended,receipt,broker.has_active_inference()))))
        }
        Ok(())
    }.await;
    if let Err(error)=result{
        // Stop the confined process before importing any history. A lost
        // engine stream is reconciled, never replayed on another node.
        let idle=pi_broker::idle_timeout(&error);
        let looping=error.get_ref().is_some_and(|e|e.is::<LoopStopped>())||pi_broker::raw_loop_stopped(&error);
        let wire_limit=pi_broker::wire_limit_reached(&error);
        out.watchdog=None;out.phase=Some(if idle{"inference_idle_cleanup"}else if looping{"loop_cleanup"}else{"finishing"});publish(&out);
        let api_failure=super::api_stream::api_failure(&error);
        process.terminate_protected().await.map_err(invalid)?;
        let error=if let Some(incomplete)=error.get_ref().and_then(|e|e.downcast_ref::<IncompleteAgentOutcome>()){
            let summary=process.protected_exit_summary().await;
            io::Error::other(IncompleteAgentOutcome(format!("{}; {}",incomplete.0,summary)))
        }else{error};
        // A typed API transport error from drain is returned only after the
        // blocking reader joined. Do not mask an unrelated cleanup failure.
        let cleanup_result=broker.drain().await;
        if let Some(diagnostic)=broker.take_diagnostic(){
            record_inference_diagnostic(&mut out,guard.rounds,reply_gap_ms.take(),diagnostic);publish(&out);
        }
        if let Err(cleanup)=cleanup_result{
            if !(api_target&&(idle||api_failure||stop_requested(&error))&&super::api_stream::api_failure(&cleanup)){
                return Err(cleanup)
            }
        }
        if spec.history.is_some(){run.commit_history()?;}
        let uncertain_effects=uncertain_effects||effect_in_flight;
        if stop_requested(&error)&&!uncertain_effects{return Err(io::Error::other(SettledCancellation))}
        if idle&&!possible_effects{return Err(io::Error::other(pi_broker::SettledIdle))}
        if api_target&&(api_failure||idle)&&!uncertain_effects&&guard.pending.is_empty()&&guard.code_parent.is_none(){
            return Err(io::Error::other(SettledApiFailure(error.to_string())))
        }
        if wire_limit&&!possible_effects{return Err(io::Error::other(pi_broker::SettledWireLimit))}
        if looping&&!uncertain_effects{return Err(io::Error::other(SettledLoop))}
        if !uncertain_effects&&error.get_ref().is_some_and(|e|e.is::<RejectedToolBatch>()){
            return Err(io::Error::other(SettledToolRejection(error.to_string())))
        }
        if cap.work&&!uncertain_effects&&(!possible_effects||error.get_ref().is_some_and(|e|e.is::<IncompleteAgentOutcome>())){
            return Err(io::Error::other(SettledWorkerFailure(error.to_string())))
        }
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
pub(super) async fn negotiate(handle:&Handle,project:&str,model:&str,work:bool,thinking:Option<&str>,check:&Check,stop:&AtomicBool)->io::Result<u32>{
    check()?;
    if stop.load(Ordering::Acquire){return Err(io::Error::other(SettledCancellation))}
    if thinking.is_some()&&!handle.compute_status().is_some_and(|s|s["thinking_override_supported"]==true){
        return Err(invalid("Update selected Compute before using per-task thinking overrides"));
    }
    let response=tokio::select!{
        result=handle.call(Request::InferencePlan{project_id:project.into(),model:model.into(),work,thinking:thinking.map(str::to_owned)},Duration::from_secs(180))=>result?,
        error=cancelled(check,stop)=>return Err(if stop_requested(&error){io::Error::other(SettledCancellation)}else{error}),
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
    let builder=fs::DirBuilder::new();
    #[cfg(unix)]
    let builder={
        use std::os::unix::fs::DirBuilderExt;
        let mut builder=builder;
        builder.mode(0o700);
        builder
    };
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

/// Hash actual inline image URLs in provider order; check the prepared
/// prompt's bytes, not just its claimed quality. Never log image data.
fn chat_wire_image_hashes(body:&Value)->io::Result<Vec<String>>{
    use sha2::{Digest,Sha256};
    let messages=body["messages"].as_array().or_else(||body["input"].as_array()).ok_or_else(||invalid("Missing Chat messages"))?;
    let mut hashes=Vec::new();let mut total=0usize;
    for message in messages{
        for part in message["content"].as_array().into_iter().flatten(){
            let url=match part["type"].as_str(){
                Some("image_url")=>part["image_url"]["url"].as_str(),
                Some("input_image")=>part["image_url"].as_str(),
                _=>continue,
            }.filter(|s|lyra_protocol::client_link::valid_inline_image(s)).ok_or_else(||invalid("Invalid Chat image URL"))?;
            total=total.saturating_add(url.len());
            if total>8*1024*1024+256||hashes.len()>=media_store::MAX_ATTACHMENTS{return Err(invalid("Chat image wire budget exceeded"))}
            hashes.push(format!("{:x}",Sha256::digest(url.as_bytes())));
        }
    }
    Ok(hashes)
}

#[test]
fn visual_chat_verifies_exact_inline_wire_images_for_both_protocols(){
    let url="data:image/png;base64,YQ==";
    let completion=json!({"messages":[{"role":"user","content":[{"type":"text","text":"inspect"},{"type":"image_url","image_url":{"url":url}}]}]});
    let responses=json!({"input":[{"role":"user","content":[{"type":"input_image","image_url":url}]}]});
    let expected=chat_wire_image_hashes(&completion).unwrap();
    assert_eq!(expected.len(),1);
    assert_eq!(chat_wire_image_hashes(&responses).unwrap(),expected);
    assert_ne!(chat_wire_image_hashes(&json!({"input":[{"role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,Yg=="}]}]})).unwrap(),expected);
    assert!(chat_wire_image_hashes(&json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"https://example.com/image.png"}}]}]})).is_err());
    assert!(chat_wire_image_hashes(&json!({"messages":[{"role":"user","content":"plain"}]})).unwrap().is_empty());
}

/// A visual Chat turn is tool-free and stateless in Pi. Only confirmed
/// text history plus explicitly attached images crosses the selected node.
/// Do not persist base64 in native sessions or replay it on later turns.
pub(super) async fn run_visual_chat(runtime:&Runtime,target:Target,context_tokens:Option<u32>,project:&str,model:&str,messages:&[Value],assets:&[media_store::ImageAsset],quality:media_store::ChatImageQuality,thinking:Option<String>,
    check:Check,stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    check()?;
    let context_tokens=match (&target,context_tokens){
        (Target::Compute(handle),None)=>negotiate(handle,project,model,false,thinking.as_deref(),&check,stop).await?,
        (Target::Api(_)|Target::Webui(_),Some(tokens))=>tokens,
        _=>return Err(invalid("Invalid visual Chat target")),
    };
    media_store::validate_chat_quality(assets,quality)?;
    let base=crate::data_directory();let scope=project.to_owned();let assets=assets.to_vec();
    let images=tokio::task::spawn_blocking(move||media_store::chat_prompt_images(&base,&scope,&assets)).await.map_err(|e|invalid(e.to_string()))??;
    check()?;
    if stop.load(Ordering::Acquire){return Err(io::Error::other(SettledCancellation))}
    let (instructions,prompt)=chat_instructions(messages,false)?;
    run_session(TextRun{runtime,target,project,model,context_tokens,thinking,instructions:&instructions,prompt:&prompt,history:None,check,stop},
        Capabilities{image_input:true,..Default::default()},None,Some((images,quality)),|_|Err(invalid("No tools in Chat")),publish,|_,_|Err(invalid("No finish_task in Chat"))).await
}

/// External egress is limited to the currently authorized visible chat
/// context. Do not copy native reasoning history across different nodes.
pub(super) async fn run_api_chat(runtime:&Runtime,profile:super::api_catalog::Profile,project:&str,model:&str,messages:&[Value],
    check:Check,stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    let context_tokens=profile.context_for(model);
    run_external_chat(runtime,Target::Api(profile),context_tokens,project,model,messages,check,stop,publish).await
}
pub(super) async fn run_external_chat(runtime:&Runtime,target:Target,context_tokens:u32,project:&str,model:&str,messages:&[Value],
    check:Check,stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    let (instructions,prompt)=chat_instructions(messages,false)?;
    run_text(TextRun{runtime,target,project,model,context_tokens,thinking:None,
        instructions:&instructions,prompt:&prompt,history:None,check,stop},publish).await
}

/// The existing durable Client conversation remains the UI source of truth.
/// Native Pi history lives on this Client, independent of the selected
/// Compute. A gap (other adapter, failed turn, interruption) starts a new
/// native generation using confirmed visible history, never replays tools.
pub(super) async fn run_chat(runtime:&Runtime,handle:Handle,project:&str,chat:&str,model:&str,sequence:u64,previous_completed:bool,messages:&[Value],thinking:Option<String>,
    check:Check,stop:&AtomicBool,publish:impl FnMut(&Output))->io::Result<Output>{
    if !identity(project)||!identity(chat){return Err(invalid("Invalid Pi chat identity"))}
    let context_tokens=negotiate(&handle,project,model,false,thinking.as_deref(),&check,stop).await?;
    let base=crate::data_directory().join("pi/pi-sessions");private_dir(&base)?;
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
    let out=run_text(TextRun{runtime,target:Target::Compute(handle),project,model,context_tokens,thinking,instructions:&instructions,prompt:&prompt,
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
    #[tokio::test]
    async fn godot_mcp_visual_contract_roundtrip(){
        use crate::mcp_transport::{Connection,deadline,invoke_connected};
        use lyra_workspace::mcp_settings::Server;
        use super::super::task_queue::{Queue,ChatSend};
        tokio::task::spawn_blocking(||{
            // Do not pass Windows canonicalize() verbatim \\?\ paths to
            // Node's ESM CLI. Resolve from the known workspace instead.
            let fixture=std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().join("frontend/tests/fixtures/godot-visual-contract.mjs");
            assert!(fixture.is_file());
            let probe=std::process::Command::new("node").arg("--experimental-strip-types").arg(&fixture).arg("probe").output().unwrap();
            assert!(probe.status.success(),"MCP fixture startup failed: {}",String::from_utf8_lossy(&probe.stderr));
            assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(),"ready");
            let server:Server=serde_json::from_value(json!({"command":"node","args":["--experimental-strip-types",fixture.to_str().unwrap(),"server"],"timeout":15})).unwrap();
            let mut connection=Connection::open(&server,deadline(&server),&||false).unwrap();
            let tools=connection.tools(deadline(&server),&||false).unwrap();
            let tool=tools.iter().find(|t|t["name"]=="godot_runtime_capture_game_screenshot").unwrap();
            let raw=invoke_connected(&mut connection,tool,json!({}),deadline(&server),&||false,&||Ok(())).unwrap();
            assert_eq!(raw["images"].as_array().unwrap().len(),1);
            let dir=tempfile::tempdir().unwrap();
            let project="a".repeat(32);let source="b".repeat(32);let target="d".repeat(32);
            let node=format!("api:{}","c".repeat(32));
            let models=vec!["test".to_owned()];let grants=BTreeSet::from([project.clone()]);
            let q=Queue::open(dir.path()).unwrap();
            q.create_chat(&project,&source,"Capture").unwrap();q.create_chat(&project,&target,"Inspect").unwrap();
            let send=|chat:&str,request:&str|ChatSend{project_id:project.clone(),chat_id:chat.into(),request_id:request.into(),node_id:node.clone(),model:"test".into(),prompt:"Inspect image".into(),thinking:None};
            q.send_chat_with_role(send(&source,"capture"),Ok(()),None,"implement").unwrap();
            let first=q.claim_api(&node,&grants,&models,|_,_|true).unwrap().unwrap();
            let mut result=json!({"ok":true,"server":"godot","name":tool["name"],"result":raw});
            let captured=media_store::prepare_visual_result(Some(dir.path()),&project,"call_mcp_tool",&mut result).unwrap();
            assert!(!captured.omitted);assert_eq!(captured.assets.len(),1);
            let asset=captured.assets[0].id().to_owned();
            assert_eq!(result["result"]["images"][0]["lyra_image_id"],asset);
            let rows=vec![json!({"id":"frame","kind":"tool","name":"call_mcp_tool","phase":"returned","status":"ok","image_assets":captured.assets})];
            q.publish_work_preview(&first.id,&node,"","",&[],&rows,None,None);
            assert_eq!(q.worker_image_catalog(&project,&first.id,None).unwrap()[0]["image_id"],asset);
            q.record_cancelled(&first.id,&node).unwrap();q.clear_progress(&first.id);
            drop(q);
            let q=Queue::open(dir.path()).unwrap();
            // The stored tool result survives restart, and a different worker
            // gets no image until an explicit attachment grant is made.
            q.send_chat_with_role(send(&target,"plain"),Ok(()),None,"implement").unwrap();
            let plain=q.claim_api(&node,&grants,&models,|_,_|true).unwrap().unwrap();
            assert!(q.worker_image_catalog(&project,&plain.id,Some(&asset)).unwrap().is_empty());
            q.record_cancelled(&plain.id,&node).unwrap();q.clear_progress(&plain.id);
            let saved=q.read_chat(&project,Some(&source)).unwrap();
            let manifests:Vec<media_store::ImageAsset>=serde_json::from_value(saved["turns"][0]["ui_tools"][0]["image_assets"].clone()).unwrap();
            q.send_chat_with_image_refs(send(&target,"delegated"),Ok(()),None,"implement",manifests).unwrap();
            let worker=q.claim_api(&node,&grants,&models,|_,_|true).unwrap().unwrap();
            assert_eq!(q.worker_image_catalog(&project,&worker.id,Some(&asset)).unwrap()[0]["image_id"],asset);
            let original=media_store::quality_result(dir.path(),&project,&asset,"original").unwrap();
            assert_eq!(original["image"],result["result"]["images"][0]["data"]);
            let mut crop=original.clone();
            media_store::attach_image_region(&json!({"image_id":asset,"quality":"original","region":{"x":1,"y":0,"width":2,"height":3}}),&mut crop);
            let input=dir.path().join("quality.json");
            std::fs::write(&input,serde_json::to_vec(&json!({"capture":result,"original":original,"crop":crop})).unwrap()).unwrap();
            let output=std::process::Command::new("node").arg("--experimental-strip-types").arg(&fixture).arg("prepare").arg(&input).output().unwrap();
            assert!(output.status.success(),"Shared quality helper failed: {}",String::from_utf8_lossy(&output.stderr));
            let prepared:Value=serde_json::from_slice(&output.stdout).unwrap();
            // Validate actual derived image blocks at both host wire boundaries.
            // These are synthetic provider requests, not a live SDK inference.
            for key in ["preview","full","region"]{
                let image=&prepared[key][1];
                let url=format!("data:{};base64,{}",image["mimeType"].as_str().unwrap(),image["data"].as_str().unwrap());
                let completion=json!({"model":"test","stream":true,"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":url}}]}]});
                assert!(pi_broker::completion_body(completion,"test").is_ok());
                let responses=json!({"model":"test","stream":true,"input":[{"role":"user","content":[{"type":"input_image","image_url":url}]}]});
                assert!(pi_broker::responses_body(responses,"test",true,8192).is_ok());
            }
            assert_eq!(prepared["invisible"].as_array().unwrap().len(),1);
            q.record_cancelled(&worker.id,&node).unwrap();q.clear_progress(&worker.id);
        }).await.unwrap();
    }

    #[test]fn timeline_preserves_all_actions_and_interleaved_thinking(){
        let mut out=Output::default();
        for round in 1..=12{
            let draft=json!({"type":"thinking_delta","contentIndex":0,"partial":{"content":[{"type":"thinking","thinking":format!("thinking {round}")}]}});
            update_draft_preview(&mut out,&draft,round);
            confirmed_previews(&mut out,&json!({"content":[{"type":"thinking","thinking":format!("thinking {round}")},tool_call("call_0","read",json!({"path":format!("{round}.rs")}))]}),round);
            let row=out.ui_tools.last_mut().unwrap();row["phase"]=json!("returned");row["status"]=json!("ok");
        }
        confirmed_previews(&mut out,&json!({"content":[{"type":"text","text":"Done"}]}),13);
        assert_eq!(out.ui_tools.len(),25);
        assert_eq!(out.ui_tools[0]["body"],"thinking 1");
        assert_eq!(out.ui_tools[1]["target"],"1.rs");
        assert_eq!(out.ui_tools[22]["body"],"thinking 12");
        assert_eq!(out.ui_tools[23]["target"],"12.rs");
        assert_eq!(out.ui_tools[24]["body"],"Done");
        let ids=out.ui_tools.iter().map(|v|v["id"].as_str().unwrap()).collect::<BTreeSet<_>>();
        assert_eq!(ids.len(),25);
    }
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
        let error=ready_event(&json!({"type":"extension_ui_request","method":"notify","message":"lyra:tools-error:missing=read"})).unwrap_err();
        assert!(error.to_string().contains("missing=read"));
    }
    fn tool_call(id:&str,name:&str,args:Value)->Value{json!({"type":"toolCall","id":id,"name":name,"arguments":args})}
    fn tool_turn(calls:Vec<Value>)->Value{json!({"stopReason":"toolUse","content":calls})}
    fn tool_rpc(id:&str,name:&str,mut args:Value)->Value{
        args["tool"]=json!(name);args["tool_call_id"]=json!(id);
        json!({"title":"lyra:remote-file","placeholder":args.to_string()})
    }
    #[test]fn client_file_locks_hide_and_reject_mutating_tools(){
        let cap=Capabilities{work:true,..Default::default()};
        for name in ["write","edit","mkdir","prepare_write","delete"]{assert!(allowed_tool(name,cap));}
        let read_only=Capabilities{deny_mutation:true,..cap};
        for name in ["write","edit","mkdir","prepare_write","delete"]{assert!(!allowed_tool(name,read_only));}
        assert!(allowed_tool("read",read_only));assert!(allowed_tool("ls",read_only));
    }
    #[test]fn client_tool_round_requires_matching_confirmed_unique_call(){
        let cap=Capabilities{work:true,..Default::default()};
        let mut g=TurnGuard::default();g.start_round().unwrap();
        let args=json!({"path":"a"});
        let turn=tool_turn(vec![tool_call("call1","read",args.clone())]);
        g.assistant(&turn,cap).unwrap();
        assert!(g.start_round().is_err());
        let rpc=tool_rpc("call1","read",args.clone());
        assert_eq!(g.authorize(&rpc).unwrap(),("read".to_owned(),false));
        assert!(g.authorize(&rpc).is_err());
        // Some providers restart their tool ID counter on each response.
        assert!(g.assistant(&turn,cap).is_err()); // no second batch in the same round
        g.start_round().unwrap();g.assistant(&turn,cap).unwrap();
        assert_eq!(g.authorize(&rpc).unwrap(),("read".to_owned(),false));
        assert!(g.authorize(&rpc).is_err());
        g.start_round().unwrap();
        g.assistant(&tool_turn(vec![tool_call("call2","read",args)]),cap).unwrap();
        assert!(g.authorize(&tool_rpc("call2","read",json!({"path":"b"}))).is_err());
    }
    #[test]fn pi_validation_error_settles_only_the_exact_unexecuted_call(){
        let cap=Capabilities{work:true,..Default::default()};
        let mut g=TurnGuard::default();g.start_round().unwrap();
        let args=json!({"path":"a","content":"new"});
        let turn=tool_turn(vec![tool_call("w","write",args.clone()),tool_call("r","read",json!({"path":"b"}))]);
        g.assistant(&turn,cap).unwrap();
        assert!(!g.skipped_tool(&json!({"toolCallId":"unknown","toolName":"write","isError":true})).unwrap());
        assert!(g.skipped_tool(&json!({"toolCallId":"w","toolName":"read","isError":true})).is_err());
        assert!(g.skipped_tool(&json!({"toolCallId":"w","toolName":"write","isError":false})).is_err());
        assert!(g.skipped_tool(&json!({"toolCallId":"w","toolName":"write","isError":true})).unwrap());
        assert!(g.authorize(&tool_rpc("w","write",args.clone())).is_err());
        assert!(g.start_round().is_err()); // the sibling still must settle
        g.authorize(&tool_rpc("r","read",json!({"path":"b"}))).unwrap();
        g.start_round().unwrap();
        g.assistant(&tool_turn(vec![tool_call("w","write",args.clone())]),cap).unwrap();
        assert_eq!(g.authorize(&tool_rpc("w","write",args)).unwrap(),("write".to_owned(),false));
    }
    #[test]fn partial_tool_arguments_are_never_admitted(){
        let cap=Capabilities{work:true,..Default::default()};
        for reason in ["length","stop"]{
            let mut g=TurnGuard::default();g.start_round().unwrap();
            let args=json!({"path":"a","content":"truncated"});
            let mut turn=tool_turn(vec![tool_call("w","write",args.clone())]);
            turn["stopReason"]=json!(reason);
            let error=g.assistant(&turn,cap).unwrap_err();
            assert!(error.get_ref().is_some_and(|e|e.is::<RejectedToolBatch>()));
            assert!(g.pending.is_empty());
            assert!(g.authorize(&tool_rpc("w","write",args)).is_err());
        }
    }
    #[test]fn repeated_provider_ids_do_not_authorize_ambiguous_effect_replays(){
        let cap=Capabilities{work:true,..Default::default()};
        let mut g=TurnGuard::default();g.start_round().unwrap();
        let a=json!({"path":"a","content":"one"});let b=json!({"path":"b","content":"two"});
        let first=tool_turn(vec![tool_call("call_0","write",a.clone())]);
        g.assistant(&first,cap).unwrap();
        assert_eq!(g.authorize(&tool_rpc("call_0","write",a.clone())).unwrap(),("write".to_owned(),false));
        g.start_round().unwrap();
        g.assistant(&first,cap).unwrap();
        assert_eq!(g.authorize(&tool_rpc("call_0","write",a)).unwrap(),("write".to_owned(),true));
        g.start_round().unwrap();
        g.assistant(&tool_turn(vec![tool_call("call_0","write",b.clone())]),cap).unwrap();
        assert_eq!(g.authorize(&tool_rpc("call_0","write",b)).unwrap(),("write".to_owned(),false));
        g.start_round().unwrap();
        let duplicate=tool_turn(vec![tool_call("call_0","read",json!({"path":"a"})),tool_call("call_0","read",json!({"path":"b"}))]);
        assert!(g.assistant(&duplicate,cap).unwrap_err().to_string().contains("same inference round"));
        assert!(g.pending.is_empty());
        let malformed=tool_turn(vec![tool_call("call_1","read",json!("invalid"))]);
        assert!(g.assistant(&malformed,cap).unwrap_err().to_string().contains("JSON object"));
    }
    #[test]fn multi_root_paths_distinguish_replays_without_selection(){
        let cap=Capabilities{work:true,multi_root:true,..Default::default()};
        assert!(!allowed_tool("select_project_root",cap));
        let mut g=TurnGuard::default();
        for (root,replayed) in [("primary",false),("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",false),("primary",true)]{
            let args=json!({"path":format!("{root}/same.txt"),"content":"same"});
            g.start_round().unwrap();
            g.assistant(&tool_turn(vec![tool_call("w","write",args.clone())]),cap).unwrap();
            assert_eq!(g.authorize(&tool_rpc("w","write",args)).unwrap(),("write".to_owned(),replayed));
        }
    }
    #[test]fn client_tool_round_preserves_reservations_and_review_boundary(){
        let cap=Capabilities{work:true,mcp:true,..Default::default()};
        let mut g=TurnGuard::default();g.start_round().unwrap();
        let mixed=tool_turn(vec![tool_call("p","prepare_write",json!({"path":"a","intent":"create"})),tool_call("w","write",json!({"path":"a","content":"x"}))]);
        g.assistant(&mixed,cap).unwrap();
        assert!(g.batch_rejection.is_some());
        assert_eq!(g.authorize(&tool_rpc("p","prepare_write",json!({"path":"a","intent":"create"}))).unwrap().0,"prepare_write");
        assert_eq!(g.authorize(&tool_rpc("w","write",json!({"path":"a","content":"x"}))).unwrap().0,"write");
        g.start_round().unwrap();
        let write=tool_turn(vec![tool_call("w","write",json!({"path":"a","content":"x"}))]);
        assert!(g.assistant(&write,Capabilities{review:true,..cap}).is_err());
        let finish=tool_call("f","finish_task",json!({"status":"completed","summary":"done"}));
        g.assistant(&tool_turn(vec![finish.clone(),tool_call("r","read",json!({"path":"a"}))]),cap).unwrap();
        assert!(g.batch_rejection.is_some());
        g.authorize(&json!({"title":"lyra:finish-task","placeholder":json!({"status":"completed","summary":"done"}).to_string()})).unwrap();
        g.authorize(&tool_rpc("r","read",json!({"path":"a"}))).unwrap();
        assert!(!g.finished);
        g.start_round().unwrap();
        g.assistant(&tool_turn(vec![finish]),cap).unwrap();
        assert_eq!(g.authorize(&json!({"title":"lyra:finish-task","placeholder":json!({"status":"completed","summary":"done"}).to_string()})).unwrap(),("finish_task".to_owned(),false));
        g.finished=true;
        g.start_round().unwrap();assert!(g.assistant(&write,cap).is_err());
        for name in ["write","edit","mkdir","delete","prepare_write","run_sandboxed_check","call_mcp_tool","update_group_context","read"]{
            assert!(g.authorize(&tool_rpc("late",name,json!({"path":"a"}))).is_err());
        }
        assert!(g.authorize(&json!({"title":"lyra:finish-task","placeholder":"{}"})).is_err());
    }
    #[test]fn mcp_can_share_a_confirmed_round_and_mixed_completion_is_recoverable(){
        let cap=Capabilities{work:true,mcp:true,..Default::default()};
        let mut g=TurnGuard::default();g.start_round().unwrap();
        let args=json!({"server":"game","name":"read","arguments":{}});
        g.assistant(&tool_turn(vec![tool_call("m","call_mcp_tool",args.clone()),tool_call("r","read",json!({"path":"a"}))]),cap).unwrap();
        assert!(g.batch_rejection.is_none());
        g.authorize(&tool_rpc("m","call_mcp_tool",args)).unwrap();
        g.authorize(&tool_rpc("r","read",json!({"path":"a"}))).unwrap();
        g.start_round().unwrap();
    }
    #[test]fn client_inference_can_exceed_all_previous_call_limits(){
        let cap=Capabilities{work:true,..Default::default()};
        let mut g=TurnGuard::default();
        let args=json!({"path":"a"});
        // Exceed the previous 24 rounds, 8 calls per round and 96 total
        // calls in one run. Provider IDs can restart every round.
        for round in 1..=128{
            g.start_round().unwrap();
            let calls=(0..16).map(|i|tool_call(&format!("call_{i}"),"read",args.clone())).collect();
            g.assistant(&tool_turn(calls),cap).unwrap();
            assert!(g.start_round().is_err()); // outstanding tools still block the next round
            for i in 0..16{
                let rpc=tool_rpc(&format!("call_{i}"),"read",args.clone());
                assert_eq!(g.authorize(&rpc).unwrap(),("read".to_owned(),false));
                assert!(g.authorize(&rpc).is_err()); // no duplicate execution
            }
            assert!(g.pending.is_empty());
            assert_eq!(g.rounds,round);
        }
    }
    #[test]fn optional_code_mode_preserves_direct_tools_and_is_read_only(){
        let cap=Capabilities{work:true,code_mode:true,..Default::default()};
        let disabled=Capabilities{code_mode:false,..cap};
        assert!(!allowed_tool("lyra_codemode",disabled));
        assert!(allowed_tool("read",disabled)&&allowed_tool("ls",disabled)&&allowed_tool("write",disabled));
        assert!(allowed_tool("read",cap)&&allowed_tool("write",cap)&&allowed_tool("lyra_codemode",cap));
        assert!(!allowed_tool("lyra_codemode",Capabilities::default()));
        assert!(!allowed_tool("lyra_codemode",Capabilities{review:true,..cap}));
        let mut g=TurnGuard::default();g.start_round().unwrap();
        let args=json!({"code":"text(await tools.read({path:'a'}))"});
        let start=json!({"id":"c","code":args["code"]});
        let read=json!({"id":"c","tool":"read","arguments":{"path":"a"}});
        assert!(g.nested_code_read(&read).is_err());
        g.assistant(&tool_turn(vec![tool_call("c","lyra_codemode",args.clone()),tool_call("w","write",json!({}))]),cap).unwrap();
        assert!(g.batch_rejection.is_some());
        assert!(g.begin_code(&start).is_err());
        g.authorize(&tool_rpc("w","write",json!({}))).unwrap();
        assert!(g.begin_code(&start).is_err()); // still rejected after sibling settles
        assert!(g.skipped_tool(&json!({"toolCallId":"c","toolName":"lyra_codemode","isError":true})).unwrap());
        g.start_round().unwrap();
        g.assistant(&tool_turn(vec![tool_call("c","lyra_codemode",args)]),cap).unwrap();
        assert!(g.begin_code(&json!({"id":"c","code":"changed"})).is_err());
        g.begin_code(&start).unwrap();
        assert!(g.begin_code(&start).is_err());
        assert!(g.start_round().is_err());
        for tool in ["write","edit","delete","finish_task","call_mcp_tool","run_sandboxed_check"]{
            assert!(g.nested_code_read(&json!({"id":"c","tool":tool,"arguments":{"path":"a"}})).is_err());
        }
        assert!(g.nested_code_read(&json!({"id":"other","tool":"read","arguments":{"path":"a"}})).is_err());
        assert!(g.nested_code_read(&json!({"id":"c","tool":"read","arguments":{"path":"a","for_delete":true}})).is_err());
        for _ in 0..32{assert_eq!(g.nested_code_read(&read).unwrap()["title"],"lyra:remote-file");}
        assert!(g.nested_code_read(&read).is_err());
        assert!(g.authorize(&tool_rpc("c","read",json!({"path":"a"}))).is_err());
        assert!(g.skipped_tool(&json!({"toolCallId":"c","toolName":"lyra_codemode","isError":false})).unwrap());
        assert!(g.nested_code_read(&read).is_err());
        g.start_round().unwrap();
        g.assistant(&tool_turn(vec![tool_call("r","read",json!({"path":"a"}))]),cap).unwrap();
        assert!(g.authorize(&tool_rpc("r","read",json!({"path":"a"}))).is_ok());
    }
    #[test]fn compact_agent_end_requires_same_final_round_and_no_active_inference(){
        assert!(confirmed_agent_end(true,None,2,Some("stop"),true));
        assert!(confirmed_agent_end(false,Some((2,"stop")),2,Some("stop"),false));
        assert!(confirmed_agent_end(false,Some((2,"length")),2,Some("length"),false));
        for (receipt,round,reason,active) in [
            (None,2,Some("stop"),false),
            (Some((1,"stop")),2,Some("stop"),false),
            (Some((2,"stop")),2,Some("toolUse"),false),
            (Some((2,"unfinished")),2,Some("stop"),false),
            (Some((2,"length")),2,Some("stop"),false),
            (Some((2,"stop")),2,None,false),
            (Some((2,"stop")),2,Some("stop"),true),
            (Some((0,"stop")),0,Some("stop"),false),
        ]{assert!(!confirmed_agent_end(false,receipt,round,reason,active));}
        assert!(!confirmed_agent_end(true,None,2,Some("toolUse"),false));
    }
    #[test]fn final_text_rejects_tool_calls_and_unconfirmed_stop(){
        let mut out=Output::default();
        final_message(&mut out,&json!({"stopReason":"stop","content":[{"type":"text","text":"done"}],"usage":{"input":4,"output":2,"totalTokens":6}}),false).unwrap();
        assert_eq!(out.text,"done");assert_eq!(out.usage.unwrap()["total_tokens"],6);
        assert!(final_message(&mut Output::default(),&json!({"stopReason":"toolUse","content":[]}),false).is_err());
        assert!(final_message(&mut Output::default(),&json!({"stopReason":"stop","content":[{"type":"toolCall"}]}),false).is_err());
    }
}
