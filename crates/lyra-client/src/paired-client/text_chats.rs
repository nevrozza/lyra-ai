//! Project Chat has no tools or workspace capabilities. Explicit owner
//! attachments are admitted separately from confirmed visible text history.
use std::{collections::{BTreeMap,BTreeSet},fs,io::{self,Read},path::{Path,PathBuf},sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}}};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use lyra_protocol::client_link::Handle;
use super::{api_catalog::Reservation,api_stream::{Output,MAX_OUTPUT},node_access::Admission,task_queue::{self,ChatSend}};

use super::pi_runner::media_store::{self,ImageAsset,UserImage,ChatImageQuality};

const MAX_DISK:usize=32*1024*1024;
const MAX_CHATS:usize=256;
const MAX_TURNS:usize=64;
const MAX_PROMPT:usize=12000;
const MAX_CONTEXT:usize=128*1024;
// JSON escaping may expand each output byte by six. Reserve space before
// dispatch, so another chat cannot consume the active turn's terminal budget.
const TURN_RESERVE:usize=2*MAX_OUTPUT*6+64*1024;
fn invalid(s:impl Into<String>)->io::Error{io::Error::other(s.into())}
fn identity(s:&str)->bool{s.len()==32&&s.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase())}
fn request_id(s:&str)->bool{(1..=80).contains(&s.len())&&s.bytes().all(|b|b.is_ascii_alphanumeric()||b"._-".contains(&b))}
fn name_ok(s:&str)->bool{!s.trim().is_empty()&&s.len()<=480&&!s.chars().any(char::is_control)}
fn prompt_ok(s:&str)->bool{!s.trim().is_empty()&&s.len()<=MAX_PROMPT&&!s.contains('\0')}
#[derive(Clone,Copy,Debug,Serialize,Deserialize,PartialEq,Eq)]
#[serde(rename_all="snake_case")]
enum Phase{Running,Completed,Incomplete,Failed,Cancelled,Interrupted}
#[derive(Clone,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Turn{
    request_id:String,node_id:String,model:String,prompt:String,status:Phase,
    #[serde(default,skip_serializing_if="Option::is_none")] thinking_mode:Option<String>,
    #[serde(default)] sequence:u64,
    #[serde(default,skip_serializing_if="Vec::is_empty")] image_attachments:Vec<ImageAsset>,
    #[serde(default,skip_serializing_if="Option::is_none")] image_quality:Option<ChatImageQuality>,
    #[serde(default,skip_serializing_if="Option::is_none")] phase:Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")] watchdog:Option<super::api_stream::WatchdogTiming>,
    #[serde(default,skip_serializing_if="Vec::is_empty")] ui_tools:Vec<Value>,
    text:String,reasoning:String,usage:Option<Value>,finish_reason:Option<String>,error:Option<String>,
    #[serde(default,skip_serializing_if="Option::is_none")] duration_ms:Option<u64>,
}
impl Turn{
    fn matches(&self,input:&ChatSend)->bool{self.node_id==input.node_id&&self.model==input.model&&self.prompt==input.prompt&&self.thinking_mode==input.thinking}
    fn update(&mut self,out:&Output){
        self.text=out.text.clone();self.reasoning=out.reasoning.clone();
        self.ui_tools=out.ui_tools.iter().filter(|row|row["kind"]=="recovery").cloned().collect();
        self.usage=out.usage.clone();self.finish_reason=out.finish_reason.clone();self.phase=out.phase.map(str::to_owned);self.watchdog=out.watchdog;
    }
}
#[derive(Clone,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Chat{id:String,project:String,name:String,turns:Vec<Turn>}
#[derive(Clone,Default,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Data{chats:Vec<Chat>}
struct State{data:Data,active:BTreeMap<String,Arc<AtomicBool>>,storage_failed:bool}
pub(super) struct Chats{path:PathBuf,media_base:PathBuf,state:Mutex<State>}
struct Run{started:std::time::Instant,project:String,chat:String,request:String,model:String,thinking:Option<String>,sequence:u64,previous_completed:bool,messages:Vec<Value>,image_attachments:Vec<ImageAsset>,image_quality:Option<ChatImageQuality>,stop:Arc<AtomicBool>}
enum Adapter{Api(Reservation,lyra_workspace::pi_runtime::Runtime),Compute(Handle,lyra_workspace::pi_runtime::Runtime),Webui(Arc<super::webui_session::Reservation>,lyra_workspace::pi_runtime::Runtime)}
fn text_node(id:&str)->bool{task_queue::node_id(id)||super::webui_session::webui_node(id)}

