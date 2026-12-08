//! External API catalog and owner text-chat admission. No project data or
//! workspace grants leave the Client. Secrets never enter status JSON.
use std::{collections::{BTreeMap,BTreeSet},io::{self,Read},path::Path,sync::Mutex,time::Duration};
use lyra_protocol::client_store::ExternalApiStore;
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use url::{Host,Url};
use super::api_chat::Chat;
use std::sync::Arc;

const MAX_PROFILES:usize=8;
fn default_pi_context()->u32{8192}
fn valid_pi_context(tokens:u32)->bool{(1024..=1<<20).contains(&tokens)}
const MAX_BODY:u64=1024*1024;
fn invalid(s:&str)->io::Error{io::Error::other(s)}
pub(super) const OPENAI_BASE:&str="https://api.openai.com/v1";
#[derive(Clone,Copy,Debug,Default,Deserialize,Serialize,PartialEq,Eq)]
#[serde(rename_all="snake_case")]
pub(super) enum Protocol{#[default] Compatible,Openai}
#[derive(Clone,Deserialize,Serialize,PartialEq,Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile{id:String,name:String,pub(super) base_url:String,pub(super) api_key:String,#[serde(default)] needs_key:bool,#[serde(default)] pub(super) protocol:Protocol,#[serde(default="default_pi_context")] pub(super) pi_context_tokens:u32,#[serde(default,skip_serializing_if="Vec::is_empty")] manual_models:Vec<String>,#[serde(default,skip_serializing_if="BTreeMap::is_empty")] model_settings:BTreeMap<String,ModelSettings>}
#[derive(Clone,Default,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
struct Data{profiles:Vec<Profile>,#[serde(default)] max_slots:BTreeMap<String,usize>}
impl Data{fn slots(&self,id:&str)->usize{self.max_slots.get(id).copied().unwrap_or(1)}}
// Request customization is owner data, not a way for Pi or a remote model
// to modify the broker's admitted messages, credentials, tools or transport.
#[derive(Clone,Debug,Deserialize,Serialize,PartialEq,Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct ModelSelector{field:String,value:Value}
#[derive(Clone,Debug,Default,Deserialize,Serialize,PartialEq,Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct ModelSettings{
    #[serde(default,skip_serializing_if="Option::is_none")] context_tokens:Option<u32>,
    #[serde(default,skip_serializing_if="Option::is_none")] selector:Option<ModelSelector>,
    #[serde(default,skip_serializing_if="BTreeMap::is_empty")] parameters:BTreeMap<String,Value>,
}
fn custom_field(field:&str)->bool{
    !field.is_empty()&&field.len()<=128&&field.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'_'|b'-'))
        &&!matches!(field.to_ascii_lowercase().as_str(),
            "model"|"messages"|"input"|"stream"|"stream_options"|"tools"|"tool_choice"|"parallel_tool_calls"|
            "functions"|"function_call"|"n"|"store"|"background"|"previous_response_id"|"conversation"|
            "instructions"|"system"|"developer"|"include"|"modalities"|"audio"|"api_key"|"apikey"|
            "authorization"|"headers"|"url"|"base_url"|"endpoint"|"token"|"password"|"extra_body"|
            "extra_headers"|"__proto__"|"constructor"|"prototype")
}
impl ModelSettings{
    fn validate(&self,protocol:Protocol)->io::Result<()>{
        if self.context_tokens.is_some_and(|n|!valid_pi_context(n)){return Err(invalid("Model context must be between 1024 and 1048576 tokens"))}
        if protocol==Protocol::Openai&&(self.selector.is_some()||!self.parameters.is_empty()){
            return Err(invalid("Custom request fields require a compatible API connection"))
        }
        if self.parameters.len()>64||self.parameters.keys().any(|key|!custom_field(key)){
            return Err(invalid("Invalid or protected custom request field"))
        }
        if let Some(selector)=&self.selector{
            if !(selector.field.is_empty()&&selector.value.is_null()||selector.field=="model"||custom_field(&selector.field))
                ||self.parameters.contains_key(&selector.field)
                ||!(selector.value.is_string()||selector.value.is_number()||selector.value.is_boolean()||selector.value.is_null()){
                return Err(invalid("Invalid model selector; choose a separate field and scalar JSON value"))
            }
        }
        if serde_json::to_vec(self)?.len()>16*1024{return Err(invalid("Model settings exceed 16 KiB"))}
        Ok(())
    }
}
impl Profile{
    pub(super) fn node_id(&self)->String{format!("api:{}",self.id)}
    pub(super) fn context_for(&self,model:&str)->u32{
        self.model_settings.get(model).and_then(|s|s.context_tokens).unwrap_or(self.pi_context_tokens)
    }
    pub(super) fn apply_request_settings(&self,model:&str,mut body:Value)->io::Result<Value>{
        let Some(settings)=self.model_settings.get(model) else{return Ok(body)};
        settings.validate(self.protocol)?;
        if self.protocol!=Protocol::Compatible{return Ok(body)}
        let fields=body.as_object_mut().ok_or_else(||invalid("Invalid API request body"))?;
        if fields.get("model").and_then(Value::as_str)!=Some(model){return Err(invalid("Custom API request model does not match admission"))}
        if let Some(selector)=&settings.selector{
            fields.remove("model");
            if !selector.field.is_empty(){fields.insert(selector.field.clone(),selector.value.clone());}
        }
        // User-selected generation options override the SDK defaults, but
        // validation excludes the broker's protected protocol fields.
        for (key,value) in &settings.parameters{fields.insert(key.clone(),value.clone());}
        if serde_json::to_vec(&body)?.len()>8*1024*1024{return Err(invalid("Custom API request exceeds 8 MiB"))}
        Ok(body)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Add{ name:String,#[serde(default)] base_url:String,#[serde(default)] api_key:String,#[serde(default)] protocol:Protocol }
fn valid_id(id:&str)->bool{id.len()==32&&id.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase())}
fn base(raw:&str)->io::Result<String>{
    if raw.len()>1024||raw.chars().any(|c|c.is_control()||c.is_whitespace())||raw.contains('\\'){
        return Err(invalid("Invalid API base URL"));
    }
    let url=Url::parse(raw).map_err(|_|invalid("Invalid API base URL"))?;
    let loopback=match url.host(){Some(Host::Ipv4(ip))=>ip.is_loopback(),Some(Host::Ipv6(ip))=>ip.is_loopback(),_=>false};
    if url.host().is_none()||!(url.scheme()=="https"||url.scheme()=="http"&&loopback)||!url.username().is_empty()||url.password().is_some()||url.query().is_some()||url.fragment().is_some(){
        return Err(invalid("Use HTTPS, or HTTP to a literal loopback IP; no credentials, query or fragment in URL"));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}
fn normalize_manual_models(models:Vec<String>)->io::Result<Vec<String>>{
    if models.len()>1000{return Err(invalid("Too many manual API models"))}
    let mut ids=BTreeSet::new();
    for model in models{
        let id=model.trim();
        if id.is_empty()||id.len()>512||model.chars().any(char::is_control){return Err(invalid("Invalid manual model ID"))}
        ids.insert(id.to_owned());
    }
    Ok(ids.into_iter().collect())
}
fn validate(p:&Profile)->io::Result<()>{
    if !valid_id(&p.id)||p.name.trim().is_empty()||p.name.len()>120||p.name.chars().any(char::is_control)
        ||p.api_key.len()>2048||p.api_key.bytes().any(|b|!(0x21..=0x7e).contains(&b))||base(&p.base_url)?!=p.base_url{
        return Err(invalid("Invalid API connection"));
    }
    if normalize_manual_models(p.manual_models.clone())?!=p.manual_models||p.protocol==Protocol::Openai&&!p.manual_models.is_empty(){
        return Err(invalid("Invalid manual API model catalog"))
    }
    if p.model_settings.len()>1000||serde_json::to_vec(&p.model_settings)?.len()>256*1024{
        return Err(invalid("API model settings exceed profile limit"))
    }
    for (model,settings) in &p.model_settings{
        if model.trim().is_empty()||model.len()>512||model.chars().any(char::is_control){return Err(invalid("Invalid configured model ID"))}
        settings.validate(p.protocol)?;
    }
    if !valid_pi_context(p.pi_context_tokens){return Err(invalid("Pi context must be between 1024 and 1048576 tokens"))}
    if (p.needs_key&&!p.api_key.is_empty())||p.protocol==Protocol::Openai&&(p.base_url!=OPENAI_BASE||p.api_key.is_empty()&&!p.needs_key){return Err(invalid("OpenAI requires its official HTTPS endpoint and an API key"))}
    Ok(())
}
#[derive(Default)]
struct Runtime{data:Data,models:BTreeMap<String,Vec<String>>,probing:BTreeSet<String>,chats:BTreeMap<String,Arc<Chat>>,assignments:BTreeMap<String,usize>}
impl Runtime{
    fn effective_models(&self,id:&str)->Option<&Vec<String>>{
        let profile=self.data.profiles.iter().find(|p|p.id==id)?;
        if profile.needs_key{return None}
        if !profile.manual_models.is_empty(){Some(&profile.manual_models)}else{self.models.get(id)}
    }
    fn assignments(&self,id:&str)->usize{self.assignments.get(id).copied().unwrap_or(0)}
    fn active(&self,id:&str)->usize{self.assignments(id)+usize::from(self.chats.get(id).is_some_and(|c|c.active()))}
}
pub(super) struct Catalog{store:ExternalApiStore,state:Mutex<Runtime>}
/// One provider slot, shared by queued Work and project Chat.
pub(super) struct Reservation{catalog:Arc<Catalog>,id:String,pub profile:Profile,pub models:Vec<String>,pub max_slots:usize}
impl Drop for Reservation{
    fn drop(&mut self){
        let mut s=self.catalog.state.lock().expect("API catalog");
        if let Some(n)=s.assignments.get_mut(&self.id){*n=n.saturating_sub(1);if *n==0{s.assignments.remove(&self.id);}}
    }
}
#[derive(Clone,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PortableApi{
    pub(super) source_id:String,
    name:String,base_url:String,protocol:Protocol,pi_context_tokens:u32,max_slots:usize,
    requires_key:bool,
    #[serde(default,skip_serializing_if="Vec::is_empty")] manual_models:Vec<String>,
    #[serde(default,skip_serializing_if="BTreeMap::is_empty")] model_settings:BTreeMap<String,ModelSettings>,
}
impl PortableApi{
    fn profile(&self,id:String)->io::Result<Profile>{
        if parse_id(&self.source_id).is_err()||!(1..=8).contains(&self.max_slots){return Err(invalid("Invalid portable API profile"))}
        let p=Profile{id,name:self.name.clone(),base_url:self.base_url.clone(),api_key:String::new(),needs_key:self.requires_key||self.protocol==Protocol::Openai,protocol:self.protocol,pi_context_tokens:self.pi_context_tokens,manual_models:self.manual_models.clone(),model_settings:self.model_settings.clone()};
        validate(&p)?;Ok(p)
    }
}
impl Catalog{
    #[cfg(test)]
    pub(super) fn export_portable(&self)->Vec<PortableApi>{self.export_portable_snapshot(false).0}
    pub(super) fn export_portable_snapshot(&self,include_keys:bool)->(Vec<PortableApi>,BTreeMap<String,String>){
        let s=self.state.lock().expect("API catalog");
        let profiles=s.data.profiles.iter().map(|p|PortableApi{source_id:p.node_id(),name:p.name.clone(),base_url:p.base_url.clone(),protocol:p.protocol,pi_context_tokens:p.pi_context_tokens,max_slots:s.data.slots(&p.id),requires_key:p.needs_key||!p.api_key.is_empty(),manual_models:p.manual_models.clone(),model_settings:p.model_settings.clone()}).collect();
        let keys=if include_keys{s.data.profiles.iter().filter(|p|!p.api_key.is_empty()).map(|p|(p.node_id(),p.api_key.clone())).collect()}else{BTreeMap::new()};
        (profiles,keys)
    }
    #[cfg(test)]
    pub(super) fn import_portable(&self,profiles:Vec<PortableApi>)->io::Result<BTreeMap<String,String>>{
        self.import_portable_with_keys(profiles,BTreeMap::new())
    }
    pub(super) fn import_portable_with_keys(&self,profiles:Vec<PortableApi>,mut keys:BTreeMap<String,String>)->io::Result<BTreeMap<String,String>>{
        if profiles.len()>MAX_PROFILES{return Err(invalid("Too many portable API connections"))}
        let mut sources=BTreeSet::new();
        let mut prepared=Vec::new();
        for p in profiles{
            if !sources.insert(p.source_id.clone()){return Err(invalid("Duplicate portable API identity"))}
            let mut random=[0u8;16];getrandom::fill(&mut random).map_err(|_|invalid("Cannot generate API identity"))?;
            let mut profile=p.profile(random.iter().map(|b|format!("{b:02x}")).collect())?;
            if let Some(key)=keys.remove(&p.source_id){
                if !p.requires_key||key.is_empty(){return Err(invalid("Invalid portable API credential"))}
                profile.api_key=key;profile.needs_key=false;validate(&profile)?;
            }
            prepared.push((p,profile));
        }
        if !keys.is_empty(){return Err(invalid("Unmatched portable API credential"))}
        let mut s=self.state.lock().expect("API catalog");
        let mut next=s.data.clone();let mut mapping=BTreeMap::new();
        for (p,profile) in prepared{
            // A duplicate is left intact, including its credentials and limits.
            if next.profiles.iter().any(|old|old.name==profile.name&&old.base_url==profile.base_url&&old.protocol==profile.protocol){continue}
            if next.profiles.len()>=MAX_PROFILES||next.profiles.iter().any(|old|old.id==profile.id){return Err(invalid("API connection limit or identity collision"))}
            mapping.insert(p.source_id,profile.node_id());
            next.max_slots.insert(profile.id.clone(),p.max_slots);next.profiles.push(profile);
        }
        if !mapping.is_empty(){self.store.write(&next)?;s.data=next;}
        Ok(mapping)
    }
    pub(super) fn set_key(&self,id:&str,key:String)->io::Result<()>{
        let id=parse_id(id)?;
        let mut s=self.state.lock().expect("API catalog");
        if s.active(id)>0||s.probing.contains(id){return Err(invalid("Stop active API requests first"))}
        let mut next=s.data.clone();
        let p=next.profiles.iter_mut().find(|p|p.id==id).ok_or_else(||invalid("Unknown API connection"))?;
        p.api_key=key;p.needs_key=false;validate(p)?;
        self.store.write(&next)?;s.data=next;s.models.remove(id);s.chats.remove(id);Ok(())
    }
    pub(super) fn reserve(self:&Arc<Self>,id:&str)->Option<Reservation>{
        let id=parse_id(id).ok()?.to_owned();
        let mut s=self.state.lock().expect("API catalog");
        let max_slots=s.data.slots(&id);
        if s.data.profiles.iter().any(|p|p.id==id&&p.needs_key)||s.active(&id)>=max_slots||s.probing.contains(&id)||super::api_stream::cooldown_seconds(&format!("api:{id}"))>0{return None}
        let profile=s.data.profiles.iter().find(|p|p.id==id)?.clone();
        let models=s.effective_models(&id)?.clone();
        if models.is_empty(){return None}
        *s.assignments.entry(id.clone()).or_default()+=1;
        Some(Reservation{catalog:self.clone(),id,profile,models,max_slots})
    }
    pub(super) fn accepts_model(&self,id:&str,model:&str)->bool{
        parse_id(id).is_ok_and(|id|self.state.lock().expect("API catalog").effective_models(id).is_some_and(|m|m.iter().any(|m|m==model)))
    }
    pub(super) fn open(path:&Path)->io::Result<Self>{
        let store=ExternalApiStore::open(path)?;
        let data=store.read::<Data>()?.unwrap_or_default();
        let mut ids=BTreeSet::new();
        if data.profiles.len()>MAX_PROFILES{return Err(invalid("Too many saved API connections"))}
        for p in &data.profiles{validate(p)?;if !ids.insert(&p.id){return Err(invalid("Duplicate API connection identity"))}}
        if data.max_slots.iter().any(|(id,n)|!ids.contains(id)||!(1..=8).contains(n)){return Err(invalid("Invalid API concurrency setting"))}
        Ok(Self{store,state:Mutex::new(Runtime{data,..Runtime::default()})})
    }
    pub(super) fn view(&self)->Value{
        let s=self.state.lock().expect("API catalog");
        json!(s.data.profiles.iter().map(|p|json!({"id":format!("api:{}",p.id),"name":p.name,"base_url":p.base_url,"protocol":p.protocol,"pi_context_tokens":p.pi_context_tokens,"has_key":!p.api_key.is_empty(),"needs_key":p.needs_key,"models":s.effective_models(&p.id),"manual_models":p.manual_models,"model_settings":p.model_settings,"model_context_tokens":s.effective_models(&p.id).into_iter().flatten().map(|model|(model,p.context_for(model))).collect::<BTreeMap<_,_>>(),"probing":s.probing.contains(&p.id),"execution_enabled":false,"assignment_active":s.assignments(&p.id)>0,"max_slots":s.data.slots(&p.id),"active_slots":s.active(&p.id),"cooldown_seconds":super::api_stream::cooldown_seconds(&p.node_id()),"free_slots":if s.probing.contains(&p.id)||super::api_stream::cooldown_seconds(&p.node_id())>0{0}else{s.data.slots(&p.id).saturating_sub(s.active(&p.id))},"chat_active":s.chats.get(&p.id).is_some_and(|c|c.active())})).collect::<Vec<_>>())
    }
    pub(super) fn add(&self,input:Add)->io::Result<()>{
        let mut random=[0u8;16];getrandom::fill(&mut random).map_err(|_|invalid("Cannot generate API connection ID"))?;
        let base_url=match input.protocol{
            Protocol::Openai=>{
                if !input.base_url.is_empty()&&base(input.base_url.trim())?!=OPENAI_BASE{return Err(invalid("OpenAI uses https://api.openai.com/v1; use compatible mode for another host"))}
                OPENAI_BASE.to_owned()
            }
            Protocol::Compatible=>base(input.base_url.trim())?,
        };
        let p=Profile{id:random.iter().map(|b|format!("{b:02x}")).collect(),name:input.name.trim().to_owned(),base_url,api_key:input.api_key,needs_key:false,protocol:input.protocol,pi_context_tokens:default_pi_context(),manual_models:Vec::new(),model_settings:BTreeMap::new()};
        validate(&p)?;
        let mut s=self.state.lock().expect("API catalog");
        if s.data.profiles.len()>=MAX_PROFILES{return Err(invalid("API connection limit reached"))}
        let mut next=s.data.clone();next.profiles.push(p);self.store.write(&next)?;s.data=next;Ok(())
    }
    pub(super) fn set_manual_models(&self,id:&str,models:Vec<String>)->io::Result<()>{
        let models=normalize_manual_models(models)?;
        let id=parse_id(id)?;let mut s=self.state.lock().expect("API catalog");
        if s.active(id)>0||s.probing.contains(id){return Err(invalid("Stop active API requests first"))}
        let mut next=s.data.clone();
        let p=next.profiles.iter_mut().find(|p|p.id==id).ok_or_else(||invalid("Unknown API connection"))?;
        if p.protocol!=Protocol::Compatible{return Err(invalid("Manual models are only supported for compatible API connections"))}
        if p.manual_models==models{return Ok(())}
        p.manual_models=models;validate(p)?;
        self.store.write(&next)?;s.data=next;s.models.remove(id);Ok(())
    }
    pub(super) fn set_model_settings(&self,id:&str,model:&str,settings:ModelSettings)->io::Result<()>{
        let id=parse_id(id)?;let mut s=self.state.lock().expect("API catalog");
        if s.active(id)>0||s.probing.contains(id){return Err(invalid("Stop active API requests first"))}
        if !s.effective_models(id).is_some_and(|models|models.iter().any(|m|m==model)){
            return Err(invalid("Select an exact configured API model"))
        }
        let mut next=s.data.clone();
        let p=next.profiles.iter_mut().find(|p|p.id==id).ok_or_else(||invalid("Unknown API connection"))?;
        settings.validate(p.protocol)?;
        if settings==ModelSettings::default(){p.model_settings.remove(model);}else{p.model_settings.insert(model.to_owned(),settings);}
        validate(p)?;
        self.store.write(&next)?;s.data=next;Ok(())
    }
    pub(super) fn set_max_slots(&self,id:&str,max_slots:usize)->io::Result<()>{
        if !(1..=8).contains(&max_slots){return Err(invalid("Concurrency must be between 1 and 8"))}
        let id=parse_id(id)?;let mut s=self.state.lock().expect("API catalog");
        if !s.data.profiles.iter().any(|p|p.id==id){return Err(invalid("Unknown API connection"))}
        if s.active(id)>0||s.probing.contains(id){return Err(invalid("Wait for active requests before changing concurrency"))}
        let mut next=s.data.clone();next.max_slots.insert(id.to_owned(),max_slots);self.store.write(&next)?;s.data=next;Ok(())
    }
    pub(super) fn set_pi_context(&self,id:&str,tokens:u32)->io::Result<()>{
        if !valid_pi_context(tokens){return Err(invalid("Pi context must be between 1024 and 1048576 tokens"))}
        let id=parse_id(id)?;let mut s=self.state.lock().expect("API catalog");
        if s.assignments(id)>0||s.probing.contains(id)||s.chats.get(id).is_some_and(|c|c.active()){
            return Err(invalid("Stop and wait for the API connection before editing Pi context"))
        }
        let mut next=s.data.clone();
        let p=next.profiles.iter_mut().find(|p|p.id==id).ok_or_else(||invalid("Unknown API connection"))?;
        p.pi_context_tokens=tokens;self.store.write(&next)?;s.data=next;Ok(())
    }
    pub(super) fn remove(&self,id:&str)->io::Result<()>{
        let id=parse_id(id)?;let mut s=self.state.lock().expect("API catalog");
        if s.active(id)>0||s.probing.contains(id){return Err(invalid("Stop and wait for the API generation before removing the connection"))}
        let mut next=s.data.clone();next.profiles.retain(|p|p.id!=id);
        if next.profiles.len()==s.data.profiles.len(){return Err(invalid("Unknown API connection"))}
        next.max_slots.remove(id);self.store.write(&next)?;s.data=next;s.models.remove(id);s.chats.remove(id);Ok(())
    }
    pub(super) fn chat_view(&self,id:&str)->io::Result<Value>{
        let id=parse_id(id)?;let s=self.state.lock().expect("API catalog");
        if !s.data.profiles.iter().any(|p|p.id==id){return Err(invalid("Unknown API connection"))}
        Ok(s.chats.get(id).map(|c|c.view()).unwrap_or_else(||json!({"model":null,"turns":[]})))
    }
    pub(super) fn contains(&self,id:&str)->bool{parse_id(id).is_ok_and(|id|self.state.lock().expect("API catalog").data.profiles.iter().any(|p|p.id==id))}
    pub(super) fn chat_start(&self,id:&str,model:String,prompt:String,request_id:String,options:super::api_stream::Options)->io::Result<Value>{
        let id=parse_id(id)?;let mut s=self.state.lock().expect("API catalog");
        let profile=s.data.profiles.iter().find(|p|p.id==id).cloned().ok_or_else(||invalid("Unknown API connection"))?;
        if !s.effective_models(id).is_some_and(|models|models.contains(&model)){return Err(invalid("Discover or configure and select a model from this API connection first"))}
        if s.assignments(id)>=s.data.slots(id)||s.probing.contains(id)||super::api_stream::cooldown_seconds(&profile.node_id())>0{return Err(invalid("API connection has no free slots or is rate limited"))}
        s.chats.entry(id.to_owned()).or_default().start(profile,model,prompt,request_id,options)
    }
    pub(super) fn chat_stop(&self,id:&str,request_id:&str)->io::Result<()>{
        let id=parse_id(id)?;let s=self.state.lock().expect("API catalog");
        s.chats.get(id).ok_or_else(||invalid("Unknown API conversation"))?.stop(request_id)
    }
    pub(super) fn chat_clear(&self,id:&str)->io::Result<()>{
        let id=parse_id(id)?;let s=self.state.lock().expect("API catalog");
        if !s.data.profiles.iter().any(|p|p.id==id){return Err(invalid("Unknown API connection"))}
        if let Some(chat)=s.chats.get(id){chat.clear()?;}Ok(())
    }
    pub(super) async fn probe(self:std::sync::Arc<Self>,id:String)->io::Result<()>{
        let id=parse_id(&id)?.to_owned();
        let profile={
            let mut s=self.state.lock().expect("API catalog");
            let p=s.data.profiles.iter().find(|p|p.id==id).cloned().ok_or_else(||invalid("Unknown API connection"))?;
            if p.needs_key{return Err(invalid("Enter the imported API connection key first"))}
            if !p.manual_models.is_empty(){return Ok(())}
            if s.active(&id)>0{return Err(invalid("API connection has active requests"))}
            if !s.probing.insert(id.clone()){return Err(invalid("API discovery already running"))}
            p
        };
        // Detached only from the HTTP request: bounded network time, always
        // clears the busy state even when the owner closes the browser.
        let this=self.clone();
        tokio::spawn(async move{
            let result=tokio::task::spawn_blocking(move||discover(&profile)).await.unwrap_or_else(|_|Err(invalid("API discovery failed")));
            let mut s=this.state.lock().expect("API catalog");
            s.probing.remove(&id);
            if !s.data.profiles.iter().any(|p|p.id==id){return Err(invalid("API connection removed"))}
            match result{Ok(models)=>{s.models.insert(id,models);Ok(())},Err(error)=>{s.models.remove(&id);Err(error)}}
        }).await.map_err(|_|invalid("API discovery failed"))?
    }
}
fn parse_id(id:&str)->io::Result<&str>{id.strip_prefix("api:").filter(|id|valid_id(id)).ok_or_else(||invalid("Invalid API connection ID"))}
pub(super) fn models(body:&[u8])->io::Result<Vec<String>>{
    let value:Value=serde_json::from_slice(body).map_err(|_|invalid("Invalid API model response"))?;
    let data=value["data"].as_array().ok_or_else(||invalid("Expected OpenAI-compatible data array"))?;
    if data.len()>1000{return Err(invalid("API returned too many models"))}
    let mut ids=BTreeSet::new();
    for row in data{
        let id=row["id"].as_str().filter(|s|!s.trim().is_empty()&&s.len()<=512&&!s.chars().any(char::is_control)).ok_or_else(||invalid("Invalid model ID in API response"))?;
        ids.insert(id.to_owned());
    }
    Ok(ids.into_iter().collect())
}
fn discover(p:&Profile)->io::Result<Vec<String>>{
    if p.needs_key{return Err(invalid("Enter the imported API connection key first"))}
    let agent=ureq::AgentBuilder::new().try_proxy_from_env(false).redirects(0)
        .timeout_connect(Duration::from_secs(8)).timeout(Duration::from_secs(20)).build();
    let mut req=agent.get(&format!("{}/models",p.base_url)).set("Accept","application/json");
    if !p.api_key.is_empty(){req=req.set("Authorization",&format!("Bearer {}",p.api_key));}
    let res=match req.call(){
        Ok(res) if res.status()==200=>res,
        Ok(res)=>return Err(io::Error::other(format!("API discovery returned HTTP {}",res.status()))),
        Err(ureq::Error::Status(code,_))=>return Err(io::Error::other(format!("API discovery returned HTTP {code}"))),
        Err(_)=>return Err(invalid("API connection failed (network, TLS or timeout)")),
    };
    let mut body=Vec::new();res.into_reader().take(MAX_BODY+1).read_to_end(&mut body).map_err(|_|invalid("Cannot read API model response"))?;
    if body.len() as u64>MAX_BODY{return Err(invalid("API model response too large"))}
    models(&body)
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn encrypted_api_payload_restores_key_only_on_new_matching_profile(){
        let a=tempfile::tempdir().unwrap();let b=tempfile::tempdir().unwrap();
        let source=Catalog::open(a.path()).unwrap();let dest=Catalog::open(b.path()).unwrap();
        source.add(Add{name:"OpenAI".into(),base_url:String::new(),api_key:"original-key".into(),protocol:Protocol::Openai}).unwrap();
        let (profiles,keys)=source.export_portable_snapshot(true);
        assert_eq!(keys.len(),1);assert!(!serde_json::to_string(&profiles).unwrap().contains("original-key"));
        let id=dest.import_portable_with_keys(profiles.clone(),keys.clone()).unwrap().into_values().next().unwrap();
        assert_eq!(dest.view()[0]["has_key"],true);
        assert_eq!(dest.view()[0]["needs_key"],false);
        dest.set_key(&id,"replacement-key".into()).unwrap();
        assert!(dest.import_portable_with_keys(profiles,keys).unwrap().is_empty());
        assert_eq!(dest.export_portable_snapshot(true).1[&id],"replacement-key");
    }
    #[test]fn portable_api_requires_fresh_key_and_keeps_limits(){
        let a=tempfile::tempdir().unwrap();let b=tempfile::tempdir().unwrap();
        let source=Catalog::open(a.path()).unwrap();let dest=Catalog::open(b.path()).unwrap();
        source.add(Add{name:"OpenAI".into(),base_url:String::new(),api_key:"secret-test".into(),protocol:Protocol::Openai}).unwrap();
        let id=source.view()[0]["id"].as_str().unwrap().to_owned();
        source.set_pi_context(&id,32768).unwrap();source.set_max_slots(&id,3).unwrap();
        let wire=serde_json::to_string(&source.export_portable()).unwrap();
        assert!(!wire.contains("secret-test"));
        let mapping=dest.import_portable(serde_json::from_str(&wire).unwrap()).unwrap();
        let new_id=&mapping[&id];assert_ne!(new_id,&id);
        assert_eq!(dest.view()[0]["needs_key"],true);assert_eq!(dest.view()[0]["max_slots"],3);assert_eq!(dest.view()[0]["pi_context_tokens"],32768);
        assert!(dest.set_key(new_id,String::new()).is_err());
        dest.set_key(new_id,"new-key".into()).unwrap();
        assert_eq!(dest.view()[0]["needs_key"],false);
        assert!(dest.import_portable(serde_json::from_str(&wire).unwrap()).unwrap().is_empty());
        drop(dest);assert_eq!(Catalog::open(b.path()).unwrap().view()[0]["has_key"],true);
    }
    #[tokio::test]
    async fn manual_catalog_needs_no_discovery_and_survives_restart_and_transfer(){
        let a=tempfile::tempdir().unwrap();let b=tempfile::tempdir().unwrap();
        let c=Arc::new(Catalog::open(a.path()).unwrap());
        c.add(Add{name:"Router".into(),base_url:"https://example.com/v1".into(),api_key:"test-key".into(),protocol:Protocol::Compatible}).unwrap();
        let id=c.view()[0]["id"].as_str().unwrap().to_owned();
        assert!(!c.accepts_model(&id,"vendor/model"));
        c.set_manual_models(&id,vec![" vendor/model ".into(),"vendor/model".into(),"other".into()]).unwrap();
        assert_eq!(c.view()[0]["models"],json!(["other","vendor/model"]));
        assert!(c.accepts_model(&id,"vendor/model"));assert!(!c.accepts_model(&id,"invented"));
        c.clone().probe(id.clone()).await.unwrap(); // no network in manual mode
        let reserved=c.reserve(&id).unwrap();
        assert!(reserved.models.contains(&"vendor/model".into()));
        assert!(c.set_manual_models(&id,vec![]).is_err());drop(reserved);
        assert!(c.set_manual_models(&id,vec!["bad\nmodel".into()]).is_err());
        let d=Catalog::open(b.path()).unwrap();
        let mapping=d.import_portable(c.export_portable()).unwrap();
        let imported=&mapping[&id];
        assert!(!d.accepts_model(imported,"vendor/model"));
        assert_eq!(d.view()[0]["manual_models"],json!(["other","vendor/model"]));
        d.set_key(imported,"new-key".into()).unwrap();
        assert!(d.accepts_model(imported,"vendor/model"));
        drop(c);
        let c=Catalog::open(a.path()).unwrap();assert!(c.accepts_model(&id,"vendor/model"));
        c.set_manual_models(&id,vec![]).unwrap();assert!(!c.accepts_model(&id,"vendor/model"));
        assert!(c.view()[0]["models"].is_null());
    }
    #[test]fn request_settings_use_exact_model_and_protect_broker_fields(){
        let mut p:Profile=serde_json::from_value(json!({"id":"a".repeat(32),"name":"Router","base_url":"https://example.com/v1","api_key":"secret"})).unwrap();
        let settings:ModelSettings=serde_json::from_value(json!({"context_tokens":32768,"selector":{"field":"deployment","value":"fast"},"parameters":{"temperature":0.2,"thinking":false,"nested":{"mode":"low"}}})).unwrap();
        settings.validate(Protocol::Compatible).unwrap();
        p.model_settings.insert("local-fast".into(),settings);
        let body=json!({"model":"local-fast","stream":true,"messages":[{"role":"user","content":"question"}],"tools":[{"type":"function"}],"temperature":0.7});
        let out=p.apply_request_settings("local-fast",body.clone()).unwrap();
        assert!(out.get("model").is_none());assert_eq!(out["deployment"],"fast");
        assert_eq!(out["temperature"],0.2);assert_eq!(out["thinking"],false);assert_eq!(out["nested"]["mode"],"low");
        for key in ["stream","messages","tools"]{assert_eq!(out[key],body[key]);}
        assert_eq!(p.context_for("local-fast"),32768);assert_eq!(p.context_for("other"),8192);
        let other=json!({"model":"other","stream":true});assert_eq!(p.apply_request_settings("other",other.clone()).unwrap(),other);
        assert!(p.apply_request_settings("local-fast",other).is_err());
        for key in ["model","messages","input","stream","tools","tool_choice","store","n","api_key","headers","extra_body"]{
            let mut s=ModelSettings::default();s.parameters.insert(key.into(),json!(false));assert!(s.validate(Protocol::Compatible).is_err());
        }
        let omit:ModelSettings=serde_json::from_value(json!({"selector":{"field":"","value":null}})).unwrap();
        p.model_settings.insert("local-fast".into(),omit);
        assert!(p.apply_request_settings("local-fast",body).unwrap().get("model").is_none());
    }
    #[test]fn model_settings_persist_and_transfer_with_owner_config(){
        let a=tempfile::tempdir().unwrap();let b=tempfile::tempdir().unwrap();
        let c=Catalog::open(a.path()).unwrap();
        c.add(Add{name:"Router".into(),base_url:"https://example.com/v1".into(),api_key:"test-key".into(),protocol:Protocol::Compatible}).unwrap();
        let id=c.view()[0]["id"].as_str().unwrap().to_owned();
        c.set_manual_models(&id,vec!["alias".into()]).unwrap();
        let settings:ModelSettings=serde_json::from_value(json!({"context_tokens":65536,"selector":{"field":"model","value":"real-id"},"parameters":{"temperature":0.3}})).unwrap();
        assert!(c.set_model_settings(&id,"unknown",settings.clone()).is_err());
        c.set_model_settings(&id,"alias",settings.clone()).unwrap();
        drop(c);
        let c=Catalog::open(a.path()).unwrap();
        assert_eq!(c.view()[0]["model_context_tokens"]["alias"],65536);
        let d=Catalog::open(b.path()).unwrap();
        let mapping=d.import_portable(c.export_portable()).unwrap();
        let imported=&mapping[&id];
        assert!(!d.accepts_model(imported,"alias"));d.set_key(imported,"new-key".into()).unwrap();
        assert_eq!(d.view()[0]["model_settings"]["alias"],serde_json::to_value(settings).unwrap());
        d.set_model_settings(imported,"alias",ModelSettings::default()).unwrap();
        assert_eq!(d.view()[0]["model_context_tokens"]["alias"],8192);
    }
    #[test]fn hub_api_url_and_model_validation(){
        assert_eq!(base("https://example.com/v1/").unwrap(),"https://example.com/v1");
        assert!(base("http://127.0.0.1:8080/v1").is_ok());
        for raw in ["http://example.com/v1","http://localhost/v1","https://user:pass@example.com","https://example.com/v1?token=abc","file:///tmp/test","https://example.com/#fragment"]{assert!(base(raw).is_err(),"{raw}");}
        assert_eq!(models(br#"{"data":[{"id":"b"},{"id":"a"},{"id":"a"}]}"#).unwrap(),vec!["a","b"]);
        assert!(models(br#"{"data":[{"id":""}]}"#).is_err());
    }
    #[test]fn hub_api_discovery_uses_saved_base_and_never_redirects(){
        use std::{io::{BufRead,BufReader,Write},net::TcpListener,thread};
        for redirect in [false,true]{
            let listener=TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint=listener.local_addr().unwrap();
            let destination=TcpListener::bind("127.0.0.1:0").unwrap();
            destination.set_nonblocking(true).unwrap();
            let dest=destination.local_addr().unwrap();
            let server=thread::spawn(move||{
                let (mut socket,_)=listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader=BufReader::new(&socket);let mut line=String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("GET /api/models HTTP/1.1"));
                let mut authorized=false;
                loop{line.clear();if reader.read_line(&mut line).unwrap()==0||line.trim().is_empty(){break}if line.trim().eq_ignore_ascii_case("Authorization: Bearer test-secret"){authorized=true;}}
                assert!(authorized);
                drop(reader);
                if redirect{
                    write!(socket,"HTTP/1.1 302 Found\r\nLocation: http://{dest}/other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                }else{
                    let body=r#"{"data":[{"id":"model-a"}]}"#;
                    write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                }
            });
            let p=Profile{id:"a".repeat(32),name:"Test".into(),base_url:format!("http://{endpoint}/api"),api_key:"test-secret".into(),needs_key:false,protocol:Protocol::Compatible,pi_context_tokens:8192,manual_models:Vec::new(),model_settings:BTreeMap::new()};
            let result=discover(&p);
            server.join().unwrap();
            if redirect{assert!(result.is_err());assert!(destination.accept().is_err());}
            else{assert_eq!(result.unwrap(),vec!["model-a"]);}
        }
    }
    #[tokio::test]
    async fn hub_api_chat_streams_confirmed_history_without_duplicate_submission(){
        use std::{io::{BufRead,BufReader,Write},net::TcpListener,thread};
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint=listener.local_addr().unwrap();
        let server=thread::spawn(move||{
            for i in 0..2{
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
                assert!(body.get("model").is_none());assert_eq!(body["deployment"],"remote-model-a");assert_eq!(body["temperature"],0.2);assert_eq!(body["stream"],true);assert!(body.get("tools").is_none());
                assert_eq!(body["messages"].as_array().unwrap().len(),if i==0{1}else{3});
                if i==1{assert_eq!(body["messages"][1]["content"],"answer");}
                let wire="data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"answer\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{wire}",wire.len()).unwrap();
            }
        });
        let dir=tempfile::tempdir().unwrap();
        let c=Catalog::open(&dir.path().canonicalize().unwrap()).unwrap();
        c.add(Add{name:"Test".into(),base_url:format!("http://{endpoint}/api"),api_key:"test-secret".into(),protocol:Protocol::Compatible}).unwrap();
        let id=c.view()[0]["id"].as_str().unwrap().to_owned();
        c.set_manual_models(&id,vec!["model-a".into()]).unwrap();
        c.set_model_settings(&id,"model-a",serde_json::from_value(json!({"selector":{"field":"deployment","value":"remote-model-a"},"parameters":{"temperature":0.2}})).unwrap()).unwrap();
        for i in 0..2{
            let request_id=format!("request-{i}");
            c.chat_start(&id,"model-a".into(),"question".into(),request_id.clone(),Default::default()).unwrap();
            c.chat_start(&id,"model-a".into(),"question".into(),request_id.clone(),Default::default()).unwrap();
            tokio::time::timeout(Duration::from_secs(8),async{
                loop{
                    let view=c.chat_view(&id).unwrap();
                    let t=&view["turns"][i];
                    if t["status"]!="running"{assert_eq!(t["status"],"completed","{t}");assert_eq!(t["output"]["text"],"answer");break}
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
        }
        assert_eq!(c.chat_view(&id).unwrap()["turns"].as_array().unwrap().len(),2);
        server.join().unwrap();c.chat_clear(&id).unwrap();assert_eq!(c.chat_view(&id).unwrap()["turns"],json!([]));
    }
    #[test]fn hub_api_native_profile_pins_origin_and_legacy_profiles_remain_compatible(){
        let legacy:Profile=serde_json::from_value(json!({"id":"a".repeat(32),"name":"Legacy","base_url":"https://example.com/v1","api_key":"old"})).unwrap();
        assert_eq!(legacy.protocol,Protocol::Compatible);
        let dir=tempfile::tempdir().unwrap();
        let c=Catalog::open(&dir.path().canonicalize().unwrap()).unwrap();
        assert!(c.add(Add{name:"Unsafe".into(),base_url:"https://example.com/v1".into(),api_key:"test".into(),protocol:Protocol::Openai}).is_err());
        assert!(c.add(Add{name:"No key".into(),base_url:String::new(),api_key:String::new(),protocol:Protocol::Openai}).is_err());
        c.add(Add{name:"OpenAI".into(),base_url:String::new(),api_key:"test-secret".into(),protocol:Protocol::Openai}).unwrap();
        assert_eq!(c.view()[0]["base_url"],OPENAI_BASE);
        assert_eq!(c.view()[0]["protocol"],"openai");
        assert!(!c.view().to_string().contains("test-secret"));
    }
    #[test]fn hub_api_secret_store_and_redaction(){
        let d=tempfile::tempdir().unwrap();
        let dir=d.path().canonicalize().unwrap();
        let c=Catalog::open(&dir).unwrap();
        c.add(Add{name:"Test".into(),base_url:"https://example.com/v1".into(),api_key:"test-secret-value".into(),protocol:Protocol::Compatible}).unwrap();
        let view=c.view();let id=view[0]["id"].as_str().unwrap().to_owned();
        assert_eq!(view[0]["has_key"],true);assert!(!view.to_string().contains("test-secret-value"));drop(c);
        let c=Catalog::open(&dir).unwrap();assert_eq!(c.view()[0]["id"],id);c.remove(&id).unwrap();assert_eq!(c.view(),json!([]));
    }
}

#[cfg(test)]
mod concurrency_tests{
    use super::*;
    #[test]fn slots_are_bounded_and_persisted(){
        let dir=tempfile::tempdir().unwrap();
        let base=dir.path().canonicalize().unwrap();
        let catalog=Arc::new(Catalog::open(&base).unwrap());
        catalog.add(Add{name:"Test".into(),base_url:"https://example.com/v1".into(),api_key:"".into(),protocol:Protocol::Compatible}).unwrap();
        let id=catalog.view()[0]["id"].as_str().unwrap().to_owned();
        let raw=parse_id(&id).unwrap().to_owned();
        catalog.state.lock().unwrap().models.insert(raw.clone(),vec!["test".into()]);
        let first=catalog.reserve(&id).unwrap();assert!(catalog.reserve(&id).is_none());
        assert!(catalog.set_max_slots(&id,3).is_err());drop(first);
        catalog.set_max_slots(&id,3).unwrap();
        let a=catalog.reserve(&id).unwrap();let b=catalog.reserve(&id).unwrap();let c=catalog.reserve(&id).unwrap();
        assert_eq!(catalog.view()[0]["active_slots"],3);assert!(catalog.reserve(&id).is_none());
        drop(b);assert_eq!(catalog.view()[0]["free_slots"],1);
        drop(a);drop(c);drop(catalog);
        assert_eq!(Catalog::open(&base).unwrap().view()[0]["max_slots"],3);
    }
}
