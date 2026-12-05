//! Command-scoped, authenticated HTTPS CONNECT broker for macOS.
//! Seatbelt grants only the broker's loopback TCP port, never direct network.
use std::{io::{self,Read,Write},net::{Ipv4Addr,Ipv6Addr,SocketAddr,Shutdown,TcpListener,TcpStream,ToSocketAddrs},process::{Command,Stdio},sync::{Arc,mpsc,atomic::{AtomicBool,AtomicUsize,Ordering}},thread,time::{Duration,Instant}};
use base64::{Engine as _,engine::general_purpose::STANDARD};

const LIMIT:usize=16;
const HEAD_LIMIT:usize=16*1024;
const WAIT:Duration=Duration::from_millis(100);
const CONNECT:Duration=Duration::from_secs(2);
const HANDSHAKE:Duration=Duration::from_secs(8);
const IDLE:Duration=Duration::from_secs(60);
static RESOLVERS:AtomicUsize=AtomicUsize::new(0);

fn denied()->io::Error{io::Error::new(io::ErrorKind::PermissionDenied,"macOS terminal proxy rejected destination or request")}
fn interrupted(e:&io::Error)->bool{matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::TimedOut|io::ErrorKind::Interrupted)}
fn stopped(stop:&AtomicBool)->bool{stop.load(Ordering::Acquire)}