fn save(path:&Path,data:&Data)->io::Result<()>{
    if serde_json::to_vec(data)?.len()>MAX_DISK{return Err(invalid("Text chat storage is full"))}
    crate::storage::write_json(path,data)?;
    #[cfg(unix)]
    fs::File::open(path.parent().ok_or_else(||invalid("Invalid chat storage path"))?)?.sync_all()?;
    Ok(())
}
fn chat<'a>(data:&'a Data,project:&str,id:&str)->io::Result<&'a Chat>{
    data.chats.iter().find(|c|c.project==project&&c.id==id).ok_or_else(||invalid("Unknown Client text chat"))
}
fn chat_mut<'a>(data:&'a mut Data,project:&str,id:&str)->io::Result<&'a mut Chat>{
    data.chats.iter_mut().find(|c|c.project==project&&c.id==id).ok_or_else(||invalid("Unknown Client text chat"))
}
fn view(state:&State,project:&str,selected:Option<&str>)->io::Result<Value>{
    let chats=state.data.chats.iter().filter(|c|c.project==project).map(|c|json!({"id":c.id,"name":c.name,"mode":"chat","turn_count":c.turns.len(),"sequence":c.turns.last().map(|t|t.sequence).unwrap_or(0),"status":c.turns.last().map(|t|t.status)})).collect::<Vec<_>>();
    let mut turns=if let Some(id)=selected{json!(chat(&state.data,project,id)?.turns)}else{json!([])};
    for turn in turns.as_array_mut().into_iter().flatten(){turn["mode"]=json!("chat");}
    if selected.and_then(|id|state.active.get(id)).is_some_and(|s|s.load(Ordering::Acquire)){
        if let Some(t)=turns.as_array_mut().and_then(|a|a.last_mut()){t["status"]=json!("stopping");}
    }
    Ok(json!({"project_id":project,"chat_id":selected,"chats":chats,"turns":turns}))
}
fn history(c:&Chat,prompt:&str)->io::Result<Vec<Value>>{
    let mut pairs=Vec::new();
    let user=json!({"role":"user","content":prompt});
    let mut bytes=serde_json::to_vec(&user)?.len()+8;
    for t in c.turns.iter().rev().filter(|t|t.status==Phase::Completed&&!t.text.is_empty()){
        let pair=[json!({"role":"user","content":t.prompt}),json!({"role":"assistant","content":t.text})];
        let size=serde_json::to_vec(&pair)?.len()+2;
        if bytes+size>MAX_CONTEXT{break}
        bytes+=size;pairs.push(pair);
    }
    pairs.reverse();
    let mut messages=pairs.into_iter().flatten().collect::<Vec<_>>();messages.push(user);Ok(messages)
}
fn busy_node(s:&State,node:&str)->bool{
    s.data.chats.iter().any(|c|s.active.contains_key(&c.id)&&c.turns.last().is_some_and(|t|t.node_id==node))
}
fn validate_data(data:&Data)->io::Result<()>{
    let mut ids=BTreeSet::new();
    if data.chats.len()>MAX_CHATS{return Err(invalid("Too many text chats"))}
    for c in &data.chats{
        if !identity(&c.id)||!identity(&c.project)||!name_ok(&c.name)||!ids.insert(c.id.clone())||c.turns.len()>MAX_TURNS{return Err(invalid("Invalid saved text chat"))}
        let mut requests=BTreeSet::new();
        for t in &c.turns{
            if !request_id(&t.request_id)||!requests.insert(t.request_id.clone())||!text_node(&t.node_id)||!prompt_ok(&t.prompt)||t.model.trim().is_empty()||t.model.len()>512||t.text.len()>MAX_OUTPUT||t.reasoning.len()>MAX_OUTPUT{return Err(invalid("Invalid saved text turn"))}
        }
    }
    Ok(())
}

#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PortableText{data:Data}
impl PortableText{
    pub(super) fn chat_names(&self)->impl Iterator<Item=(&str,&str)>{
        self.data.chats.iter().map(|c|(c.id.as_str(),c.name.as_str()))
    }
    pub(super) fn assets(&self)->io::Result<Vec<ImageAsset>>{
        let mut assets=Vec::new();
        for turn in self.data.chats.iter().flat_map(|c|&c.turns){
            media_store::validate_delegated_images(&turn.image_attachments)?;
            assets.extend(turn.image_attachments.iter().cloned());
        }
        Ok(assets)
    }
    pub(super) fn validate(&self,project:&str)->io::Result<()>{
        if !identity(project)||self.data.chats.iter().any(|c|c.project!=project||c.turns.iter().any(|t|t.status==Phase::Running||t.sequence==u64::MAX)){
            return Err(invalid("Invalid or unsettled portable Chat history"))
        }
        validate_data(&self.data)?;
        self.assets()?;
        Ok(())
    }
}

