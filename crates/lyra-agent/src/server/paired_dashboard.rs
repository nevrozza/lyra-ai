//! Connection readiness for the owner dashboard. Project UI and history
//! belong to Client; there is no remote App behind this endpoint.
use std::{io,sync::Mutex};
use axum::{extract::Request,http::StatusCode,response::{IntoResponse,Response}};

struct View { epoch:String, device:String }
pub(super) struct Dashboard { active:Mutex<Option<View>> }
pub(super) struct Epoch<'a> { dashboard:&'a Dashboard, epoch:String }
impl Drop for Epoch<'_>{
    fn drop(&mut self){
        let mut active=self.dashboard.active.lock().expect("client dashboard");
        if active.as_ref().is_some_and(|v|v.epoch==self.epoch){*active=None;}
    }
}
impl Dashboard{
    pub(super) fn new()->Self{Self{active:Mutex::new(None)}}
    pub(super) fn install_epoch(&self,device:&str)->io::Result<Epoch<'_>>{
        let mut active=self.active.lock().expect("client dashboard");
        if active.is_some(){return Err(io::Error::other("Previous client epoch has not drained"))}
        let epoch=lyra_protocol::client_pairing::Token::generate()?.expose();
        *active=Some(View{epoch:epoch.clone(),device:device.to_owned()});
        Ok(Epoch{dashboard:self,epoch})
    }
    pub(super) fn epoch_for(&self,device:&str)->Option<String>{
        self.active.lock().expect("client dashboard").as_ref().filter(|v|v.device==device).map(|v|v.epoch.clone())
    }
    pub(super) async fn request(&self,_request:Request)->Response{
        (StatusCode::GONE,"Project dashboard belongs to Lyra Client").into_response()
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn readiness_belongs_to_live_epoch(){
        let dashboard=Dashboard::new();
        let epoch=dashboard.install_epoch("client-a").unwrap();
        assert!(dashboard.epoch_for("client-a").is_some());
        assert!(dashboard.epoch_for("client-b").is_none());
        assert!(dashboard.install_epoch("client-b").is_err());
        drop(epoch);
        assert!(dashboard.epoch_for("client-a").is_none());
    }
}
