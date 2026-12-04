//! Owner-local read-only mirrors, independently keyed by authenticated client.
use std::{collections::BTreeMap,io,sync::Mutex};

struct View { epoch:String, handle:Option<lyra_protocol::client_link::Handle> }
pub(super) struct Dashboard { active:Mutex<BTreeMap<String,View>> }
pub(super) struct Epoch<'a> { dashboard:&'a Dashboard, device:String, epoch:String }
impl Drop for Epoch<'_>{
    fn drop(&mut self){
        let mut active=self.dashboard.active.lock().expect("client dashboard");
        if active.get(&self.device).is_some_and(|v|v.epoch==self.epoch){active.remove(&self.device);}
    }
}
impl Dashboard{
    pub(super) fn new()->Self{Self{active:Mutex::new(BTreeMap::new())}}
    pub(super) fn install_epoch(&self,device:&str)->io::Result<Epoch<'_>>{
        let mut active=self.active.lock().expect("client dashboard");
        if active.contains_key(device){return Err(io::Error::other("Previous client epoch has not drained"))}
        let epoch=lyra_protocol::client_pairing::Token::generate()?.expose();
        active.insert(device.to_owned(),View{epoch:epoch.clone(),handle:None});
        Ok(Epoch{dashboard:self,device:device.to_owned(),epoch})
    }
    pub(super) fn attach(&self,device:&str,handle:lyra_protocol::client_link::Handle){
        if let Some(view)=self.active.lock().expect("client dashboard").get_mut(device){view.handle=Some(handle);}
    }
    pub(super) fn mirror(&self,device:&str)->Option<serde_json::Value>{
        let active=self.active.lock().expect("client dashboard");
        let view=active.get(device)?;
        let handle=view.handle.as_ref()?;
        if *handle.closed().borrow(){return None}
        let snapshot=handle.client_mirror()?;
        Some(serde_json::json!({"epoch":view.epoch,"device":device,"snapshot":snapshot}))
    }
    pub(super) fn epoch_for(&self,device:&str)->Option<String>{
        self.active.lock().expect("client dashboard").get(device).map(|v|v.epoch.clone())
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn readiness_belongs_to_each_live_epoch(){
        let dashboard=Dashboard::new();
        let a=dashboard.install_epoch("client-a").unwrap();
        let b=dashboard.install_epoch("client-b").unwrap();
        assert_ne!(dashboard.epoch_for("client-a"),dashboard.epoch_for("client-b"));
        assert!(dashboard.install_epoch("client-a").is_err());
        drop(a);
        assert!(dashboard.epoch_for("client-a").is_none());
        assert!(dashboard.epoch_for("client-b").is_some());
        drop(b);
        assert!(dashboard.epoch_for("client-b").is_none());
    }
}