// Match the Linux deny ranges. A public-looking address must also pass the
// host routing check; IPv6, local, multicast and reserved ranges are excluded.
fn public_ipv4(ip:Ipv4Addr)->bool{
    let [a,b,c,_]=ip.octets();
    !(a==0||a==10||a==127||a>=224||a==100&&(64..=127).contains(&b)
        ||a==169&&b==254||a==172&&(16..=31).contains(&b)
        ||a==192&&(b==168||b==0&&matches!(c,0|2)||b==88&&c==99)
        ||a==198&&(matches!(b,18|19)||b==51&&c==100)
        ||a==203&&b==0&&c==113)
}
fn default_public_route(output:&str)->bool{
    let field=|key:&str|output.lines().find_map(|line|line.trim().strip_prefix(key).map(str::trim));
    // Require the ordinary physical-interface default gateway. Explicit
    // routes, directly attached networks, tunnels and local host routes fail
    // closed. macOS may cache a host route; conservative denial is intentional.
    field("destination:")==Some("default")
        &&field("interface:").is_some_and(|s|s.strip_prefix("en").is_some_and(|n|!n.is_empty()&&n.bytes().all(|b|b.is_ascii_digit())))
        &&field("gateway:").is_some_and(|s|s.parse::<Ipv4Addr>().is_ok())
        &&field("flags:").is_some_and(|s|s.trim_matches(['<','>']).split(',').any(|f|f=="GATEWAY"))
}
fn routable(ip:Ipv4Addr)->bool{
    public_ipv4(ip)&&Command::new("/sbin/route").args(["-n","get","-inet"]).arg(ip.to_string())
        .env_clear().env("LC_ALL","C").stdin(Stdio::null()).stderr(Stdio::null())
        .output().is_ok_and(|o|o.status.success()&&o.stdout.len()<=8192
            &&std::str::from_utf8(&o.stdout).is_ok_and(default_public_route))
}
fn authority(s:&str)->io::Result<(String,u16)>{
    let (host,port)=s.rsplit_once(':').ok_or_else(denied)?;
    let port=port.parse::<u16>().ok().filter(|n|*n!=0).ok_or_else(denied)?;
    if host.is_empty()||host.len()>253||!host.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'.'|b'-'))
        ||host.split('.').any(|part|part.is_empty()||part.len()>63){return Err(denied())}
    Ok((host.to_owned(),port))
}
fn read_head(s:&mut TcpStream,stop:&AtomicBool)->io::Result<String>{
    let deadline=Instant::now()+HANDSHAKE;let mut data=Vec::new();let mut b=[0];
    while data.len()<HEAD_LIMIT&&!stopped(stop)&&Instant::now()<deadline{
        match s.read(&mut b){
            Ok(1)=>{data.push(b[0]);if data.ends_with(b"\r\n\r\n"){return String::from_utf8(data).map_err(|_|denied())}},
            Ok(_)=>break,Err(e) if interrupted(&e)=>{},Err(e)=>return Err(e)
        }
    }
    Err(denied())
}
fn connect_target(head:&str,auth:&str)->io::Result<(String,u16)>{
    let mut lines=head.split("\r\n");
    let mut request=lines.next().ok_or_else(denied)?.split(' ');
    if request.next()!=Some("CONNECT"){return Err(denied())}
    let target=authority(request.next().ok_or_else(denied)?)?;
    if !matches!(request.next(),Some("HTTP/1.1"|"HTTP/1.0"))||request.next().is_some(){return Err(denied())}
    let mut authorized=false;
    for line in lines.take_while(|line|!line.is_empty()){
        let (key,value)=line.split_once(':').ok_or_else(denied)?;
        if key.eq_ignore_ascii_case("proxy-authorization"){
            if authorized||value.trim()!=auth{return Err(denied())}
            authorized=true;
        }
    }
    if !authorized{return Err(denied())}
    Ok(target)
}
struct ResolverSlot;
impl Drop for ResolverSlot{fn drop(&mut self){RESOLVERS.fetch_sub(1,Ordering::AcqRel);}}
fn resolve(host:String,port:u16,stop:&AtomicBool)->io::Result<Vec<SocketAddr>>{
    if RESOLVERS.fetch_update(Ordering::AcqRel,Ordering::Acquire,|n|(n<LIMIT).then_some(n+1)).is_err(){return Err(denied())}
    let slot=ResolverSlot;
    let (tx,rx)=mpsc::sync_channel(1);
    // Name resolution can be slow. A bounded resolver may finish after a
    // command ends, but it never opens destination connections.
    thread::Builder::new().name("lyra-proxy-dns".into()).spawn(move||{
        let _slot=slot;
        let result=(host.as_str(),port).to_socket_addrs().map(|iter|{
            iter.take(32).filter(|a|match a{SocketAddr::V4(v)=>routable(*v.ip()),_=>false}).take(4).collect::<Vec<_>>()
        });
        let _=tx.send(result);
    })?;
    let deadline=Instant::now()+HANDSHAKE;
    while !stopped(stop)&&Instant::now()<deadline{
        match rx.recv_timeout(WAIT){Ok(result)=>return result,Err(mpsc::RecvTimeoutError::Timeout)=>{},Err(_)=>break}
    }
    Err(denied())
}
struct Pipe{pending:Vec<u8>,eof:bool,closed:bool}
impl Pipe{
    fn new()->Self{Self{pending:Vec::new(),eof:false,closed:false}}
    fn step(&mut self,source:&mut TcpStream,dest:&mut TcpStream)->io::Result<bool>{
        let mut progress=false;
        if !self.pending.is_empty(){
            match dest.write(&self.pending){Ok(0)=>return Err(denied()),Ok(n)=>{self.pending.drain(..n);progress=true},Err(e) if interrupted(&e)=>{},Err(e)=>return Err(e)}
        }
        if !self.eof&&self.pending.is_empty(){
            let mut chunk=[0;16384];
            match source.read(&mut chunk){
                Ok(0)=>{self.eof=true;progress=true},
                Ok(n)=>{self.pending.extend_from_slice(&chunk[..n]);progress=true},
                Err(e) if interrupted(&e)=>{},Err(e)=>return Err(e)
            }
        }
        if self.eof&&self.pending.is_empty()&&!self.closed{let _=dest.shutdown(Shutdown::Write);self.closed=true;}
        Ok(progress)
    }
}
fn relay(mut a:TcpStream,mut b:TcpStream,stop:&AtomicBool)->io::Result<()>{
    a.set_nonblocking(true)?;b.set_nonblocking(true)?;
    let mut ab=Pipe::new();let mut ba=Pipe::new();let mut last=Instant::now();
    while !stopped(stop)&&last.elapsed()<IDLE&&!(ab.closed&&ba.closed){
        let progress=ab.step(&mut a,&mut b)?|ba.step(&mut b,&mut a)?;
        if progress{last=Instant::now()}else{thread::sleep(Duration::from_millis(5))}
    }
    let _=a.shutdown(Shutdown::Both);let _=b.shutdown(Shutdown::Both);Ok(())
}
fn client(mut socket:TcpStream,auth:&str,stop:&AtomicBool)->io::Result<()>{
    socket.set_read_timeout(Some(WAIT))?;socket.set_write_timeout(Some(CONNECT))?;
    let target=read_head(&mut socket,stop).and_then(|head|connect_target(&head,auth));
    let (host,port)=match target{Ok(v)=>v,Err(e)=>{
        let _=socket.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"Lyra\"\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
        return Err(e)
    }};
    let addresses=resolve(host,port,stop)?;
    for address in addresses{
        if stopped(stop){return Err(denied())}
        // Connect only to a numeric address, never resolve the name again.
        if let Ok(remote)=TcpStream::connect_timeout(&address,CONNECT){
            if stopped(stop){return Err(denied())}
            socket.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
            return relay(socket,remote,stop)
        }
    }
    let _=socket.write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    Err(denied())
}
pub(crate) struct Proxy{port:u16,url:String,stop:Arc<AtomicBool>,worker:Option<thread::JoinHandle<()>>}
impl Proxy{
    pub(crate) fn start()->io::Result<Self>{
        let v4=TcpListener::bind((Ipv4Addr::LOCALHOST,0))?;
        let port=v4.local_addr()?.port();
        // Own both loopback families on that port or do not grant the rule.
        let v6=TcpListener::bind((Ipv6Addr::LOCALHOST,port))?;
        v4.set_nonblocking(true)?;v6.set_nonblocking(true)?;
        let mut secret=[0u8;24];getrandom::fill(&mut secret).map_err(|e|io::Error::other(e.to_string()))?;
        let password=secret.iter().map(|b|format!("{b:02x}")).collect::<String>();
        let auth=format!("Basic {}",STANDARD.encode(format!("lyra:{password}")));
        let url=format!("http://lyra:{password}@127.0.0.1:{port}");
        let stop=Arc::new(AtomicBool::new(false));let running=stop.clone();
        let worker=thread::Builder::new().name("lyra-macos-proxy".into()).spawn(move||{
            let mut clients:Vec<thread::JoinHandle<()>>=Vec::new();
            while !stopped(&running){
                let mut i=0;
                while i<clients.len(){if clients[i].is_finished(){let _=clients.swap_remove(i).join();}else{i+=1}}
                for listener in [&v4,&v6]{
                    if clients.len()>=LIMIT{break}
                    if let Ok((socket,_))=listener.accept(){
                        let stop=running.clone();let auth=auth.clone();
                        if let Ok(worker)=thread::Builder::new().name("lyra-proxy-client".into()).spawn(move||{let _=client(socket,&auth,&stop);}){clients.push(worker)}
                    }
                }
                thread::sleep(Duration::from_millis(10));
            }
            // Keep the listening sockets owned until every tunnel is closed.
            for worker in clients{let _=worker.join();}
        })?;
        Ok(Self{port,url,stop,worker:Some(worker)})
    }
    pub(crate) fn port(&self)->u16{self.port}
    pub(crate) fn url(&self)->&str{&self.url}
}
impl Drop for Proxy{fn drop(&mut self){self.stop.store(true,Ordering::Release);if let Some(worker)=self.worker.take(){let _=worker.join();}}}

