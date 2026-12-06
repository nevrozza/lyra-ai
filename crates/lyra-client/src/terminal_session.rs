//! Client-owned terminal sessions. Launches follow the captured owner policy
//! and use the mandatory offline project sandbox. A dedicated reactor keeps I/O
//! running while the synchronous Pi tool bridge is waiting for inference.
use std::{
    collections::BTreeSet, io, path::PathBuf, sync::{Arc, mpsc, atomic::{AtomicBool, Ordering}}, thread, time::Duration,
};
use lyra_workspace::terminal::{Runtime, Status, Stream};
use serde_json::{Value, json};
use tokio::sync::mpsc as async_mpsc;
use crate::{node_access::Admission, node_approval::Pending, remote_fs::Root, workspace_locks::ProjectLease};

fn invalid(message: impl Into<String>) -> io::Error { io::Error::other(message.into()) }

#[derive(Clone)]
pub(super) struct Observer{
    pub(super) preview:Arc<dyn Fn(&str,&Value)+Send+Sync>,
    pub(super) archive:Arc<dyn Fn(&Runtime,u64,&str)->io::Result<()>+Send+Sync>,
}

pub(super) enum Request {
    Start { command: String, stdin: bool, timeout_secs: u64, isolated_network:bool, publication:Option<lyra_workspace::sandbox::Publication>, internet:bool, lan:Option<std::net::SocketAddrV4>, pending: Pending, owned:BTreeSet<PathBuf>, call_id:String },
    Poll(u64, u64),
    List,
    Read(u64, Stream, u64, usize),
    Stdin(u64, Option<Vec<u8>>),
    Stop(u64),
    Forget(u64),
}
type Reply = mpsc::SyncSender<io::Result<Value>>;
type Message = (Request, Reply);