impl Chats{
    pub(super) fn export_portable(&self,project:&str)->io::Result<PortableText>{
        let s=self.state.lock().map_err(|_|invalid("Text chats unavailable"))?;
        if s.storage_failed||s.data.chats.iter().any(|c|c.project==project&&s.active.contains_key(&c.id)){
            return Err(invalid("Finish active Chat messages before exporting"))
        }
        let snapshot=PortableText{data:Data{chats:s.data.chats.iter().filter(|c|c.project==project).cloned().collect()}};
        snapshot.validate(project)?;
        Ok(snapshot)
    }
    pub(super) fn ensure_import_empty(&self,target:&str)->io::Result<()>{
        let state=self.state.lock().map_err(|_|invalid("Text chats unavailable"))?;
        if state.storage_failed{return Err(invalid("Text chat storage failed; restart Client and inspect history"))}
        if state.data.chats.iter().any(|c|c.project==target){return Err(invalid("Destination already has Chat history"))}
        Ok(())
    }
    pub(super) fn import_portable(&self,source:&str,target:&str,mut text:PortableText,chat_ids:&BTreeMap<String,String>)->io::Result<()>{
        text.validate(source)?;
        let mut s=self.state.lock().map_err(|_|invalid("Text chats unavailable"))?;
        if s.data.chats.iter().any(|c|c.project==target){return Err(invalid("Destination already has Chat history"))}
        for chat in &mut text.data.chats{
            chat.project=target.into();
            chat.id=chat_ids.get(&chat.id).ok_or_else(||invalid("Missing conversation ID mapping"))?.clone();
        }
        let mut next=s.data.clone();next.chats.extend(text.data.chats);
        validate_data(&next)?;
        if serde_json::to_vec(&next)?.len().saturating_add(s.active.len().saturating_mul(TURN_RESERVE))>MAX_DISK{return Err(invalid("Text chat storage is full"))}
        self.commit(&mut s,next)
    }
    pub(super) fn ensure_archive_idle(&self,project:&str)->io::Result<()>{
        self.ensure_archive_selection_idle(project,&BTreeSet::new(),true)
    }
    pub(super) fn ensure_archive_selection_idle(&self,project:&str,chats:&BTreeSet<String>,whole:bool)->io::Result<()>{
        let s=self.state.lock().map_err(|_|invalid("Text chats unavailable"))?;
        if s.storage_failed||s.data.chats.iter().any(|c|c.project==project&&(whole||chats.contains(&c.id))&&(s.active.contains_key(&c.id)||c.turns.iter().any(|t|t.status==Phase::Running))){
            return Err(invalid("Finish active messages in the selected chats and resolve storage errors before changing the archive"))
        }
        Ok(())
    }
    pub(super) fn delete_history(&self,project:&str,chats:&BTreeSet<String>,whole:bool)->io::Result<()>{
        let mut s=self.state.lock().map_err(|_|invalid("Text chats unavailable"))?;
        if s.storage_failed||s.data.chats.iter().any(|c|c.project==project&&(whole||chats.contains(&c.id))&&(s.active.contains_key(&c.id)||c.turns.iter().any(|t|t.status==Phase::Running))){return Err(invalid("Selected chats have active text generation or storage errors"))}
        let mut next=s.data.clone();
        next.chats.retain(|c|c.project!=project||(!whole&&!chats.contains(&c.id)));
        if next.chats.len()!=s.data.chats.len(){self.commit(&mut s,next)?;}
        Ok(())
    }
    pub(super) fn node_active(&self,node:&str)->bool{busy_node(&self.state.lock().expect("text chats"),node)}
    pub(super) fn open(base:&Path)->io::Result<Self>{Self::open_with_media(base,base)}
    pub(super) fn open_with_media(base:&Path,media_base:&Path)->io::Result<Self>{
        let path=base.join("client-text-chats.json");
        let mut data:Data=match fs::symlink_metadata(&path){
            Ok(meta)=>{
                if !meta.is_file()||meta.file_type().is_symlink()||meta.len()>MAX_DISK as u64{return Err(invalid("Invalid text chat storage"))}
                #[cfg(unix)]{use std::os::unix::fs::MetadataExt;if meta.uid()!=unsafe{libc::geteuid()}||meta.mode()&0o077!=0||meta.nlink()!=1{return Err(invalid("Unsafe text chat permissions"))}}
                #[cfg(windows)]{use std::os::windows::fs::MetadataExt;if meta.file_attributes()&0x400!=0{return Err(invalid("Unsafe text chat reparse point"))}}
                let mut bytes=Vec::new();fs::File::open(&path)?.take((MAX_DISK+1) as u64).read_to_end(&mut bytes)?;
                if bytes.len()>MAX_DISK{return Err(invalid("Oversized text chat storage"))}
                serde_json::from_slice(&bytes)?
            },
            Err(e) if e.kind()==io::ErrorKind::NotFound=>Data::default(),Err(e)=>return Err(e),
        };
        validate_data(&data)?;
        let mut recovered=false;
        for turn in data.chats.iter_mut().flat_map(|c|&mut c.turns){
            if turn.status==Phase::Running{turn.status=Phase::Interrupted;turn.error=Some("Client stopped during generation; request will not be replayed".into());recovered=true;}
        }
        if recovered{save(&path,&data)?;}
        Ok(Self{path,media_base:media_base.to_path_buf(),state:Mutex::new(State{data,active:BTreeMap::new(),storage_failed:false})})
    }
    pub(super) fn mark_media_references(&self,projects:&BTreeSet<String>,refs:&mut media_store::MediaReferences)->io::Result<()>{
        let state=self.state.lock().map_err(|_|invalid("Chat history unavailable"))?;
        if state.storage_failed||!state.active.is_empty(){return Err(invalid("Chat history is active or unavailable"))}
        for chat in state.data.chats.iter().filter(|c|projects.contains(&c.project)){
            for turn in &chat.turns{media_store::mark_assets(refs,&chat.project,&turn.image_attachments)?;}
        }
        Ok(())
    }
    fn commit(&self,state:&mut State,next:Data)->io::Result<()>{
        if state.storage_failed{return Err(invalid("Text chat storage failed; restart Client and inspect history"))}
        if let Err(e)=save(&self.path,&next){state.storage_failed=true;return Err(e)}
        state.data=next;Ok(())
    }
    pub(super) fn read(&self,project:&str,id:Option<&str>)->io::Result<Value>{
        view(&self.state.lock().expect("text chats"),project,id)
    }
    pub(super) fn read_chat_image(&self,project:&str,id:&str,request:&str,asset:&str)->io::Result<(&'static str,Vec<u8>)>{
        self.with_chat_image_reference(project,id,request,asset,||media_store::read_asset(&self.media_base,project,asset))
    }
    fn with_chat_image_reference<T>(&self,project:&str,id:&str,request:&str,asset:&str,read:impl FnOnce()->io::Result<T>)->io::Result<T>{
        if !identity(project)||!identity(id)||!request_id(request){return Err(invalid("Invalid Chat image scope"))}
        let state=self.state.lock().map_err(|_|invalid("Chat history unavailable"))?;
        let turn=chat(&state.data,project,id)?.turns.iter().find(|t|t.request_id==request).ok_or_else(||invalid("Unknown Chat message"))?;
        if !turn.image_attachments.iter().any(|a|a.id()==asset){return Err(invalid("Image is not attached to this Chat message"))}
        let result=read();drop(state);result
    }
    pub(super) fn create(&self,project:&str,id:&str,name:&str)->io::Result<Value>{
        if !identity(project)||!identity(id)||!name_ok(name){return Err(invalid("Invalid conversation identity or name"))}
        let mut s=self.state.lock().expect("text chats");
        if let Some(c)=s.data.chats.iter().find(|c|c.id==id){
            if c.project!=project||c.name!=name{return Err(invalid("Chat ID already belongs to a different conversation"))}
            return view(&s,project,Some(id))
        }
        if s.data.chats.len()>=MAX_CHATS{return Err(invalid("Text chat capacity reached"))}
        let mut next=s.data.clone();next.chats.push(Chat{id:id.into(),project:project.into(),name:name.into(),turns:vec![]});
        if serde_json::to_vec(&next)?.len().saturating_add(s.active.len()*TURN_RESERVE)>MAX_DISK{return Err(invalid("Text chat storage is full"))}
        self.commit(&mut s,next)?;view(&s,project,Some(id))
    }
    pub(super) fn existing(&self,input:&ChatSend)->io::Result<Option<Value>>{
        self.existing_images(input,&[],None)
    }
    pub(super) fn existing_images(&self,input:&ChatSend,assets:&[ImageAsset],quality:Option<ChatImageQuality>)->io::Result<Option<Value>>{
        let s=self.state.lock().expect("text chats");
        let c=chat(&s.data,&input.project_id,&input.chat_id)?;
        if let Some(t)=c.turns.iter().find(|t|t.request_id==input.request_id){
            if !t.matches(input)||t.image_attachments!=assets||t.image_quality!=quality{return Err(invalid("Request ID already belongs to a different message"))}
            return Ok(Some(view(&s,&input.project_id,Some(&input.chat_id))?))
        }
        Ok(None)
    }
    #[cfg(test)]
    fn begin(&self,input:ChatSend)->io::Result<(Value,Option<Run>)>{self.begin_with_context(input,None)}
    #[cfg(test)]
    fn begin_with_context(&self,input:ChatSend,context:Option<super::http::ConversationContext>)->io::Result<(Value,Option<Run>)>{
        self.begin_with_images(input,context,&[],None)
    }
    fn begin_with_images(&self,input:ChatSend,context:Option<super::http::ConversationContext>,images:&[UserImage],quality:Option<ChatImageQuality>)->io::Result<(Value,Option<Run>)>{
        let assets=media_store::attachment_manifest(images)?;
        if assets.is_empty()!=quality.is_none(){return Err(invalid("Image quality requires image attachments"))}
        if let Some(q)=quality{media_store::validate_chat_quality(&assets,q)?;}
        if !request_id(&input.request_id)||!prompt_ok(&input.prompt)||!text_node(&input.node_id)||input.model.trim().is_empty()||input.model.len()>512{return Err(invalid("Invalid text chat message or execution node"))}
        let mut s=self.state.lock().expect("text chats");
        let c=chat(&s.data,&input.project_id,&input.chat_id)?;
        if let Some(t)=c.turns.iter().find(|t|t.request_id==input.request_id){
            if !t.matches(&input)||t.image_attachments!=assets||t.image_quality!=quality{return Err(invalid("Request ID already belongs to a different message"))}
            return Ok((view(&s,&input.project_id,Some(&input.chat_id))?,None))
        }
        if s.active.contains_key(&c.id)||c.turns.iter().any(|t|t.status==Phase::Running){return Err(invalid("Wait for the current text generation"))}
        if c.turns.len()>=MAX_TURNS{return Err(invalid("Conversation limit reached; create a new chat"))}
        // External adapters already own a bounded slot. Compute's paired link
        // still admits only one text/inference stream.
        if !task_queue::api_node(&input.node_id)&&!super::webui_session::webui_node(&input.node_id)&&busy_node(&s,&input.node_id){return Err(invalid("Selected Compute already has an active text generation"))}
        let sequence=context.as_ref().map(|c|c.sequence).unwrap_or(0);
        let previous_completed=context.as_ref().is_some_and(|c|c.previous_completed);
        let messages=if let Some(context)=context{context.text_messages(&input.prompt)?}else{history(c,&input.prompt)?};
        let mut next=s.data.clone();
        chat_mut(&mut next,&input.project_id,&input.chat_id)?.turns.push(Turn{request_id:input.request_id.clone(),node_id:input.node_id,model:input.model.clone(),thinking_mode:input.thinking.clone(),prompt:input.prompt,status:Phase::Running,sequence,image_attachments:assets.clone(),image_quality:quality,phase:None,watchdog:None,ui_tools:vec![],text:String::new(),reasoning:String::new(),usage:None,finish_reason:None,error:None,duration_ms:None});
        if serde_json::to_vec(&next)?.len().saturating_add((s.active.len()+1)*TURN_RESERVE)>MAX_DISK{return Err(invalid("Text chat storage is full"))}
        // Store the originals before the durable receipt; no request is
        // admitted on partial storage failure. Pixels never enter chat JSON.
        if !images.is_empty(){
            media_store::save_attachments(&self.media_base,&input.project_id,images)?;
        }
        // Durable receipt before any network request; no retry on restart.
        self.commit(&mut s,next)?;
        let stop=Arc::new(AtomicBool::new(false));
        s.active.insert(input.chat_id.clone(),stop.clone());
        let initial=view(&s,&input.project_id,Some(&input.chat_id))?;
        Ok((initial,Some(Run{started:std::time::Instant::now(),project:input.project_id,chat:input.chat_id,request:input.request_id,model:input.model,thinking:input.thinking,sequence,previous_completed,messages,image_attachments:assets,image_quality:quality,stop})))
    }
    fn publish(&self,run:&Run,out:&Output){
        let mut s=self.state.lock().expect("text chats");
        if !s.active.get(&run.chat).is_some_and(|f|Arc::ptr_eq(f,&run.stop))||run.stop.load(Ordering::Acquire){return}
        if let Ok(c)=chat_mut(&mut s.data,&run.project,&run.chat){
            if let Some(t)=c.turns.last_mut().filter(|t|t.request_id==run.request&&t.status==Phase::Running){t.update(out);}
        }
    }
    fn finish(&self,run:&Run,result:io::Result<Output>,revoked:bool)->io::Result<()>{
        let mut s=self.state.lock().expect("text chats");
        if !s.active.get(&run.chat).is_some_and(|f|Arc::ptr_eq(f,&run.stop)){return Err(invalid("Text generation identity changed"))}
        let mut next=s.data.clone();
        let t=chat_mut(&mut next,&run.project,&run.chat)?.turns.last_mut().filter(|t|t.request_id==run.request).ok_or_else(||invalid("Missing generation receipt"))?;
        if revoked{t.status=Phase::Failed;t.error=Some("Project authorization changed; no further data will be sent".into());}
        else if run.stop.load(Ordering::Acquire){t.status=Phase::Cancelled;}
        else{match result{
            Ok(out)=>{t.update(&out);t.status=if out.finish_reason.as_deref()==Some("stop"){Phase::Completed}else{Phase::Incomplete};}
            Err(e)=>{t.status=Phase::Failed;t.error=Some(e.to_string().chars().take(1024).collect());}
        }}
        t.phase=None;t.watchdog=None;t.duration_ms=Some(run.started.elapsed().as_millis().min(u64::MAX as u128) as u64);
        let saved=self.commit(&mut s,next);
        if saved.is_err(){
            // The on-disk running receipt remains non-replayable. Preserve
            // the visible partial result and surface the persistence fault.
            if let Ok(c)=chat_mut(&mut s.data,&run.project,&run.chat){
                if let Some(t)=c.turns.last_mut(){t.status=Phase::Interrupted;t.error=Some("Could not save terminal result; restart Client and inspect history".into());}
            }
        }
        s.active.remove(&run.chat);saved
    }
    pub(super) fn stop(&self,project:&str,id:&str,request:&str)->io::Result<Value>{
        let s=self.state.lock().expect("text chats");
        let c=chat(&s.data,project,id)?;
        if c.turns.last().is_none_or(|t|t.request_id!=request){return Err(invalid("Generation identity changed"))}
        if let Some(stop)=s.active.get(id){stop.store(true,Ordering::Release);}
        view(&s,project,Some(id))
    }
    pub(super) fn start(self:&Arc<Self>,input:ChatSend,reservation:Reservation,admission:Admission,context:super::http::ConversationContext)->io::Result<Value>{
        self.start_images(input,reservation,admission,context,&[],None)
    }
    pub(super) fn start_images(self:&Arc<Self>,input:ChatSend,reservation:Reservation,admission:Admission,context:super::http::ConversationContext,images:&[UserImage],quality:Option<ChatImageQuality>)->io::Result<Value>{
        if !reservation.models.contains(&input.model){return Err(invalid("Select an exact discovered API model"))}
        let runtime=super::client_runtime::selected(&crate::data_directory())?;
        self.start_adapter(input,Adapter::Api(reservation,runtime),admission,context,images,quality)
    }
    pub(super) fn start_compute(self:&Arc<Self>,input:ChatSend,handle:Handle,admission:Admission,context:super::http::ConversationContext)->io::Result<Value>{
        self.start_compute_images(input,handle,admission,context,&[],None)
    }
    pub(super) fn start_compute_images(self:&Arc<Self>,input:ChatSend,handle:Handle,admission:Admission,context:super::http::ConversationContext,images:&[UserImage],quality:Option<ChatImageQuality>)->io::Result<Value>{
        if !handle.compute_status().is_some_and(|s|s["client_pi"]==true){return Err(invalid("Update selected Compute for Client-owned Pi"))}
        let runtime=super::client_runtime::selected(&crate::data_directory())?;
        self.start_adapter(input,Adapter::Compute(handle,runtime),admission,context,images,quality)
    }
    pub(super) fn start_webui(self:&Arc<Self>,input:ChatSend,reservation:super::webui_session::Reservation,admission:Admission,context:super::http::ConversationContext)->io::Result<Value>{
        self.start_webui_images(input,reservation,admission,context,&[],None)
    }
    pub(super) fn start_webui_images(self:&Arc<Self>,input:ChatSend,reservation:super::webui_session::Reservation,admission:Admission,context:super::http::ConversationContext,images:&[UserImage],quality:Option<ChatImageQuality>)->io::Result<Value>{
        let runtime=super::client_runtime::selected(&crate::data_directory())?;
        self.start_adapter(input,Adapter::Webui(Arc::new(reservation),runtime),admission,context,images,quality)
    }
    fn start_adapter(self:&Arc<Self>,input:ChatSend,adapter:Adapter,admission:Admission,context:super::http::ConversationContext,images:&[UserImage],quality:Option<ChatImageQuality>)->io::Result<Value>{
        admission.check()?;
        if input.thinking.as_deref().is_some_and(|mode|!lyra_protocol::client_link::valid_thinking_mode(mode))||
            (input.thinking.is_some()&&!matches!(&adapter,Adapter::Compute(..))){
            return Err(invalid("Thinking mode override is invalid or unsupported by this node"));
        }
        if !images.is_empty()&&!crate::agent_settings::current()?.vision_enabled(&input.node_id,&input.model){
            return Err(invalid("Enable Vision for the selected node/model before sending Chat images"))
        }
        let (initial,run)=self.begin_with_images(input,Some(context),images,quality)?;
        let Some(run)=run else{return Ok(initial)};
        let run=Arc::new(run);let this=self.clone();
        tokio::spawn(async move{
            let result=if let Some(quality)=run.image_quality{
                let (runtime,target,tokens)=match &adapter{
                    Adapter::Compute(handle,runtime)=>(runtime,super::pi_broker::Target::Compute(handle.clone()),None),
                    Adapter::Api(reservation,runtime)=>(runtime,super::pi_broker::Target::Api(reservation.profile.clone()),Some(reservation.profile.context_for(&run.model))),
                    Adapter::Webui(reservation,runtime)=>(runtime,super::pi_broker::Target::Webui(reservation.clone()),Some(reservation.pi_context_tokens(&run.model))),
                };
                let guard=admission.clone();let check=Arc::new(move||guard.check());
                super::pi_runner::run_visual_chat(runtime,target,tokens,&run.project,&run.model,&run.messages,&run.image_attachments,quality,run.thinking.clone(),check,&run.stop,|out|{
                    if admission.revoked(){run.stop.store(true,Ordering::Release);}else{this.publish(&run,out);}
                }).await
            }else if let Adapter::Compute(handle,runtime)=&adapter{
                let guard=admission.clone();
                let check=Arc::new(move||guard.check());
                super::pi_runner::run_chat(runtime,handle.clone(),&run.project,&run.chat,&run.model,
                    run.sequence,run.previous_completed,&run.messages,run.thinking.clone(),check,&run.stop,|out|{
                        if admission.revoked(){run.stop.store(true,Ordering::Release);}else{this.publish(&run,out);}
                    }).await
            }else if let Adapter::Api(reservation,runtime)=&adapter{
                let guard=admission.clone();let check=Arc::new(move||guard.check());
                super::pi_runner::run_api_chat(runtime,reservation.profile.clone(),&run.project,&run.model,&run.messages,check,&run.stop,|out|{
                    if admission.revoked(){run.stop.store(true,Ordering::Release);}else{this.publish(&run,out);}
                }).await
            }else if let Adapter::Webui(reservation,runtime)=&adapter{
                let guard=admission.clone();let check=Arc::new(move||guard.check());
                super::pi_runner::run_external_chat(runtime,super::pi_broker::Target::Webui(reservation.clone()),reservation.pi_context_tokens(&run.model),&run.project,&run.model,&run.messages,check,&run.stop,|out|{
                    if admission.revoked(){run.stop.store(true,Ordering::Release);}else{this.publish(&run,out);}
                }).await
            }else{unreachable!("all project chat adapters use Client Pi")
            };
            let _=this.finish(&run,result,admission.revoked());
            // Hold the catalog reservation until the terminal receipt has
            // been recorded; Work and API node chat cannot overlap it.
            drop(adapter);
        });
        Ok(initial)
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    use super::super::api_stream;
    fn input(id:&str,node:char,model:&str,prompt:&str)->ChatSend{
        ChatSend{project_id:"a".repeat(32),chat_id:"b".repeat(32),request_id:id.into(),node_id:format!("api:{}",node.to_string().repeat(32)),model:model.into(),prompt:prompt.into(),thinking:None}
    }
    #[test]
    fn portable_text_preserves_messages_and_shared_chat_id_mapping(){
        let dir=tempfile::tempdir().unwrap();
        let other=tempfile::tempdir().unwrap();
        let chats=Chats::open(dir.path()).unwrap();
        let dest=Chats::open(other.path()).unwrap();
        let source="a".repeat(32);let id="b".repeat(32);
        let target="d".repeat(32);let new_chat="e".repeat(32);
        chats.create(&source,&id,"Conversation").unwrap();
        let (_,run)=chats.begin(input("one",'c',"first","Inspect")).unwrap();
        assert!(chats.export_portable(&source).is_err());
        chats.finish(&run.unwrap(),Err(invalid("settled failure")),false).unwrap();
        let history=chats.export_portable(&source).unwrap();
        let history=serde_json::from_slice(&serde_json::to_vec(&history).unwrap()).unwrap();
        assert!(dest.ensure_import_empty(&target).is_ok());
        dest.import_portable(&source,&target,history,&BTreeMap::from([(id,new_chat.clone())])).unwrap();
        assert!(dest.ensure_import_empty(&target).is_err());
        assert!(dest.ensure_import_empty(&source).is_ok());
        assert_eq!(dest.read(&target,Some(&new_chat)).unwrap()["turns"][0]["prompt"],"Inspect");
        drop(dest);
        assert_eq!(Chats::open(other.path()).unwrap().read(&target,Some(&new_chat)).unwrap()["turns"][0]["request_id"],"one");
    }
    #[test]fn chat_image_receipts_preserve_originals_scope_and_quality(){
        let dir=tempfile::tempdir().unwrap();
        let legacy=crate::private_child(dir.path(),"projects").unwrap();
        let c=Chats::open(&legacy).unwrap();
        let p="a".repeat(32);let id="b".repeat(32);let other="d".repeat(32);
        c.create(&p,&id,"Conversation").unwrap();c.create(&p,&other,"Other").unwrap();
        let png="iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=";
        let images:Vec<UserImage>=serde_json::from_value(json!([{"mime_type":"image/png","data":png}])).unwrap();
        let assets=media_store::attachment_manifest(&images).unwrap();
        let asset=assets[0].id();
        let (initial,run)=c.begin_with_images(input("one",'c',"first","Inspect"),None,&images,Some(ChatImageQuality::High)).unwrap();
        assert_eq!(initial["turns"][0]["image_quality"],"high");
        assert_eq!(initial["turns"][0]["image_attachments"][0]["id"],asset);
        assert!(!initial.to_string().contains(png));
        assert_eq!(run.as_ref().unwrap().image_quality,Some(ChatImageQuality::High));
        assert!(c.existing_images(&input("one",'c',"first","Inspect"),&assets,Some(ChatImageQuality::High)).unwrap().is_some());
        assert!(c.existing_images(&input("one",'c',"first","Inspect"),&assets,Some(ChatImageQuality::Original)).is_err());
        assert!(c.existing(&input("one",'c',"first","Inspect")).is_err());
        assert_eq!(c.read_chat_image(&p,&id,"one",asset).unwrap().0,"image/png");
        assert!(c.read_chat_image(&p,&other,"one",asset).is_err());
        assert!(c.read_chat_image(&p,&id,"other",asset).is_err());
        c.finish(&run.unwrap(),Err(invalid("test complete")),false).unwrap();
        drop(c);
        let c=Chats::open_with_media(&legacy,dir.path()).unwrap();
        assert!(c.read_chat_image(&p,&id,"one",asset).is_ok());
        assert_eq!(media_store::chat_prompt_images(dir.path(),&p,&assets).unwrap()[0]["data"],png);
        let mut refs=media_store::MediaReferences::new();
        c.mark_media_references(&BTreeSet::from([p.clone()]),&mut refs).unwrap();
        assert!(refs[&p].contains(asset));
        c.delete_history(&p,&BTreeSet::from([id.clone()]),false).unwrap();
        assert!(c.read_chat_image(&p,&id,"one",asset).is_err());
    }
    #[test]fn deleting_history_requires_settled_text_generation(){
        let dir=tempfile::tempdir().unwrap();let c=Chats::open(dir.path()).unwrap();
        let p="a".repeat(32);let id="b".repeat(32);
        c.create(&p,&id,"Conversation").unwrap();
        let (_,run)=c.begin(input("one",'c',"first","Hello")).unwrap();
        let run=run.unwrap();
        assert!(c.ensure_archive_idle(&p).is_err());
        assert!(c.delete_history(&p,&BTreeSet::from([id.clone()]),false).is_err());
        let independent="d".repeat(32);
        c.create(&p,&independent,"Independent").unwrap();
        let selection=BTreeSet::from([independent.clone()]);
        c.ensure_archive_selection_idle(&p,&selection,false).unwrap();
        c.delete_history(&p,&selection,false).unwrap();
        assert!(c.read(&p,Some(&independent)).is_err());
        assert!(c.ensure_archive_idle(&p).is_err());
        let mut out=Output::default();out.text="Answer".into();out.finish_reason=Some("stop".into());
        c.finish(&run,Ok(out),false).unwrap();
        c.ensure_archive_idle(&p).unwrap();
        c.delete_history(&p,&BTreeSet::from([id.clone()]),false).unwrap();
        drop(c);let c=Chats::open(dir.path()).unwrap();
        assert!(c.read(&p,Some(&id)).is_err());
    }
    #[test]fn hub_text_chat_streams_and_switches_adapters_using_only_confirmed_text(){
        let dir=tempfile::tempdir().unwrap();let c=Chats::open(dir.path()).unwrap();
        let p="a".repeat(32);let id="b".repeat(32);
        c.create(&p,&id,"Conversation").unwrap();
        let (_,run)=c.begin(input("one",'c',"first","Hello")).unwrap();let run=run.unwrap();
        let mut out=Output::default();out.text="Part".into();out.reasoning="private reasoning".into();
        c.publish(&run,&out);
        assert_eq!(c.read(&p,Some(&id)).unwrap()["turns"][0]["text"],"Part");
        assert!(c.read(&p,Some(&id)).unwrap()["turns"][0]["duration_ms"].is_null());
        assert!(c.begin(input("two",'d',"second","Next")).is_err());
        assert!(c.begin(input("one",'c',"first","Hello")).unwrap().1.is_none());
        assert!(c.existing(&input("one",'d',"first","Hello")).is_err());
        out.text="Answer".into();out.finish_reason=Some("stop".into());c.finish(&run,Ok(out),false).unwrap();
        drop(c);let c=Chats::open(dir.path()).unwrap();
        assert!(c.read(&p,Some(&id)).unwrap()["turns"][0]["duration_ms"].is_u64());
        let mut second=input("two",'d',"second","Next");second.node_id=format!("pc:{}","d".repeat(64));
        let (_,next)=c.begin(second).unwrap();let next=next.unwrap();
        assert_eq!(next.messages,json!([{"role":"user","content":"Hello"},{"role":"assistant","content":"Answer"},{"role":"user","content":"Next"}]).as_array().unwrap().clone());
        assert!(c.stop(&p,&id,"one").is_err());
        c.stop(&p,&id,"two").unwrap();c.finish(&next,Err(invalid("stopped")),false).unwrap();
        assert_eq!(c.read(&p,Some(&id)).unwrap()["turns"][1]["status"],"cancelled");
        let mut third=input("three",'c',"first","Again");third.node_id=format!("webui:{}","e".repeat(32));
        assert!(task_queue::node_id(&third.node_id));
        let (_,run)=c.begin(third).unwrap();let run=run.unwrap();assert_eq!(run.messages.len(),3);
        let mut out=Output::default();out.text="Native reply".into();out.finish_reason=Some("stop".into());
        c.finish(&run,Ok(out),false).unwrap();
        drop(c);let c=Chats::open(dir.path()).unwrap();
        assert_eq!(c.read(&p,Some(&id)).unwrap()["turns"][2]["text"],"Native reply");
    }
    #[test]fn hub_text_chat_uses_streaming_adapter_without_project_tools(){
        use std::{io::{BufRead,BufReader,Write},net::TcpListener,thread,time::Duration};
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint=listener.local_addr().unwrap();
        let server=thread::spawn(move||{
            let (mut socket,_)=listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader=BufReader::new(&socket);let mut line=String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST /api/chat/completions HTTP/1.1"));
            let mut size=0usize;let mut authorized=false;
            loop{
                line.clear();if reader.read_line(&mut line).unwrap()==0||line.trim().is_empty(){break}
                if let Some((name,value))=line.split_once(':'){
                    if name.eq_ignore_ascii_case("content-length"){size=value.trim().parse().unwrap();}
                    if name.eq_ignore_ascii_case("authorization"){authorized=value.trim()=="Bearer test-secret";}
                }
            }
            assert!(authorized&&size>0&&size<10000);
            let mut bytes=vec![0;size];reader.read_exact(&mut bytes).unwrap();drop(reader);
            let body:Value=serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["model"],"exact-model");assert_eq!(body["stream"],true);
            assert!(body.get("tools").is_none());
            assert_eq!(body["messages"],json!([{"role":"user","content":"Only text"}]));
            let wire=concat!(
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Part \"}}]}\n\n",
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"two\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n");
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{wire}",wire.len()).unwrap();
        });
        let dir=tempfile::tempdir().unwrap();
        let c=Chats::open(dir.path()).unwrap();let p="a".repeat(32);let id="b".repeat(32);
        c.create(&p,&id,"Streaming").unwrap();
        let (_,run)=c.begin(input("one",'c',"exact-model","Only text")).unwrap();let run=run.unwrap();
        let profile:super::super::api_catalog::Profile=serde_json::from_value(json!({"id":"c".repeat(32),"name":"Mock","base_url":format!("http://{endpoint}/api"),"api_key":"test-secret","protocol":"compatible"})).unwrap();
        let mut saw_partial=false;
        let result=api_stream::generate_round(&profile,&run.model,&run.messages,Default::default(),&[],&run.stop,|out|{
            c.publish(&run,out);
            if out.text=="Part "{saw_partial=true;assert_eq!(c.read(&p,Some(&id)).unwrap()["turns"][0]["text"],"Part ");}
        });
        assert!(saw_partial);c.finish(&run,result,false).unwrap();
        assert_eq!(c.read(&p,Some(&id)).unwrap()["turns"][0]["text"],"Part two");
        assert_eq!(c.read(&p,Some(&id)).unwrap()["turns"][0]["status"],"completed");
        server.join().unwrap();
    }
    #[test]fn hub_text_chat_restart_never_replays_running_receipt(){
        let dir=tempfile::tempdir().unwrap();let p="a".repeat(32);let id="b".repeat(32);
        let c=Chats::open(dir.path()).unwrap();c.create(&p,&id,"Offline").unwrap();
        c.begin(input("one",'c',"test","Hello")).unwrap();drop(c);
        let c=Chats::open(dir.path()).unwrap();
        assert_eq!(c.read(&p,Some(&id)).unwrap()["turns"][0]["status"],"interrupted");
        assert!(c.existing(&input("one",'c',"test","Hello")).unwrap().is_some());
        assert!(c.read(&"e".repeat(32),Some(&id)).is_err());
        let (_,run)=c.begin(input("new",'d',"next","New request")).unwrap();assert_eq!(run.unwrap().messages.len(),1);
    }
}
