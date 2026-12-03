//! Native Open WebUI session API. No browser cookie access, password capture,
//! Tether relay, or execution authority. The browser performs normal SSO.
use std::{io::{self,Read,Write},net::{TcpListener,TcpStream},path::Path,sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}},time::{Duration,Instant,SystemTime,UNIX_EPOCH}};
use base64::{Engine as _,engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Sha256,Digest};
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use url::Url;
use lyra_protocol::client_store::WebuiSessionStore;

const AUTH:&str="/api/v1/auths/sessions";
const MAX_RESPONSE:u64=1024*1024;
fn invalid(s:&str)->io::Error{io::Error::other(s)}
fn now()->u64{SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()}
fn random<const N:usize>()->io::Result<[u8;N]>{let mut b=[0;N];getrandom::fill(&mut b).map_err(|_|invalid("Secure randomness unavailable"))?;Ok(b)}
fn secret()->io::Result<String>{Ok(URL_SAFE_NO_PAD.encode(random::<32>()?))}
fn challenge(verifier:&str)->String{URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))}
fn uuid()->io::Result<String>{
    let mut b=random::<16>()?;b[6]=(b[6]&15)|64;b[8]=(b[8]&63)|128;
    let s=b.iter().map(|b|format!("{b:02x}")).collect::<String>();
    Ok(format!("{}-{}-{}-{}-{}",&s[..8],&s[8..12],&s[12..16],&s[16..20],&s[20..]))
}
fn valid_uuid(s:&str)->bool{s.len()==36&&s.bytes().enumerate().all(|(i,b)|if [8,13,18,23].contains(&i){b==b'-'}else{b.is_ascii_hexdigit()&&!b.is_ascii_uppercase()})}
fn origin(raw:&str)->io::Result<String>{
    if raw.len()>1024||raw.chars().any(|c|c.is_control()||c.is_whitespace())||raw.contains('\\'){return Err(invalid("Invalid Open WebUI origin"))}
    let u=Url::parse(raw).map_err(|_|invalid("Invalid Open WebUI origin"))?;
    if u.scheme()!="https"||u.host().is_none()||!u.username().is_empty()||u.password().is_some()||u.query().is_some()||u.fragment().is_some()||u.path()!="/"{
        return Err(invalid("Use the HTTPS server origin, without paths, credentials, query or fragment"))
    }
    Ok(u.as_str().trim_end_matches('/').into())
}
#[derive(Clone,Deserialize,Serialize)]
struct Credentials{session_id:String,token:String,token_type:String,expires_at:u64,refresh_token:String,refresh_expires_at:u64}
impl Credentials{
    fn validate(&self)->io::Result<()>{
        if !valid_uuid(&self.session_id)||self.token_type!="Bearer"||self.expires_at==0||self.refresh_expires_at<self.expires_at||
            [&self.token,&self.refresh_token].iter().any(|s|s.is_empty()||s.len()>8192||s.bytes().any(|b|!(0x21..=0x7e).contains(&b))){
            return Err(invalid("Invalid native session credentials"))
        }
        Ok(())
    }
}
#[derive(Clone,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
struct Record{origin:String,credentials:Credentials,refresh_request:Option<String>}
impl Record{
    fn validate(&self)->io::Result<()>{
        if origin(&self.origin)?!=self.origin||self.refresh_request.as_ref().is_some_and(|id|!valid_uuid(id)){return Err(invalid("Invalid saved native session"))}
        self.credentials.validate()
    }
}
fn request(server:&str,method:&str,path:&str,body:Option<Value>,token:Option<&str>)->io::Result<Value>{
    let agent=ureq::AgentBuilder::new().try_proxy_from_env(false).redirects(0)
        .timeout_connect(Duration::from_secs(8)).timeout(Duration::from_secs(20)).build();
    let mut req=agent.request(method,&format!("{server}{path}")).set("Accept","application/json");
    if let Some(t)=token{req=req.set("Authorization",&format!("Bearer {t}"));}
    let response=match if let Some(body)=body{req.send_json(body)}else{req.call()}{
        Ok(res) if res.status()==200=>res,
        Ok(res)=>return Err(io::Error::other(format!("Open WebUI returned HTTP {}",res.status()))),
        Err(ureq::Error::Status(code,_))=>return Err(io::Error::other(format!("Open WebUI returned HTTP {code}; check server permissions or sign-in"))),
        Err(_)=>return Err(invalid("Open WebUI network, TLS or timeout error")),
    };
    let mut bytes=Vec::new();response.into_reader().take(MAX_RESPONSE+1).read_to_end(&mut bytes).map_err(|_|invalid("Cannot read Open WebUI response"))?;
    if bytes.len() as u64>MAX_RESPONSE{return Err(invalid("Open WebUI response too large"))}
    serde_json::from_slice(&bytes).map_err(|_|invalid("Invalid Open WebUI JSON response"))
}
fn credentials(value:Value,session:&str)->io::Result<Credentials>{
    let c:Credentials=serde_json::from_value(value).map_err(|_|invalid("Invalid native session response"))?;
    c.validate()?;
    if c.session_id!=session||c.expires_at<=now()||c.refresh_expires_at<=now(){return Err(invalid("Native session identity or expiry mismatch"))}
    Ok(c)
}
fn callback_code(target:&str,state:&str)->io::Result<String>{
    if !target.starts_with("/callback?")||target.len()>12288||target.contains('#'){return Err(invalid("Invalid sign-in callback"))}
    let u=Url::parse(&format!("http://127.0.0.1{target}")).map_err(|_|invalid("Invalid sign-in callback"))?;
    if u.path()!="/callback"{return Err(invalid("Invalid sign-in callback path"))}
    let mut code=None;let mut proof=None;
    for (key,value) in u.query_pairs(){
        match key.as_ref(){
            "code" if code.is_none()=>code=Some(value.into_owned()),
            "state" if proof.is_none()=>proof=Some(value.into_owned()),
            _=>return Err(invalid("Unexpected or duplicate sign-in callback field")),
        }
    }
    if proof.as_deref()!=Some(state){return Err(invalid("Sign-in state mismatch"))}
    code.filter(|s|!s.is_empty()&&s.len()<=8192&&!s.chars().any(|c|c.is_control()||c.is_whitespace())).ok_or_else(||invalid("Invalid sign-in code"))
}
fn read_callback(stream:&mut TcpStream,host:&str,state:&str)->io::Result<String>{
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_millis(300)))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    let deadline=Instant::now()+Duration::from_secs(3);
    let mut bytes=Vec::new();
    let mut chunk=[0u8;1024];
    // Absolute per-connection deadline and allocation bound, even if a
    // local peer drip-feeds the request. No request/body logging.
    while !bytes.ends_with(b"\r\n\r\n"){
        if bytes.len()>=24576||Instant::now()>=deadline{return Err(invalid("Invalid or slow callback request"))}
        match stream.read(&mut chunk){
            Ok(0)=>return Err(invalid("Incomplete callback request")),
            Ok(n)=>bytes.extend_from_slice(&chunk[..n]),
            Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::TimedOut)=>continue,
            Err(_)=>return Err(invalid("Cannot read callback")),
        }
    }
    if bytes.len()>24576{return Err(invalid("Oversized callback request"))}
    let request=std::str::from_utf8(&bytes).map_err(|_|invalid("Invalid callback request"))?;
    let mut lines=request.strip_suffix("\r\n\r\n").ok_or_else(||invalid("Invalid callback request"))?.split("\r\n");
    let line=lines.next().ok_or_else(||invalid("Missing callback request line"))?;
    let parts=line.split(' ').collect::<Vec<_>>();
    if line.len()>16384||parts.len()!=3||parts[0]!="GET"||!matches!(parts[2],"HTTP/1.1"|"HTTP/1.0"){return Err(invalid("Invalid callback method"))}
    let code=callback_code(parts[1],state)?;
    let mut found=false;
    for line in lines{
        let (name,value)=line.split_once(':').ok_or_else(||invalid("Invalid callback header"))?;
        if name.eq_ignore_ascii_case("host"){
            if found||value.trim()!=host{return Err(invalid("Invalid callback host"))}
            found=true;
        }
        if name.eq_ignore_ascii_case("transfer-encoding")||name.eq_ignore_ascii_case("content-length")&&value.trim()!="0"{return Err(invalid("Callback must not have a body"))}
    }
    if !found{return Err(invalid("Missing callback host"))}
    Ok(code)
}
fn respond(stream:&mut TcpStream,ok:bool){
    let (status,body)=if ok{("200 OK","Sign-in code received. Return to Lyra Client to check the result.")}else{("400 Bad Request","Invalid login callback. Return to Lyra Client.")};
    let _=write!(stream,"HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len());
}
fn wait_callback(listener:TcpListener,host:&str,state:&str,stop:&AtomicBool)->io::Result<String>{
    listener.set_nonblocking(true)?;
    let deadline=Instant::now()+Duration::from_secs(590);
    while Instant::now()<deadline&&!stop.load(Ordering::Acquire){
        match listener.accept(){
            Ok((mut stream,peer))=>{
                if !peer.ip().is_loopback(){continue}
                let result=read_callback(&mut stream,host,state);
                respond(&mut stream,result.is_ok());
                if result.is_ok(){return result}
            },
            Err(e) if e.kind()==io::ErrorKind::WouldBlock=>std::thread::sleep(Duration::from_millis(100)),
            Err(_)=>return Err(invalid("Loopback sign-in listener failed")),
        }
    }
    Err(invalid("Sign-in cancelled or expired"))
}
struct Pending{origin:String,url:Option<String>,stop:Arc<AtomicBool>}
#[derive(Default)]
struct State{record:Option<Record>,pending:Option<Pending>,busy:bool,models:Option<Vec<String>>,error:Option<String>}
pub(super) struct Session{store:WebuiSessionStore,state:Mutex<State>}
impl Session{
    pub(super) fn open(path:&Path)->io::Result<Self>{
        let store=WebuiSessionStore::open(path)?;
        let record=store.read::<Option<Record>>()?.flatten();
        if let Some(r)=&record{r.validate()?;}
        Ok(Self{store,state:Mutex::new(State{record,..State::default()})})
    }
    pub(super) fn view(&self)->Value{
        let s=self.state.lock().expect("native session");
        json!({"origin":s.record.as_ref().map(|r|&r.origin).or_else(||s.pending.as_ref().map(|p|&p.origin)),
            "signed_in":s.record.is_some(),"access_expires_at":s.record.as_ref().map(|r|r.credentials.expires_at),
            "refresh_expires_at":s.record.as_ref().map(|r|r.credentials.refresh_expires_at),
            "login_pending":s.pending.is_some(),"login_url":s.pending.as_ref().and_then(|p|p.url.as_ref()),
            "busy":s.busy,"models":s.models,"error":s.error,"execution_enabled":false})
    }
    pub(super) fn start(self:&Arc<Self>,raw:&str)->io::Result<()>{
        let server=origin(raw.trim())?;
        let stop=Arc::new(AtomicBool::new(false));
        {
            let mut s=self.state.lock().expect("native session");
            if s.busy||s.pending.is_some()||s.record.is_some(){return Err(invalid("Finish or remove the current native session first"))}
            s.error=None;s.models=None;s.pending=Some(Pending{origin:server.clone(),url:None,stop:stop.clone()});
        }
        let this=self.clone();
        tokio::spawn(async move{
            let worker=this.clone();let flag=stop.clone();
            let result=tokio::task::spawn_blocking(move||worker.login(&server,&flag)).await.unwrap_or_else(|_|Err(invalid("Native sign-in worker failed")));
            let mut s=this.state.lock().expect("native session");
            s.pending=None;
            match result{
                Ok(record) if !stop.load(Ordering::Acquire)=>{
                    match this.store.write(&Some(&record)){
                        Ok(())=>s.record=Some(record),
                        Err(_)=>s.error=Some("Could not save native session; revoke it in Open WebUI account settings".into()),
                    }
                },
                Ok(_)=>s.error=Some("Sign-in cancelled; revoke any created session in Open WebUI account settings".into()),
                Err(e)=>s.error=Some(e.to_string()),
            }
        });
        Ok(())
    }
    fn login(&self,server:&str,stop:&AtomicBool)->io::Result<Record>{
        let listener=TcpListener::bind("127.0.0.1:0")?;
        let host=format!("127.0.0.1:{}",listener.local_addr()?.port());
        let redirect=format!("http://{host}/callback");
        let state=secret()?;let verifier=secret()?;
        let response=request(server,"POST",&format!("{AUTH}/requests"),Some(json!({"name":"Lyra Client","redirect_uri":redirect,"state":state,"code_challenge":challenge(&verifier)})),None)?;
        let id=response["session_id"].as_str().filter(|s|valid_uuid(s)).ok_or_else(||invalid("Invalid native login request ID"))?;
        if stop.load(Ordering::Acquire){return Err(invalid("Sign-in cancelled"))}
        {
            let mut s=self.state.lock().expect("native session");
            let p=s.pending.as_mut().ok_or_else(||invalid("Sign-in cancelled"))?;
            p.url=Some(format!("{server}/auth/sessions/{id}"));
        }
        let code=wait_callback(listener,&host,&state,stop)?;
        if stop.load(Ordering::Acquire){return Err(invalid("Sign-in cancelled"))}
        let value=request(server,"POST",&format!("{AUTH}/exchange"),Some(json!({"session_id":id,"code":code,"redirect_uri":redirect,"code_verifier":verifier})),None)?;
        Ok(Record{origin:server.into(),credentials:credentials(value,id)?,refresh_request:None})
    }
    pub(super) fn cancel(&self)->io::Result<()>{
        let s=self.state.lock().expect("native session");
        let p=s.pending.as_ref().ok_or_else(||invalid("No pending native sign-in"))?;
        p.stop.store(true,Ordering::Release);Ok(())
    }
    fn save(&self,record:Record)->io::Result<()>{
        self.store.write(&Some(&record))?;
        self.state.lock().expect("native session").record=Some(record);
        Ok(())
    }
    fn refresh(&self,mut record:Record)->io::Result<Record>{
        if record.credentials.refresh_expires_at<=now(){return Err(invalid("Native session expired; sign in again"))}
        if record.refresh_request.is_none()&&record.credentials.expires_at>now()+60{return Ok(record)}
        if record.refresh_request.is_none(){
            record.refresh_request=Some(uuid()?);
            // Persist identity BEFORE rotating so an interrupted request can
            // use the documented idempotent refresh recovery on the next click.
            self.save(record.clone())?;
        }
        let value=request(&record.origin,"POST",&format!("{AUTH}/refresh"),Some(json!({"refresh_token":record.credentials.refresh_token,"request_id":record.refresh_request})),None)?;
        record.credentials=credentials(value,&record.credentials.session_id)?;
        record.refresh_request=None;
        self.save(record.clone())?;
        Ok(record)
    }
    pub(super) async fn probe(self:Arc<Self>,revoke:bool)->io::Result<()>{
        let record={
            let mut s=self.state.lock().expect("native session");
            if s.busy||s.pending.is_some(){return Err(invalid("Native session is busy"))}
            let r=s.record.clone().ok_or_else(||invalid("Sign in first"))?;
            s.busy=true;s.error=None;s.models=None;r
        };
        let this=self.clone();
        tokio::spawn(async move{
            let worker=this.clone();
            let result=tokio::task::spawn_blocking(move||{
                let r=worker.refresh(record)?;
                if revoke{
                    let value=request(&r.origin,"DELETE",&format!("{AUTH}/{}",r.credentials.session_id),None,Some(&r.credentials.token))?;
                    if value["status"]!=true{return Err(invalid("Server did not confirm session revocation"))}
                    worker.store.write(&Option::<Record>::None)?;
                    Ok(None)
                }else{
                    let value=request(&r.origin,"GET","/api/v1/models",None,Some(&r.credentials.token))?;
                    let models=super::api_catalog::models(&serde_json::to_vec(&value)?)?;
                    Ok::<_,io::Error>(Some(models))
                }
            }).await.unwrap_or_else(|_|Err(invalid("Native session worker failed")));
            let mut s=this.state.lock().expect("native session");
            s.busy=false;
            match result{
                Ok(Some(models))=>{s.models=Some(models);Ok(())},
                Ok(None)=>{s.record=None;Ok(())},
                Err(error)=>{s.error=Some(error.to_string());Err(error)},
            }
        }).await.map_err(|_|invalid("Native session worker failed"))?
    }
    pub(super) fn forget(&self)->io::Result<()>{
        let mut s=self.state.lock().expect("native session");
        if s.busy||s.pending.is_some(){return Err(invalid("Native session is busy"))}
        self.store.write(&Option::<Record>::None)?;
        *s=State::default();
        Ok(())
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn hub_webui_pkce_and_callback_validation(){
        assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),"E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(secret().unwrap().len(),43);assert!(valid_uuid(&uuid().unwrap()));
        assert_eq!(callback_code("/callback?state=abc&code=one%2Etwo","abc").unwrap(),"one.two");
        for bad in ["/callback?state=wrong&code=x","/callback?state=abc&code=x&code=y","/other?state=abc&code=x","/callback?state=abc","/callback?state=abc&code=x%0A"]{assert!(callback_code(bad,"abc").is_err());}
        assert_eq!(origin("https://ai.aero.ru/").unwrap(),"https://ai.aero.ru");
        for bad in ["http://example.org","https://example.org/api","https://a:b@example.org","https://example.org?x=y"]{assert!(origin(bad).is_err());}
    }
    #[test]fn hub_webui_callback_uses_loopback_host_and_state(){
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let addr=listener.local_addr().unwrap();
        let host=addr.to_string();
        let client=std::thread::spawn(move||{
            for (host,state) in [("attacker.example".to_owned(),"correct"),(addr.to_string(),"wrong"),(addr.to_string(),"correct")]{
                let mut stream=TcpStream::connect(addr).unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                write!(stream,"GET /callback?code=one-time&state={state} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").unwrap();
                let mut response=String::new();stream.read_to_string(&mut response).unwrap();
                assert!(!response.contains("one-time"));
            }
        });
        let code=wait_callback(listener,&host,"correct",&AtomicBool::new(false)).unwrap();
        assert_eq!(code,"one-time");client.join().unwrap();
    }
    #[test]fn hub_webui_session_store_redacts_tokens(){
        let d=tempfile::tempdir().unwrap();let path=d.path().canonicalize().unwrap();
        let session=Session::open(&path).unwrap();
        let record=Record{origin:"https://example.org".into(),credentials:Credentials{session_id:uuid().unwrap(),token:"access-secret".into(),token_type:"Bearer".into(),expires_at:now()+900,refresh_token:"refresh-secret".into(),refresh_expires_at:now()+3600},refresh_request:Some(uuid().unwrap())};
        session.save(record).unwrap();drop(session);
        let session=Session::open(&path).unwrap();
        assert_eq!(session.view()["signed_in"],true);assert!(!session.view().to_string().contains("secret"));session.forget().unwrap();assert_eq!(session.view()["signed_in"],false);
    }
}
