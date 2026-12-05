//! Linux-only inbound TCP bridge. The sandbox never receives a host socket
//! or a host network namespace. The two pre-opened FIFO descriptors carry
//! untrusted frames; the host can only write to sockets it has accepted.
use std::{collections::BTreeMap,fs::{File,OpenOptions},io::{self,Read,Write},net::{Ipv4Addr,Shutdown,SocketAddr,TcpListener,TcpStream},os::unix::{ffi::OsStrExt,fs::OpenOptionsExt},path::Path,sync::{Arc,atomic::{AtomicBool,Ordering}},thread,time::{Duration,Instant}};
const OPEN:u8=1;
const DATA:u8=2;
const EOF:u8=3;
const CLOSE:u8=4;
const HEADER:usize=13;
const CHUNK:usize=16384;
const BUDGET:usize=256*1024;
const CONNECTIONS:usize=16;
const IDLE:Duration=Duration::from_secs(60);

#[derive(Clone)]
pub(crate) struct Endpoint{pub address:SocketAddr,pub alive:Arc<AtomicBool>}
pub(crate) struct Bridge{endpoint:Endpoint,stop:Arc<AtomicBool>,worker:Option<thread::JoinHandle<()>>}
impl Bridge{
    pub(crate) fn start(scratch:&Path,address:Ipv4Addr)->io::Result<Self>{
        let incoming=fifo(&scratch.join("port-from-sandbox"))?;
        let outgoing=fifo(&scratch.join("port-to-sandbox"))?;
        let listener=TcpListener::bind((address,0))?;
        listener.set_nonblocking(true)?;
        let endpoint=Endpoint{address:listener.local_addr()?,alive:Arc::new(AtomicBool::new(true))};
        let stop=Arc::new(AtomicBool::new(false));let running=stop.clone();let alive=endpoint.alive.clone();
        let worker=thread::Builder::new().name("lyra-inbound-port".into()).spawn(move||{
            if let Err(e)=serve(listener,incoming,outgoing,&running){eprintln!("Terminal port bridge closed: {e}");}
            alive.store(false,Ordering::Release);
        })?;
        Ok(Self{endpoint,stop,worker:Some(worker)})
    }
    pub(crate) fn endpoint(&self)->Endpoint{self.endpoint.clone()}
}
impl Drop for Bridge{
    fn drop(&mut self){
        self.stop.store(true,Ordering::Release);
        if let Some(worker)=self.worker.take(){let _=worker.join();}
    }
}
fn fifo(path:&Path)->io::Result<File>{
    let name=std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_|io::Error::other("Invalid bridge path"))?;
    if unsafe{libc::mkfifo(name.as_ptr(),0o600)}!=0{return Err(io::Error::last_os_error())}
    // Open before starting any untrusted command. Never resolve these paths
    // again on the host. Read-write prevents an absent peer from blocking
    // open or raising SIGPIPE; lifecycle is controlled by the process guard.
    OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK|libc::O_NOFOLLOW|libc::O_CLOEXEC).open(path)
}
fn invalid()->io::Error{io::Error::other("Invalid or oversized terminal port frame")}
fn frame(queue:&mut Vec<u8>,kind:u8,id:u64,body:&[u8])->io::Result<()>{
    if body.len()>CHUNK||queue.len()+HEADER+body.len()>BUDGET{return Err(invalid())}
    queue.push(kind);queue.extend_from_slice(&id.to_le_bytes());queue.extend_from_slice(&(body.len() as u32).to_le_bytes());queue.extend_from_slice(body);Ok(())
}
fn nonblocking<T>(result:io::Result<T>)->io::Result<Option<T>>{
    match result{Ok(n)=>Ok(Some(n)),Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>Ok(None),Err(e)=>Err(e)}
}
struct Peer{socket:TcpStream,pending:Vec<u8>,read_eof:bool,write_eof:bool,last:Instant}
fn serve(listener:TcpListener,mut incoming:File,mut outgoing:File,stop:&AtomicBool)->io::Result<()>{
    let mut peers:BTreeMap<u64,Peer>=BTreeMap::new();let mut next=1u64;
    let mut tx=Vec::new();let mut rx=Vec::new();let mut chunk=[0u8;CHUNK];
    while !stop.load(Ordering::Acquire){
        if !tx.is_empty(){if let Some(n)=nonblocking(outgoing.write(&tx))?{tx.drain(..n);}}
        if let Some(n)=nonblocking(incoming.read(&mut chunk))?{rx.extend_from_slice(&chunk[..n]);}
        while rx.len()>=HEADER{
            let kind=rx[0];let id=u64::from_le_bytes(rx[1..9].try_into().unwrap());let n=u32::from_le_bytes(rx[9..13].try_into().unwrap()) as usize;
            if id==0||n>CHUNK||!matches!(kind,DATA|EOF|CLOSE)||kind!=DATA&&n!=0{return Err(invalid())}
            if rx.len()<HEADER+n{break}
            if kind==CLOSE{peers.remove(&id);}
            else if let Some(peer)=peers.get_mut(&id){
                peer.last=Instant::now();
                if kind==EOF{peer.write_eof=true;}
                else if peer.write_eof||peer.pending.len()+n>BUDGET{
                    peers.remove(&id);frame(&mut tx,CLOSE,id,&[])?;
                }else{peer.pending.extend_from_slice(&rx[HEADER..HEADER+n]);}
            }
            rx.drain(..HEADER+n);
        }
        // Accept at most one connection per iteration and bound all queues.
        if peers.len()<CONNECTIONS&&tx.len()+HEADER<BUDGET{
            if let Some((socket,_))=nonblocking(listener.accept())?{
                socket.set_nonblocking(true)?;let _=socket.set_nodelay(true);
                let id=next;next=next.checked_add(1).ok_or_else(invalid)?;
                peers.insert(id,Peer{socket,pending:Vec::new(),read_eof:false,write_eof:false,last:Instant::now()});
                frame(&mut tx,OPEN,id,&[])?;
            }
        }
        let mut closed=Vec::new();
        for (&id,p) in &mut peers{
            if p.last.elapsed()>=IDLE{closed.push(id);continue}
            if !p.pending.is_empty(){
                match nonblocking(p.socket.write(&p.pending)){
                    Ok(Some(n)) if n>0=>{p.pending.drain(..n);p.last=Instant::now();},
                    Ok(None)=>{},_=>{closed.push(id);continue}
                }
            }
            if p.write_eof&&p.pending.is_empty(){let _=p.socket.shutdown(Shutdown::Write);}
            if !p.read_eof&&tx.len()+HEADER+CHUNK<=BUDGET{
                match nonblocking(p.socket.read(&mut chunk)){
                    Ok(Some(0))=>{p.read_eof=true;frame(&mut tx,EOF,id,&[])?;},
                    Ok(Some(n))=>{p.last=Instant::now();frame(&mut tx,DATA,id,&chunk[..n])?;},
                    Ok(None)=>{},Err(_)=>{closed.push(id);continue}
                }
            }
            if p.read_eof&&p.write_eof&&p.pending.is_empty(){/* cleaned below without a hard CLOSE */}
        }
        for id in closed{peers.remove(&id);frame(&mut tx,CLOSE,id,&[])?;}
        peers.retain(|_,p|!(p.read_eof&&p.write_eof&&p.pending.is_empty()));
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn bridge_rejects_bad_frames_and_never_opens_outgoing_host_connections(){
        let mut q=Vec::new();assert!(frame(&mut q,DATA,1,&vec![0;CHUNK+1]).is_err());
        let dir=tempfile::tempdir().unwrap();
        let bridge=Bridge::start(dir.path(),Ipv4Addr::LOCALHOST).unwrap();
        let endpoint=bridge.endpoint();
        let mut from=OpenOptions::new().write(true).open(dir.path().join("port-from-sandbox")).unwrap();
        let mut invalid=Vec::new();frame(&mut invalid,OPEN,1,&[]).unwrap();from.write_all(&invalid).unwrap();
        let deadline=Instant::now()+Duration::from_secs(2);
        while endpoint.alive.load(Ordering::Acquire)&&Instant::now()<deadline{thread::sleep(Duration::from_millis(10));}
        assert!(!endpoint.alive.load(Ordering::Acquire));
        drop(bridge);
        assert!(TcpStream::connect_timeout(&endpoint.address,Duration::from_millis(100)).is_err());
    }
}
