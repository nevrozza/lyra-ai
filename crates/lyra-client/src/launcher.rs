//! One-shot, in-memory owner requests for the native desktop parent.
//! The parent polls over its existing private stdin/stdout pipes and
//! confirms locally. No executable, arguments, or paths are accepted from the browser.
//! Folder selection returns only a local user's native dialog result.
use serde::Deserialize;
use serde_json::{Value,json};
use std::{io,sync::Mutex,time::{Duration,Instant}};

#[derive(Clone,Copy,Deserialize)]
#[serde(rename_all="snake_case")]
pub(super) enum Action{Update,Restart,Logs,Quit,PickFolder,PickFiles}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request{pub(super) action:Action}
impl Action{
    fn frame(self)->&'static str{match self{
        Self::Update=>"LYRA_MENU_UPDATE",Self::Restart=>"LYRA_MENU_RESTART",
        Self::Logs=>"LYRA_MENU_LOGS",Self::Quit=>"LYRA_MENU_QUIT",Self::PickFolder=>"LYRA_MENU_PICK_FOLDER",Self::PickFiles=>"LYRA_MENU_PICK_FILES",
    }}
}
#[derive(Default)]
struct State{pending:Option<(Action,String,Instant)>,in_flight:bool,delivered:Option<String>,picking:bool,picking_files:bool,folder:Option<(String,Option<String>)>,files:Option<(String,Vec<String>)>}
pub(super) struct Mailbox{available:bool,state:Mutex<State>}
impl Mailbox{
    pub(super) fn new(available:bool)->Self{Self{available,state:Mutex::new(State::default())}}
    fn expire(state:&mut State){
        if state.pending.as_ref().is_some_and(|(_,_,deadline)|Instant::now()>=*deadline){state.pending=None;}
    }
    pub(super) fn submit(&self,action:Action)->io::Result<Value>{
        if !self.available{return Err(io::Error::other("Native desktop launcher is unavailable"))}
        let mut state=self.state.lock().map_err(|_|io::Error::other("Launcher unavailable"))?;
        Self::expire(&mut state);
        if state.pending.is_some()||state.in_flight{return Err(io::Error::other("A launcher request is already pending"))}
        let id=lyra_protocol::client_pairing::Token::generate()?.expose();
        state.pending=Some((action,id.clone(),Instant::now()+Duration::from_secs(30)));
        if matches!(action,Action::PickFolder){state.folder=None;}
        if matches!(action,Action::PickFiles){state.files=None;}
        Ok(json!({"id":id}))
    }
    pub(super) fn take(&self)->String{
        let Ok(mut state)=self.state.lock() else{return "LYRA_MENU_NONE".into()};
        Self::expire(&mut state);
        // The parent polls again only after completing its previous local
        // dialog/action. Until that poll the delivered request is exclusive.
        state.in_flight=false;
        state.picking=false;state.picking_files=false;
        if let Some((action,id,_))=state.pending.take(){state.delivered=Some(id);state.in_flight=true;state.picking=matches!(action,Action::PickFolder);state.picking_files=matches!(action,Action::PickFiles);action.frame().into()}
        else{"LYRA_MENU_NONE".into()}
    }
    // Only the native parent's private pipe can submit this result. A path
    // is a draft, not a grant; the ordinary project add endpoint validates it.
    pub(super) fn folder_result(&self,hex:&str)->io::Result<()>{
        let mut state=self.state.lock().map_err(|_|io::Error::other("Launcher unavailable"))?;
        if !state.in_flight||!state.picking{return Err(io::Error::other("No folder picker in flight"))}
        let path=if hex.is_empty(){None}else{
            if hex.len()>65536||hex.len()%2!=0||!hex.bytes().all(|b|b.is_ascii_hexdigit()){
                return Err(io::Error::other("Invalid folder result"));
            }
            let bytes=(0..hex.len()).step_by(2).map(|i|u8::from_str_radix(&hex[i..i+2],16))
                .collect::<Result<Vec<_>,_>>().map_err(io::Error::other)?;
            let path=String::from_utf8(bytes).map_err(io::Error::other)?;
            if path.contains('\0')||!std::path::Path::new(&path).is_absolute(){
                return Err(io::Error::other("Invalid folder path"));
            }
            Some(path)
        };
        let id=state.delivered.clone().ok_or_else(||io::Error::other("Missing folder request"))?;
        state.folder=Some((id,path));state.picking=false;state.in_flight=false;
        Ok(())
    }
    pub(super) fn files_result(&self,hex:&str)->io::Result<()>{
        let mut state=self.state.lock().map_err(|_|io::Error::other("Launcher unavailable"))?;
        if !state.in_flight||!state.picking_files{return Err(io::Error::other("No file picker in flight"))}
        if hex.len()>524288||hex.len()%2!=0||!hex.bytes().all(|b|b.is_ascii_hexdigit()){return Err(io::Error::other("Invalid file result"))}
        let bytes=(0..hex.len()).step_by(2).map(|i|u8::from_str_radix(&hex[i..i+2],16)).collect::<Result<Vec<_>,_>>().map_err(io::Error::other)?;
        let decoded=String::from_utf8(bytes).map_err(io::Error::other)?;
        let paths=if decoded.is_empty(){vec![]}else{decoded.split('\0').map(str::to_owned).collect::<Vec<_>>()};
        if paths.len()>4096||paths.iter().any(|p|p.len()>32768||!std::path::Path::new(p).is_absolute()){
            return Err(io::Error::other("Invalid selected file paths"))
        }
        let id=state.delivered.clone().ok_or_else(||io::Error::other("Missing file request"))?;
        state.files=Some((id,paths));state.picking_files=false;state.in_flight=false;
        Ok(())
    }
    pub(super) fn view(&self)->Value{
        let Ok(mut state)=self.state.lock() else{return json!({"available":false,"pending":false})};
        Self::expire(&mut state);
        json!({"available":self.available,"pending":state.pending.is_some()||state.in_flight,"delivered":state.delivered,"folder":state.folder.as_ref().map(|(id,path)|json!({"id":id,"path":path})),"files":state.files.as_ref().map(|(id,paths)|json!({"id":id,"paths":paths}))})
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn picker_result_is_correlated_and_one_shot(){
        let m=Mailbox::new(true);
        assert!(m.folder_result("").is_err());
        let id=m.submit(Action::PickFolder).unwrap();
        assert_eq!(m.take(),"LYRA_MENU_PICK_FOLDER");
        assert!(m.submit(Action::Quit).is_err());
        assert!(m.folder_result("zz").is_err());
        let path=if cfg!(windows){"C:\\example"}else{"/example"};
        let hex=path.bytes().map(|b|format!("{b:02x}")).collect::<String>();
        m.folder_result(&hex).unwrap();
        assert_eq!(m.view()["folder"],json!({"id":id["id"],"path":path}));
        assert!(m.folder_result("").is_err());
        m.submit(Action::PickFolder).unwrap();m.take();m.folder_result("").unwrap();
        assert!(m.view()["folder"]["path"].is_null());
    }
    #[test]fn native_file_picker_is_separate_and_correlated(){
        let m=Mailbox::new(true);let id=m.submit(Action::PickFiles).unwrap();
        assert_eq!(m.take(),"LYRA_MENU_PICK_FILES");
        assert!(m.folder_result("").is_err());
        let paths=if cfg!(windows){vec!["C:\\a.png","C:\\b.jpg"]}else{vec!["/a.png","/b.jpg"]};
        let hex=paths.join("\0").bytes().map(|b|format!("{b:02x}")).collect::<String>();
        m.files_result(&hex).unwrap();
        assert_eq!(m.view()["files"],json!({"id":id["id"],"paths":paths}));
        assert!(m.files_result("").is_err());
    }
    #[test]fn launcher_is_desktop_only_one_shot_and_expiring(){
        assert!(Mailbox::new(false).submit(Action::Quit).is_err());
        let m=Mailbox::new(true);
        let id=m.submit(Action::Restart).unwrap();
        assert!(m.submit(Action::Update).is_err());
        assert_eq!(m.take(),"LYRA_MENU_RESTART");
        assert_eq!(m.view()["delivered"],id["id"]);
        assert_eq!(m.view()["pending"],true);
        assert!(m.submit(Action::Logs).is_err());
        assert_eq!(m.take(),"LYRA_MENU_NONE");
        assert_eq!(m.view()["pending"],false);
        m.submit(Action::Logs).unwrap();
        m.state.lock().unwrap().pending.as_mut().unwrap().2=Instant::now();
        assert_eq!(m.take(),"LYRA_MENU_NONE");
        assert_eq!(m.view()["pending"],false);
        assert!(serde_json::from_value::<Request>(json!({"action":"quit","path":"/tmp"})).is_err());
        assert!(serde_json::from_value::<Request>(json!({"action":"shell"})).is_err());
        assert!(matches!(serde_json::from_value::<Request>(json!({"action":"quit"})).unwrap().action,Action::Quit));
    }
}
