//! Owner-only agent configuration. Never proxy credentials or imported paths to Compute.
use std::{collections::BTreeSet,fs,io::{self,Read,Write},path::{Path,PathBuf},sync::{Arc,Mutex,OnceLock}};
use axum::{Json,Router,extract::{DefaultBodyLimit,State},http::{HeaderMap,HeaderValue,StatusCode,header},routing::{get,post}};
use lyra_workspace::{skills::{self,Skill,UploadedFile},mcp_settings::{self,Config}};
use serde::Deserialize;
use serde_json::{Value,json};
use crate::http::StateData;
#[path = "settings_transfer.rs"]
mod transfer;
#[path = "agent_tool_requests.rs"]
pub(crate) mod requests;
const DEFAULT_AGENTS:&str=include_str!(concat!(env!("CARGO_MANIFEST_DIR"),"/../../defaults/AGENTS.md"));
const MAX_AGENTS:usize=48*1024;
type Error=(StatusCode,String);
fn failed(error:impl std::fmt::Display)->Error{(StatusCode::INTERNAL_SERVER_ERROR,error.to_string())}
fn invalid(message:&str)->io::Error{io::Error::other(message)}
pub(super) struct Settings{skills:skills::Store,mcp:mcp_settings::Store,pub(super) mcp_runtime:super::mcp_runtime::Broker,agents:PathBuf,code_mode_file:PathBuf,code_mode:Mutex<bool>,vision_file:PathBuf,vision_models:Mutex<BTreeSet<(String,String)>>,requests:requests::Queue,comfy_file:PathBuf,comfy:Mutex<crate::comfy_connection::Config>}
static SETTINGS:OnceLock<Arc<Settings>>=OnceLock::new();
pub(super) fn initialize(data:&Path)->io::Result<Arc<Settings>>{
    let settings=Arc::new(Settings::open(data)?);
    SETTINGS.set(settings.clone()).map_err(|_|invalid("Agent settings already initialized"))?;Ok(settings)
}
pub(super) fn current()->io::Result<&'static Settings>{SETTINGS.get().map(Arc::as_ref).ok_or_else(||invalid("Client agent settings unavailable"))}
pub(super) struct RunContext{pub global:String,pub role:String,pub catalog:String,names:BTreeSet<String>}
impl RunContext{
    pub(super) fn load(&self,request:&Value)->io::Result<Value>{
        let name=request["name"].as_str().filter(|name|self.names.contains(*name)).ok_or_else(||invalid("Skill was not selected for this run"))?;
        let resource=match request.get("resource"){None=>"SKILL.md",Some(v)=>v.as_str().ok_or_else(||invalid("Expected relative skill resource"))?};
        let offset=match request.get("offset"){None=>0,Some(v)=>v.as_u64().and_then(|n|usize::try_from(n).ok()).ok_or_else(||invalid("Invalid skill text offset"))?};
        let (text,next)=current()?.skills.read_text(name,resource,offset)?;
        Ok(json!({"name":name,"resource":resource,"text":text,"next_offset":next}))
    }
}
impl Settings{
    pub(super) fn code_mode_enabled(&self)->bool{*self.code_mode.lock().expect("Code Mode setting")}
    fn set_code_mode(&self,enabled:bool)->io::Result<()>{
        let mut current=self.code_mode.lock().expect("Code Mode setting");
        if *current==enabled{return Ok(())}
        crate::storage::write_json(&self.code_mode_file,&enabled)?;
        *current=enabled;Ok(())
    }
    pub(super) fn vision_enabled(&self,node:&str,model:&str)->bool{
        self.vision_models.lock().expect("Vision settings").contains(&(node.to_owned(),model.to_owned()))
    }
    pub(super) fn vision_models(&self)->Vec<(String,String)>{
        self.vision_models.lock().expect("Vision settings").iter().cloned().collect()
    }
    fn set_vision(&self,node:String,model:String,enabled:bool)->io::Result<()>{
        if !valid_vision_key(&node,&model){return Err(invalid("Invalid node or model identity"))}
        let mut current=self.vision_models.lock().map_err(|_|invalid("Vision settings unavailable"))?;
        let mut next=current.clone();
        if enabled{next.insert((node,model));}else{next.remove(&(node,model));}
        if next.len()>512||serde_json::to_vec_pretty(&next)?.len()+1>MAX_AGENTS{return Err(invalid("Vision settings limit reached"))}
        crate::storage::write_json(&self.vision_file,&next)?;
        *current=next;Ok(())
    }
    pub(super) fn global(&self)->io::Result<String>{read_agents(&self.agents)}
    pub(super) fn mcp_store(&self)->&mcp_settings::Store{&self.mcp}
    pub(super) fn context(&self,role:&str)->io::Result<RunContext>{
        let (skills,role)=self.skills.run_catalog(role)?;
        let mut catalog=String::from("Available Client skills (text resources only). Use load_skill with exact name and optional relative resource, and next_offset for remaining text. No script execution or binary asset copying through this tool. Report unavailable resources.\n");
        let mut names=BTreeSet::new();
        for (name,description) in skills{
            let line=format!("- {}: {}\n",name,description.replace(['\r','\n']," "));
            if catalog.len()+line.len()>32*1024{catalog.push_str("[Additional skills omitted by context limit]\n");break}
            catalog.push_str(&line);names.insert(name);
        }
        Ok(RunContext{global:self.global()?,role,catalog,names})
    }
    pub(super) fn open(data:&Path)->io::Result<Self>{
        let data=crate::private_child(data,"agents")?;
        let skills=skills::Store::new(data.join("skills"));skills.install_defaults()?;
        let agents=data.join("AGENTS.md");
        // Preserve the owner's edits, including an intentionally empty file.
        match fs::symlink_metadata(&agents){
            Err(e) if e.kind()==io::ErrorKind::NotFound=>{
                let mut file=tempfile::NamedTempFile::new_in(&data)?;
                file.write_all(DEFAULT_AGENTS.as_bytes())?;
                match file.persist_noclobber(&agents){Ok(_)=>{},Err(e) if e.error.kind()==io::ErrorKind::AlreadyExists=>{},Err(e)=>return Err(e.error)}
            },
            Err(e)=>return Err(e),Ok(_)=>{}
        }
        read_agents(&agents)?;
        let code_mode_file=data.join("code-mode.json");
        let code_mode=match read_agents(&code_mode_file){
            Ok(text)=>serde_json::from_str::<bool>(&text).map_err(|e|invalid(&format!("Invalid Code Mode setting: {e}")))?,
            Err(e) if e.kind()==io::ErrorKind::NotFound=>true,
            Err(e)=>return Err(e),
        };
        let vision_file=data.join("vision-models.json");
        let vision_models:BTreeSet<(String,String)>=match read_agents(&vision_file){
            Ok(text)=>serde_json::from_str(&text)?,
            Err(e) if e.kind()==io::ErrorKind::NotFound=>BTreeSet::new(),
            Err(e)=>return Err(e),
        };
        if vision_models.len()>512||vision_models.iter().any(|(node,model)|!valid_vision_key(node,model)){return Err(invalid("Invalid vision model settings"))}
        let comfy_file=data.join("comfy-connection.json");
        let comfy=match read_agents(&comfy_file){
            Ok(text)=>serde_json::from_str::<crate::comfy_connection::Config>(&text)?.validate()?,
            Err(e) if e.kind()==io::ErrorKind::NotFound=>crate::comfy_connection::Config::default(),
            Err(e)=>return Err(e),
        };
        Ok(Self{skills,mcp:mcp_settings::Store::new(data.join("mcp-servers.json")),mcp_runtime:super::mcp_runtime::Broker::default(),agents,code_mode_file,code_mode:Mutex::new(code_mode),vision_file,vision_models:Mutex::new(vision_models),requests:requests::Queue::default(),comfy_file,comfy:Mutex::new(comfy)})
    }
}
#[test]
fn vision_preferences_are_exact_per_node_and_model(){
    let base=tempfile::tempdir().unwrap();
    let node=format!("api:{}","a".repeat(32));let other=format!("api:{}","b".repeat(32));
    let settings=Settings::open(base.path()).unwrap();
    assert!(!settings.vision_enabled(&node,"model"));
    settings.set_vision(node.clone(),"model".into(),true).unwrap();
    assert!(settings.vision_enabled(&node,"model"));
    assert!(!settings.vision_enabled(&other,"model"));
    assert!(!settings.vision_enabled(&node,"other"));
    assert!(settings.set_vision(node.clone(),"".into(),true).is_err());
    drop(settings);
    let settings=Settings::open(base.path()).unwrap();
    assert!(settings.vision_enabled(&node,"model"));
    settings.set_vision(node.clone(),"model".into(),false).unwrap();
    assert!(!settings.vision_enabled(&node,"model"));
}
async fn comfy_config(State(state):State<Arc<StateData>>)->Result<Json<crate::comfy_connection::Config>,Error>{
    Ok(Json(*state.agent_settings.comfy.lock().map_err(|_|failed("ComfyUI settings unavailable"))?))
}
async fn set_comfy_config(State(state):State<Arc<StateData>>,Json(config):Json<crate::comfy_connection::Config>)->Result<Json<crate::comfy_connection::Config>,Error>{
    let config=config.validate().map_err(|e|(StatusCode::BAD_REQUEST,e.to_string()))?;
    let mut saved=state.agent_settings.comfy.lock().map_err(|_|failed("ComfyUI settings unavailable"))?;
    crate::storage::write_json(&state.agent_settings.comfy_file,&config).map_err(failed)?;
    *saved=config;
    Ok(Json(config))
}
async fn probe_comfy(State(state):State<Arc<StateData>>,Json(_):Json<std::collections::BTreeMap<String,Value>>)->Result<Json<Value>,Error>{
    let config=*state.agent_settings.comfy.lock().map_err(|_|failed("ComfyUI settings unavailable"))?;
    let result=tokio::task::spawn_blocking(move||crate::comfy_connection::probe(config)).await.map_err(failed)?.map_err(failed)?;
    if *state.agent_settings.comfy.lock().map_err(|_|failed("ComfyUI settings unavailable"))?!=config{return Err((StatusCode::CONFLICT,"ComfyUI settings changed during probe".into()))}
    Ok(Json(result))
}
fn valid_vision_key(node:&str,model:&str)->bool{
    !node.trim().is_empty()&&node.len()<=128&&!node.chars().any(char::is_control)&&
    !model.trim().is_empty()&&model.len()<=512&&!model.chars().any(char::is_control)
}
fn read_agents(path:&Path)->io::Result<String>{
    let meta=fs::symlink_metadata(path)?;
    if !meta.is_file()||meta.file_type().is_symlink()||meta.len()>MAX_AGENTS as u64{return Err(invalid("Invalid global AGENTS.md"))}
    #[cfg(windows)]{use std::os::windows::fs::MetadataExt;if meta.file_attributes()&0x400!=0{return Err(invalid("Global AGENTS.md is a reparse point"))}}
    let mut text=String::new();fs::File::open(path)?.take((MAX_AGENTS+1) as u64).read_to_string(&mut text)?;
    if text.len()>MAX_AGENTS||text.contains('\0'){return Err(invalid("Global AGENTS.md exceeds limit or contains NUL"))}Ok(text)
}
fn save_agents(path:&Path,text:&str)->io::Result<()>{
    if text.len()>MAX_AGENTS||text.contains('\0'){return Err(invalid("Global AGENTS.md exceeds 48 KiB or contains NUL"))}
    let mut file=tempfile::NamedTempFile::new_in(path.parent().ok_or_else(||invalid("Invalid AGENTS.md path"))?)?;
    file.write_all(text.as_bytes())?;file.as_file().sync_all()?;file.persist(path)?;Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import{path:PathBuf}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Enable{name:String,enabled:bool}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Remove{name:String}
pub(super) fn routes()->Router<Arc<StateData>>{
    Router::new()
        .merge(transfer::routes())
        .route("/local/settings/comfyui",get(comfy_config).post(set_comfy_config))
        .route("/local/settings/comfyui/probe",post(probe_comfy))
        .route("/local/agent-tool-requests",get(requests::owner_list))
        .route("/local/agent-tool-requests/decision",post(requests::owner_decide))
        .route("/local/agent-tool-requests/{id}",get(requests::owner_details))
        .route("/local/skills",get(list).post(install))
        .route("/local/agents/code-mode",post(set_code_mode))
        .route("/local/agents/vision-model",post(set_vision_model))
        .route("/local/skills/enabled",post(enable))
        .route("/local/skills/remove",post(remove))
        .route("/local/skills/upload",post(upload).layer(DefaultBodyLimit::max(48*1024*1024)))
        .route("/local/skills/agents",get(agents).post(set_agents))
        .route("/local/settings/mcp-servers",get(mcp).post(set_mcp).layer(DefaultBodyLimit::max(64*1024)))
        .route("/local/settings/mcp-servers/probe",post(probe_mcp).layer(DefaultBodyLimit::max(4096)))
        .route("/local/settings/mcp-servers/status",get(mcp_status))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeModeInput{enabled:bool}
async fn set_code_mode(State(state):State<Arc<StateData>>,Json(input):Json<CodeModeInput>)->Result<StatusCode,Error>{
    state.agent_settings.set_code_mode(input.enabled).map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VisionInput{node_id:String,model:String,enabled:bool}
async fn set_vision_model(State(state):State<Arc<StateData>>,Json(input):Json<VisionInput>)->Result<StatusCode,Error>{
    if !valid_vision_key(&input.node_id,&input.model){return Err((StatusCode::BAD_REQUEST,"Invalid node or model".into()))}
    state.agent_settings.set_vision(input.node_id,input.model,input.enabled).map_err(failed)?;
    Ok(StatusCode::NO_CONTENT)
}
async fn list(State(state):State<Arc<StateData>>)->Result<Json<Vec<Skill>>,Error>{
    tokio::task::spawn_blocking(move||state.agent_settings.skills.list().map(Json).map_err(failed)).await.map_err(failed)?
}
async fn install(State(state):State<Arc<StateData>>,Json(input):Json<Import>)->Result<Json<Skill>,Error>{
    tokio::task::spawn_blocking(move||state.agent_settings.skills.install(&input.path).map(Json)).await.map_err(failed)?
}
async fn upload(State(state):State<Arc<StateData>>,Json(files):Json<Vec<UploadedFile>>)->Result<Json<Skill>,Error>{
    tokio::task::spawn_blocking(move||state.agent_settings.skills.upload(files).map(Json)).await.map_err(failed)?
}
async fn enable(State(state):State<Arc<StateData>>,Json(input):Json<Enable>)->Result<Json<Skill>,Error>{
    tokio::task::spawn_blocking(move||state.agent_settings.skills.set_enabled(&input.name,input.enabled).map(Json)).await.map_err(failed)?
}
async fn remove(State(state):State<Arc<StateData>>,Json(input):Json<Remove>)->Result<StatusCode,Error>{
    tokio::task::spawn_blocking(move||state.agent_settings.skills.remove(&input.name).map(|_|StatusCode::NO_CONTENT)).await.map_err(failed)?
}
async fn agents(State(state):State<Arc<StateData>>)->Result<Json<String>,Error>{
    tokio::task::spawn_blocking(move||read_agents(&state.agent_settings.agents).map(Json).map_err(failed)).await.map_err(failed)?
}
async fn set_agents(State(state):State<Arc<StateData>>,Json(text):Json<String>)->Result<StatusCode,Error>{
    if text.len()>MAX_AGENTS||text.contains('\0'){return Err((StatusCode::BAD_REQUEST,"AGENTS.md: до 48 КиБ, без NUL".into()))}
    tokio::task::spawn_blocking(move||save_agents(&state.agent_settings.agents,&text).map(|_|StatusCode::NO_CONTENT).map_err(failed)).await.map_err(failed)?
}
fn response(config:Config)->(HeaderMap,Json<Config>){
    let mut headers=HeaderMap::new();
    headers.insert(header::ETAG,HeaderValue::from_str(&mcp_settings::revision(&config)).expect("valid ETag"));
    (headers,Json(config))
}
async fn mcp(State(state):State<Arc<StateData>>)->Result<(HeaderMap,Json<Config>),Error>{
    state.agent_settings.mcp.load().await.map(response).map_err(mcp_settings::storage_error)
}
async fn set_mcp(State(state):State<Arc<StateData>>,headers:HeaderMap,Json(config):Json<Config>)->Result<(HeaderMap,Json<Config>),Error>{
    // Invalidation brackets the atomic write, including a disconnected owner
    // request. Existing approvals cannot authorize a new configuration.
    tokio::spawn(async move{
        state.agent_settings.mcp_runtime.invalidate();
        let result=state.agent_settings.mcp.replace(&headers,config).await.map(response);
        state.agent_settings.mcp_runtime.invalidate();
        result
    }).await.map_err(failed)?
}
async fn mcp_status(State(state):State<Arc<StateData>>)->Result<Json<Value>,Error>{
    let config=state.agent_settings.mcp.load().await.map_err(mcp_settings::storage_error)?;
    let revision=mcp_settings::revision(&config);
    Ok(Json(json!({"revision":revision,"servers":state.agent_settings.mcp_runtime.view(&revision)})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeMcp{name:String}
async fn probe_mcp(State(state):State<Arc<StateData>>,headers:HeaderMap,Json(input):Json<ProbeMcp>)->Result<Json<Value>,Error>{
    let revision=headers.get(header::IF_MATCH).and_then(|v|v.to_str().ok()).map(str::to_owned)
        .ok_or((StatusCode::PRECONDITION_REQUIRED,"Обнови настройки MCP перед проверкой.".into()))?;
    tokio::task::spawn_blocking(move||state.agent_settings.mcp_runtime.probe(&state.agent_settings.mcp,&input.name,&revision)
        .map(Json).map_err(|e|(StatusCode::BAD_REQUEST,e.to_string()))).await.map_err(failed)?
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn code_mode_defaults_on_and_persists_owner_choice(){
        let dir=tempfile::tempdir().unwrap();
        let settings=Settings::open(dir.path()).unwrap();
        assert!(settings.code_mode_enabled());
        settings.set_code_mode(false).unwrap();
        drop(settings);
        let settings=Settings::open(dir.path()).unwrap();
        assert!(!settings.code_mode_enabled());
        settings.set_code_mode(true).unwrap();
        drop(settings);
        assert!(Settings::open(dir.path()).unwrap().code_mode_enabled());
    }
    #[test]fn ignores_old_agent_paths(){
        let dir=tempfile::tempdir().unwrap();
        fs::write(dir.path().join("AGENTS.md"),"old instructions").unwrap();
        fs::write(dir.path().join("mcp-servers.json"),"old config").unwrap();
        fs::create_dir(dir.path().join("skills")).unwrap();
        let settings=Settings::open(dir.path()).unwrap();
        assert_eq!(read_agents(&settings.agents).unwrap(),DEFAULT_AGENTS);
        assert_eq!(fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(),"old instructions");
        assert!(dir.path().join("agents/skills/lyra-implement/SKILL.md").is_file());
    }
    #[cfg(unix)]
    #[test]fn rejects_redirected_agent_directory(){
        let dir=tempfile::tempdir().unwrap();
        let other=tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(other.path(),dir.path().join("agents")).unwrap();
        assert!(Settings::open(dir.path()).is_err());
    }
    #[test]fn initializes_defaults_without_resetting_global_instructions(){
        let dir=tempfile::tempdir().unwrap();
        let settings=Settings::open(dir.path()).unwrap();
        assert_eq!(settings.agents,dir.path().canonicalize().unwrap().join("agents/AGENTS.md"));
        assert!(!dir.path().join("AGENTS.md").exists());
        assert_eq!(read_agents(&settings.agents).unwrap(),DEFAULT_AGENTS);
        save_agents(&settings.agents,"custom").unwrap();
        drop(settings);
        let settings=Settings::open(dir.path()).unwrap();
        assert_eq!(read_agents(&settings.agents).unwrap(),"custom");
        save_agents(&settings.agents,"").unwrap();drop(settings);
        assert_eq!(read_agents(&Settings::open(dir.path()).unwrap().agents).unwrap(),"");
    }
}