// Verify the actual Seatbelt operation against two real listeners, not just
// profile syntax. No external traffic or privileged network changes.
pub(crate) fn rule(port:u16)->String{format!("(allow network-outbound (remote tcp \"localhost:{port}\"))")}
pub(crate) fn available()->bool{
    static AVAILABLE:std::sync::OnceLock<bool>=std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(||{
        let probe=||->io::Result<bool>{
            let proxy=Proxy::start()?;
            let denied_listener=TcpListener::bind((Ipv4Addr::LOCALHOST,0))?;
            let bad=denied_listener.local_addr()?.port();
            let profile=format!("(version 1)(deny default)(allow process-exec)(allow process-fork)(allow file-read*)(allow sysctl-read){}",rule(proxy.port()));
            let check=|port:u16|Command::new("/usr/bin/sandbox-exec").arg("-p").arg(&profile)
                .args(["/usr/bin/nc","-z","-G","1","127.0.0.1"]).arg(port.to_string())
                .env_clear().stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
            Ok(check(proxy.port())?.success()&&!check(bad)?.success())
        };
        probe().unwrap_or(false)
    })
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn deny_nonpublic_and_nondirect_default_routes(){
        for ip in ["127.0.0.1","0.1.2.3","10.1.2.3","100.64.1.2","169.254.169.254","172.16.0.1","192.0.2.1","192.168.1.1","198.18.1.1","198.51.100.1","203.0.113.1","224.0.0.1","255.255.255.255"]{assert!(!public_ipv4(ip.parse().unwrap()),"{ip}")}
        assert!(public_ipv4("8.8.8.8".parse().unwrap()));
        let default="destination: default\n gateway: 192.168.1.1\n interface: en0\n flags: <UP,GATEWAY,DONE>";
        assert!(default_public_route(default));
        for change in [default.replace("default","8.8.8.8"),default.replace("en0","utun4"),default.replace("GATEWAY","HOST")]{assert!(!default_public_route(&change))}
    }
    #[test]fn authenticated_connect_only(){
        let auth="Basic abc";
        assert_eq!(connect_target("CONNECT example.com:443 HTTP/1.1\r\nProxy-Authorization: Basic abc\r\n\r\n",auth).unwrap(),("example.com".into(),443));
        for head in ["CONNECT example.com:443 HTTP/1.1\r\n\r\n","CONNECT [::1]:443 HTTP/1.1\r\nProxy-Authorization: Basic abc\r\n\r\n","GET http://example.com/ HTTP/1.1\r\nProxy-Authorization: Basic abc\r\n\r\n","CONNECT a:0 HTTP/1.1\r\nProxy-Authorization: Basic abc\r\n\r\n","CONNECT a:443 HTTP/1.1\r\nProxy-Authorization: Basic abc\r\nProxy-Authorization: Basic abc\r\n\r\n"]{assert!(connect_target(head,auth).is_err())}
    }
}
