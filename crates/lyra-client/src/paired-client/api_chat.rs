//! Owner-entered chat only, independent of projects and Compute.
use std::{io,sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}}};
use serde::Serialize;
use serde_json::{Value,json};
use super::{api_catalog::{Profile,Protocol},api_stream::{self,Output,Options,MAX_OUTPUT,MAX_ITEMS}};

const MAX_TURNS:usize=24;
const MAX_PROMPT:usize=32*1024;
const MAX_HISTORY:usize=2*1024*1024;
fn invalid(s:&str)->io::Error{io::Error::other(s)}
#[derive(Serialize)]
struct Turn{
    request_id:String,prompt:String,options:Options,status:&'static str,output:Output,error:Option<String>,
}
#[derive(Default)]
struct State{model:Option<String>,turns:Vec<Turn>,stop:Option<Arc<AtomicBool>>}
#[derive(Default)]
pub(super) struct Chat{state:Mutex<State>}
impl State{
    fn view(&self)->Value{
        let mut v=json!({"model":self.model,"turns":self.turns});
        if self.stop.as_ref().is_some_and(|s|s.load(Ordering::Acquire)){
            if let Some(last)=v["turns"].as_array_mut().and_then(|a|a.last_mut()){last["status"]=json!("stopping");}
        }
        v
    }
}
impl Chat{
    pub(super) fn view(&self)->Value{self.state.lock().expect("API chat").view()}
    pub(super) fn active(&self)->bool{self.state.lock().expect("API chat").stop.is_some()}
    pub(super) fn clear(&self)->io::Result<()>{
        let mut state=self.state.lock().expect("API chat");
        if state.stop.is_some(){return Err(invalid("Stop and wait for the current generation before clearing"))}
        *state=State::default();Ok(())
    }
    pub(super) fn stop(&self,id:&str)->io::Result<()>{
        let state=self.state.lock().expect("API chat");
        if state.turns.last().is_none_or(|t|t.request_id!=id){return Err(invalid("Generation identity changed"))}
        if let Some(stop)=&state.stop{stop.store(true,Ordering::Release);}
        Ok(())
    }
    pub(super) fn start(self:&Arc<Self>,profile:Profile,model:String,prompt:String,id:String,options:Options)->io::Result<Value>{
        if prompt.trim().is_empty()||prompt.len()>MAX_PROMPT||id.is_empty()||id.len()>80||!id.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'-'){
            return Err(invalid("Invalid API chat message or request ID"))
        }
        if profile.protocol==Protocol::Compatible&&options!=Options::default(){return Err(invalid("Reasoning options require a native OpenAI connection"))}
        let mut state=self.state.lock().expect("API chat");
        if let Some(turn)=state.turns.iter().find(|t|t.request_id==id){
            if state.model.as_deref()!=Some(model.as_str())||turn.prompt!=prompt||turn.options!=options{return Err(invalid("Request ID already belongs to a different message"))}
            return Ok(state.view())
        }
        if state.stop.is_some(){return Err(invalid("This API connection already has a running generation"))}
        if state.model.as_ref().is_some_and(|m|m!=&model){return Err(invalid("Clear this conversation before changing models"))}
        let used=state.turns.iter().map(|t|t.prompt.len()+t.output.text.len()+t.output.reasoning.len()+serde_json::to_vec(&t.output.items).map_or(MAX_ITEMS,|v|v.len())).sum::<usize>();
        if state.turns.len()>=MAX_TURNS||used+prompt.len()+2*MAX_OUTPUT+(if profile.protocol==Protocol::Openai{MAX_ITEMS}else{0})>MAX_HISTORY{return Err(invalid("Conversation limit reached; clear the conversation to continue"))}
        let mut messages=Vec::new();
        // Failed, stopped and truncated turns remain visible but are never
        // silently replayed or included as confirmed assistant history.
        for t in &state.turns{
            if t.status=="completed"{
                messages.push(json!({"role":"user","content":t.prompt}));
                if profile.protocol==Protocol::Openai{messages.extend(t.output.items.iter().cloned());}
                else{messages.push(json!({"role":"assistant","content":t.output.text}));}
            }
        }
        messages.push(json!({"role":"user","content":prompt}));
        let stop=Arc::new(AtomicBool::new(false));
        state.model=Some(model.clone());
        state.turns.push(Turn{request_id:id.clone(),prompt,options,status:"running",output:Output::default(),error:None});
        state.stop=Some(stop.clone());
        let this=self.clone();
        let initial=state.view();
        drop(state);
        tokio::spawn(async move{
            let worker=this.clone();let flag=stop.clone();let key=id.clone();
            let result=tokio::task::spawn_blocking(move||{
                api_stream::generate(&profile,&model,&messages,options,&flag,|output|{
                    let mut state=worker.state.lock().expect("API chat");
                    if let Some(t)=state.turns.last_mut().filter(|t|t.request_id==key){
                        t.output=output.clone();
                    }
                })
            }).await.unwrap_or_else(|_|Err(invalid("API generation worker failed")));
            let mut state=this.state.lock().expect("API chat");
            let cancelled=stop.load(Ordering::Acquire);
            if let Some(t)=state.turns.last_mut().filter(|t|t.request_id==id){
                match result{
                    Ok(output)=>{
                        let complete=output.finish_reason.as_deref()==Some("stop");
                        t.output=output;
                        t.status=if cancelled{"cancelled"}else if complete{"completed"}else{"incomplete"};
                    }
                    Err(error)=>{
                        t.status=if cancelled{"cancelled"}else{"failed"};
                        if !cancelled{t.error=Some(error.to_string());}
                    }
                }
            }
            state.stop=None;
        });
        Ok(initial)
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn hub_api_chat_clear_and_stop_guard(){
        let c=Chat::default();
        assert_eq!(c.view()["turns"],json!([]));
        assert!(c.stop("missing").is_err());
        {
            let mut s=c.state.lock().unwrap();
            s.model=Some("test".into());
            s.turns.push(Turn{request_id:"one".into(),prompt:"test".into(),options:Options::default(),status:"running",output:Output::default(),error:None});
            s.stop=Some(Arc::new(AtomicBool::new(false)));
        }
        assert!(c.clear().is_err());assert!(c.stop("other").is_err());
        c.stop("one").unwrap();assert_eq!(c.view()["turns"][0]["status"],"stopping");assert!(c.active());
    }
}