pub(super) struct Terminal {
    tx: Option<async_mpsc::UnboundedSender<Message>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Terminal {
    pub(super) fn new(
        root: PathBuf, guard: Root, extras:Vec<(String,PathBuf,Root)>, lease: Arc<ProjectLease>,
        admission: Admission, compute: Option<lyra_protocol::client_link::Handle>, stop:Arc<AtomicBool>, workspace_writable:bool, observer:Option<Observer>,
    ) -> io::Result<Self> {
        let (tx, rx) = async_mpsc::unbounded_channel();
        let (ready, result) = mpsc::sync_channel(1);
        let worker = thread::Builder::new().name("lyra-terminal".into()).spawn(move || {
            let reactor = tokio::runtime::Builder::new_current_thread().enable_all().build();
            let reactor = match reactor {
                Ok(reactor) => reactor,
                Err(error) => { let _ = ready.send(Err(error)); return; }
            };
            let runtime = Runtime::new(&crate::data_directory(), &root);
            let runtime = match runtime {
                Ok(runtime) => runtime,
                Err(error) => { let _ = ready.send(Err(error)); return; }
            };
            if ready.send(Ok(())).is_err() { return; }
            reactor.block_on(serve(runtime, rx, guard, extras, lease, admission, compute,stop,root,workspace_writable,observer));
        })?;
        match result.recv() {
            Ok(Ok(())) => Ok(Self { tx: Some(tx), worker: Some(worker) }),
            Ok(Err(error)) => { let _ = worker.join(); Err(error) }
            Err(_) => { let _ = worker.join(); Err(invalid("Terminal worker did not initialize")) }
        }
    }

    pub(super) fn call(&self, request: Request) -> io::Result<Value> {
        let (reply, result) = mpsc::sync_channel(1);
        self.tx.as_ref().ok_or_else(|| invalid("Terminal closed"))?
            .send((request, reply)).map_err(|_| invalid("Terminal worker closed"))?;
        result.recv().map_err(|_| invalid("Terminal result uncertain; do not replay"))?
    }

    pub(super) fn active(&self) -> io::Result<bool> {
        let list = self.call(Request::List)?;
        Ok(list["sessions"].as_array().ok_or_else(|| invalid("Missing terminal sessions"))?
            .iter().any(|session| session["status"] == "running"))
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

// The durable queue's flag is shared with the inference worker. No remote
// connection is required to stop local native processes.
fn task_or_link_stopped(stop:&AtomicBool,compute:Option<&lyra_protocol::client_link::Handle>)->bool{
    stop.load(Ordering::Acquire)||compute.is_some_and(|handle|*handle.closed().borrow())
}

const PREVIEW_BYTES:u64=4096;
struct Preview{call_id:String,command:String,timeout_secs:u64,isolated_network:bool,internet:bool,lan:Option<std::net::SocketAddrV4>,publishing:bool,started_at_ms:u64,last:Option<Value>,last_at:Option<std::time::Instant>,archive:Option<Result<(),String>>}
pub(super) fn display_text(s:&str)->String{
    // Render control characters as inert text, never terminal escape actions.
    s.chars().filter_map(|c|match c{'\r'=>Some('\n'),'\n'|'\t'=>Some(c),'\x1b'=>Some('␛'),c if c.is_control()=>None,c=>Some(c)}).collect()
}
async fn tail(runtime:&Runtime,id:u64,stream:Stream,bytes:u64)->Value{
    let offset=bytes.saturating_sub(PREVIEW_BYTES);
    if bytes==0{return json!("")}
    match runtime.read(id,stream,offset,PREVIEW_BYTES as usize).await{
        Ok(page)=>json!(display_text(&page.text)),
        Err(_)=>Value::Null,
    }
}
async fn refresh_preview(runtime:&Runtime,id:u64,pending:&Pending,preview:&mut Preview,observer:Option<&Observer>,force:bool){
    let Some(observer)=observer else{return};
    if preview.call_id.is_empty(){return}
    let Ok(s)=runtime.poll(id) else{return};
    if !force&&s.status==Status::Running&&preview.last_at.is_some_and(|t|t.elapsed()<Duration::from_millis(250)){return}
    let mut stamp=match serde_json::to_value(&s){Ok(v)=>v,Err(_)=>return};
    stamp["stopping"]=json!(pending.stopped());
    stamp["timeout_secs"]=json!(preview.timeout_secs);stamp["isolated_network"]=json!(preview.isolated_network);stamp["internet"]=json!(preview.internet);stamp["lan"]=json!(preview.lan);
    if preview.publishing{stamp["published_address"]=json!(runtime.published_address(id).map(|a|a.to_string()));stamp["publication_requested"]=json!(true);}stamp["started_at_ms"]=json!(preview.started_at_ms);
    if s.status!=Status::Running&&preview.archive.is_none(){
        preview.archive=Some((observer.archive)(runtime,id,pending.id()).map_err(|e|e.to_string()));
    }
    if let Some(result)=&preview.archive{match result{Ok(())=>stamp["archive_id"]=json!(pending.id()),Err(e)=>stamp["archive_error"]=json!(e)}}
    if preview.last.as_ref()==Some(&stamp){return}
    preview.last_at=Some(std::time::Instant::now());
    let stdout=tail(runtime,id,Stream::Stdout,s.stdout.bytes).await;
    let stderr=tail(runtime,id,Stream::Stderr,s.stderr.bytes).await;
    let mut view=stamp.clone();
    view["approval_id"]=json!(pending.id());
    view["command"]=json!(display_text(&preview.command));
    view["stdout_tail"]=stdout;view["stderr_tail"]=stderr;
    view["stdout_clipped"]=json!(s.stdout.truncated||s.stdout.bytes>PREVIEW_BYTES);
    view["stderr_clipped"]=json!(s.stderr.truncated||s.stderr.bytes>PREVIEW_BYTES);
    (observer.preview)(&preview.call_id,&view);
    // If a concurrent read failed, permit a later refresh to recover.
    if !view["stdout_tail"].is_null()&&!view["stderr_tail"].is_null(){preview.last=Some(stamp);}
}

async fn serve(
    mut runtime: Runtime, mut rx: async_mpsc::UnboundedReceiver<Message>,
    guard: Root, extras:Vec<(String,PathBuf,Root)>, lease: Arc<ProjectLease>, admission: Admission,
    compute: Option<lyra_protocol::client_link::Handle>,stop:Arc<AtomicBool>,root:PathBuf,workspace_writable:bool,observer:Option<Observer>,
) {
    // At most one native process per project lease (including other workers'
    // guarded mutations and legacy native checks). Release only after cleanup.
    let mut active: Option<(u64, Pending, std::sync::RwLockWriteGuard<'_, ()>,Preview)> = None;
    let revoked = || task_or_link_stopped(&stop,compute.as_ref()) || admission.revoked() || guard.check().is_err() || extras.iter().any(|(_,_,guard)|guard.check().is_err());
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        if let Some((id, pending, _lock,preview)) = active.as_mut() {
            refresh_preview(&runtime,*id,pending,preview,observer.as_ref(),false).await;
            if runtime.poll(*id).is_ok_and(|s| s.status != Status::Running) {
                refresh_preview(&runtime,*id,pending,preview,observer.as_ref(),true).await;
                active = None;
            } else if pending.stopped() || revoked() {
                let _ = runtime.stop(*id);
            }
        }
        if revoked() { break; }
        tokio::select! {
            _ = tick.tick() => {},
            message = rx.recv() => {
                let Some((request, reply)) = message else { break; };
                let result = async {
                    if revoked() { return Err(invalid("Terminal workspace revoked")); }
                    match request {
                        Request::Start { command, stdin, timeout_secs, isolated_network,publication,internet,lan,pending, owned,call_id } => {
                            if active.is_some() { return Err(invalid("A native terminal command is already active")); }
                            let lock = lease.native.try_write().map_err(|_| invalid("WORKSPACE_BUSY: another guarded operation is active"))?;
                            if workspace_writable{lease.check_native_write_claims(&owned)?;}
                            let cancelled = || pending.stopped() || revoked();
                            guard.check_native_tree(&cancelled)?;
                            for (_,_,extra) in &extras{extra.check_native_tree(&cancelled)?;}
                            if cancelled() { return Err(invalid("Terminal approval revoked or stopped")); }
                            let policy=if workspace_writable{crate::sandbox::Policy::project(&root)?}else{crate::sandbox::Policy::default()};
                            let additional=extras.iter().map(|(id,path,guard)|Ok((id.clone(),path.clone(),guard.identity()?))).collect::<io::Result<Vec<_>>>()?;
                            let policy=policy.with_additional_projects(&root,additional)?;
                            let policy=if workspace_writable&&crate::agent_settings::current().is_ok_and(|settings|settings.shared_caches_enabled()){policy.with_shared_caches()?}else{policy};
                            let policy=if isolated_network{policy.isolated_network()?}else{policy};
                            let policy=if let Some(publication)=publication{policy.publish(publication)?}else{policy};
                            let policy=if internet{policy.internet()?}else{policy};
                            let policy=if let Some(endpoint)=lan{policy.lan(endpoint)?}else{policy};
                            if cancelled(){return Err(invalid("Terminal approval revoked or stopped"))}
                            let snapshot = runtime.start_native(&command, &policy,
                                Duration::from_secs(timeout_secs), stdin)?;
                            let started_at_ms=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
                            let mut preview=Preview{call_id,command,timeout_secs,isolated_network,internet,lan,publishing:publication.is_some(),started_at_ms,last:None,last_at:None,archive:None};
                            refresh_preview(&runtime,snapshot.id,&pending,&mut preview,observer.as_ref(),true).await;
                            active = Some((snapshot.id, pending, lock,preview));
                            if revoked(){let _=runtime.stop(snapshot.id);return Err(invalid("Terminal workspace revoked during launch"))}
                            let mut value=serde_json::to_value(&snapshot)?;
                            value["workspace_writable"]=json!(workspace_writable);value["isolated_network"]=json!(isolated_network);value["internet"]=json!(internet);value["lan"]=json!(lan);
                            if publication.is_some(){value["published_address"]=json!(runtime.published_address(snapshot.id).map(|a|a.to_string()));}
                            Ok(value)
                        }
                        Request::Poll(id, wait_ms) => {
                            let mut snapshot = runtime.poll(id)?;
                            let until = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
                            while snapshot.status == Status::Running && tokio::time::Instant::now() < until {
                                if revoked() || active.as_ref().is_some_and(|(_, p, _,_)| p.stopped()) {
                                    let _ = runtime.stop(id);
                                }
                                // A blocking model poll must not pause the live
                                // owner console or defer cancellation checks.
                                if let Some((active_id,pending,_,preview))=active.as_mut(){
                                    if *active_id==id{refresh_preview(&runtime,id,pending,preview,observer.as_ref(),false).await;}
                                }
                                tokio::time::sleep(Duration::from_millis(50)).await;
                                snapshot = runtime.poll(id)?;
                                if revoked(){break}

                            }
                            if let Some((active_id,pending,_,preview))=active.as_mut(){
                                if *active_id==id{refresh_preview(&runtime,id,pending,preview,observer.as_ref(),snapshot.status!=Status::Running).await;}
                            }
                            Ok(serde_json::to_value(snapshot)?)
                        }
                        Request::List => Ok(json!({"sessions":runtime.list()?})),
                        Request::Read(id, stream, offset, limit) => {
                            Ok(serde_json::to_value(runtime.read(id, stream, offset, limit).await?)?)
                        }
                        Request::Stdin(id, input) => { runtime.stdin(id, input)?; Ok(json!({"id":id})) }
                        Request::Stop(id) => { runtime.stop(id)?; Ok(json!({"id":id,"stop_requested":true})) }
                        Request::Forget(id) => {
                            if let Some((active_id,pending,_,preview))=active.as_mut(){if *active_id==id{refresh_preview(&runtime,id,pending,preview,observer.as_ref(),true).await;}}
                            runtime.forget(id)?;
                            if active.as_ref().is_some_and(|(active_id,_,_,_)|*active_id==id){active=None;}
                            Ok(json!({"id":id,"forgotten":true}))
                        }
                    }
                }.await;
                let _ = reply.send(result);
            }
        }
    }
    // Await process supervisors before releasing the workspace lock.
    runtime.shutdown().await;
    if let Some((id,pending,_,preview))=active.as_mut(){refresh_preview(&runtime,*id,pending,preview,observer.as_ref(),true).await;}
    drop(runtime);
    drop(active);
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn console_preview_control_characters_are_inert(){
        assert_eq!(display_text("a\x1b[31m\r\nb\t\x00\x07"),"a␛[31m\n\nb\t");
    }
    #[test]fn external_terminal_observes_task_cancellation_without_compute(){
        let queue_stop=Arc::new(AtomicBool::new(false));
        let terminal_stop=queue_stop.clone();
        assert!(!task_or_link_stopped(&terminal_stop,None));
        queue_stop.store(true,Ordering::Release);
        assert!(task_or_link_stopped(&terminal_stop,None));
    }
}
