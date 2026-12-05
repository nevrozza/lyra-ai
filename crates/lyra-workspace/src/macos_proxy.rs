//! Command-scoped, authenticated TCP CONNECT broker for macOS.
//! Seatbelt grants only the broker's loopback TCP port, never direct network.
use std::{io::{self,Read,Write},net::{Ipv4Addr,Ipv6Addr,SocketAddr,SocketAddrV4,Shutdown,TcpListener,TcpStream,ToSocketAddrs},process::{Command,Stdio},sync::{Arc,mpsc,atomic::{AtomicBool,AtomicUsize,Ordering}},thread,time::{Duration,Instant}};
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
// An explicit LAN grant is numeric, TCP-only and must refer to a directly
// attached remote peer. Reject local addresses on every interface, not just
// the interface selected by the route table. No DNS aliases for LAN.
#[derive(Clone,Copy,Debug)]
struct Interface {
    ip:Ipv4Addr, mask:Ipv4Addr, up:bool, broadcast:bool,
}
fn on_link_peer(peer:Ipv4Addr,interfaces:&[Interface])->bool{
    if interfaces.iter().any(|i|i.ip==peer){return false}
    let peer=u32::from(peer);
    interfaces.iter().any(|i|{
        if !i.up||!i.broadcast{return false}
        let mask=u32::from(i.mask);
        let bits=mask.count_ones();
        if !(1..=30).contains(&bits)||mask!=u32::MAX<<(32-bits){return false}
        let network=u32::from(i.ip)&mask;
        peer&mask==network&&peer!=network&&peer!=(network|!mask)
    })
}
fn physical_interface(name:&str)->bool{
    name.strip_prefix("en").is_some_and(|n|!n.is_empty()&&n.bytes().all(|b|b.is_ascii_digit()))
}
fn direct_route(output:&str)->Option<&str>{
    let field=|key:&str|output.lines().find_map(|line|line.trim().strip_prefix(key).map(str::trim));
    let name=field("interface:").filter(|n|physical_interface(n))?;
    let flags=field("flags:")?.trim_matches(['<','>']).split(',').collect::<Vec<_>>();
    if !flags.contains(&"UP")||flags.iter().any(|f|matches!(*f,"GATEWAY"|"LOCAL"|"BROADCAST"|"REJECT"|"BLACKHOLE"|"MULTICAST")){return None}
    // A cached on-link route can have a link-layer gateway, but never an
    // IPv4 gateway. getifaddrs below independently checks the subnet.
    if field("gateway:").is_some_and(|g|g.parse::<Ipv4Addr>().is_ok()){return None}
    Some(name)
}
fn lan_routable(endpoint:SocketAddrV4)->bool{
    if !crate::sandbox::lan_endpoint_valid(endpoint){return false}
    let Ok(route)=Command::new("/sbin/route").args(["-n","get","-inet"]).arg(endpoint.ip().to_string())
        .env_clear().env("LC_ALL","C").stdin(Stdio::null()).stderr(Stdio::null()).output() else{return false};
    if !route.status.success()||route.stdout.len()>8192{return false}
    let Ok(output)=std::str::from_utf8(&route.stdout) else{return false};
    let Some(name)=direct_route(output) else{return false};
    let mut list=std::ptr::null_mut();
    if unsafe{libc::getifaddrs(&mut list)}!=0{return false}
    struct List(*mut libc::ifaddrs);
    impl Drop for List{fn drop(&mut self){unsafe{libc::freeifaddrs(self.0)}}}
    let _list=List(list);
    let mut cursor=list;
    let mut interfaces=Vec::new();
    let mut local=false;
    while !cursor.is_null(){
        let i=unsafe{&*cursor};
        cursor=i.ifa_next;
        let addr=|p:*const libc::sockaddr|->Option<Ipv4Addr>{
            if p.is_null()||unsafe{(*p).sa_family} as i32!=libc::AF_INET{return None}
            let ip=unsafe{(*(p.cast::<libc::sockaddr_in>())).sin_addr.s_addr};
            Some(Ipv4Addr::from(ip.to_ne_bytes()))
        };
        let Some(ip)=addr(i.ifa_addr) else{continue};
        if ip==*endpoint.ip(){local=true;}
        if i.ifa_name.is_null()||unsafe{std::ffi::CStr::from_ptr(i.ifa_name)}.to_bytes()!=name.as_bytes(){continue}
        let Some(mask)=addr(i.ifa_netmask) else{continue};
        let flags=i.ifa_flags as i32;
        interfaces.push(Interface{ip,mask,up:flags&libc::IFF_UP!=0&&flags&libc::IFF_LOOPBACK==0,broadcast:flags&libc::IFF_BROADCAST!=0&&flags&libc::IFF_POINTOPOINT==0});
    }
    !local&&on_link_peer(*endpoint.ip(),&interfaces)
}
#[derive(Clone,Copy)]
struct Scope{internet:bool,lan:Option<SocketAddrV4>}
impl Scope{
    fn exact_lan(self,host:&str,port:u16)->Option<SocketAddrV4>{
        let ip=host.parse::<Ipv4Addr>().ok()?;
        self.lan.filter(|e|*e==SocketAddrV4::new(ip,port))
    }
    fn addresses(self,host:String,port:u16,stop:&AtomicBool)->io::Result<Vec<SocketAddr>>{
        if let Some(endpoint)=self.exact_lan(&host,port){
            if lan_routable(endpoint){return Ok(vec![SocketAddr::V4(endpoint)])}
            return Ok(Vec::new())
        }
        // LAN-only mode does not even resolve an unapproved hostname.
        if !self.internet{return Ok(Vec::new())}
        resolve(host,port,stop)
    }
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
fn client(mut socket:TcpStream,auth:&str,stop:&AtomicBool,scope:Scope)->io::Result<()>{
    socket.set_read_timeout(Some(WAIT))?;socket.set_write_timeout(Some(CONNECT))?;
    let target=read_head(&mut socket,stop).and_then(|head|connect_target(&head,auth));
    let (host,port)=match target{Ok(v)=>v,Err(e)=>{
        let _=socket.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"Lyra\"\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
        return Err(e)
    }};
    let addresses=scope.addresses(host,port,stop)?;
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
    pub(crate) fn start(internet:bool,lan:Option<SocketAddrV4>)->io::Result<Self>{
        if !internet&&lan.is_none(){return Err(denied())}
        if lan.is_some_and(|endpoint|!lan_routable(endpoint)){return Err(io::Error::new(io::ErrorKind::PermissionDenied,"LAN endpoint is not a directly attached remote IPv4 peer"))}
        Self::start_scoped(Scope{internet,lan})
    }
    fn start_scoped(scope:Scope)->io::Result<Self>{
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
                        if let Ok(worker)=thread::Builder::new().name("lyra-proxy-client".into()).spawn(move||{let _=client(socket,&auth,&stop,scope);}){clients.push(worker)}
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
            let proxy=Proxy::start(true,None)?;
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
    #[test]fn exact_lan_grant_and_on_link_validation(){
        let scope=Scope{internet:false,lan:Some("192.168.10.42:5432".parse().unwrap())};
        assert_eq!(scope.exact_lan("192.168.10.42",5432),scope.lan);
        for (host,port) in [("192.168.10.42",5433),("192.168.10.43",5432),("localhost",5432),("example.com",443),("127.0.0.1",5432)]{
            assert!(scope.exact_lan(host,port).is_none());
            assert!(scope.addresses(host.into(),port,&AtomicBool::new(false)).unwrap().is_empty());
        }
        let interface=Interface{ip:"192.168.10.2".parse().unwrap(),mask:"255.255.255.0".parse().unwrap(),up:true,broadcast:true};
        assert!(on_link_peer("192.168.10.42".parse().unwrap(),&[interface]));
        for ip in ["192.168.10.0","192.168.10.2","192.168.10.255","192.168.11.42"]{assert!(!on_link_peer(ip.parse().unwrap(),&[interface]));}
        assert!(!on_link_peer("192.168.10.42".parse().unwrap(),&[Interface{up:false,..interface}]));
        let route="interface: en0\n flags: <UP,HOST,DONE>\n gateway: link#4";
        assert_eq!(direct_route(route),Some("en0"));
        for bad in [route.replace("en0","lo0"),route.replace("en0","utun2"),route.replace("HOST","GATEWAY"),route.replace("HOST","LOCAL"),route.replace("link#4","192.168.10.1")]{assert_eq!(direct_route(&bad),None);}
        assert!(!lan_routable("127.0.0.1:5432".parse().unwrap()));
    }
    #[test]fn lan_only_broker_denies_unapproved_destinations_before_connect(){
        let proxy=Proxy::start_scoped(Scope{internet:false,lan:Some("192.168.10.42:5432".parse().unwrap())}).unwrap();
        let creds=proxy.url().strip_prefix("http://").unwrap().split_once('@').unwrap().0;
        let auth=STANDARD.encode(creds);
        let host=TcpListener::bind((Ipv4Addr::LOCALHOST,0)).unwrap();
        let port=host.local_addr().unwrap().port();
        for target in [format!("127.0.0.1:{port}"),"192.168.10.42:5433".to_owned(),"registry.npmjs.org:443".to_owned()]{
            let mut socket=TcpStream::connect((Ipv4Addr::LOCALHOST,proxy.port())).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            write!(socket,"CONNECT {target} HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n").unwrap();
            let response=read_head(&mut socket,&AtomicBool::new(false)).unwrap();
            assert!(response.starts_with("HTTP/1.1 403"),"{response}");
        }
        host.set_nonblocking(true).unwrap();
        assert!(matches!(host.accept(),Err(e) if e.kind()==io::ErrorKind::WouldBlock));
    }
    #[test]fn authenticated_connect_only(){
        let auth="Basic abc";
        assert_eq!(connect_target("CONNECT example.com:443 HTTP/1.1\r\nProxy-Authorization: Basic abc\r\n\r\n",auth).unwrap(),("example.com".into(),443));
        for head in ["CONNECT example.com:443 HTTP/1.1\r\n\r\n","CONNECT [::1]:443 HTTP/1.1\r\nProxy-Authorization: Basic abc\r\n\r\n","GET http://example.com/ HTTP/1.1\r\nProxy-Authorization: Basic abc\r\n\r\n","CONNECT a:0 HTTP/1.1\r\nProxy-Authorization: Basic abc\r\n\r\n","CONNECT a:443 HTTP/1.1\r\nProxy-Authorization: Basic abc\r\nProxy-Authorization: Basic abc\r\n\r\n"]{assert!(connect_target(head,auth).is_err())}
    }
}
