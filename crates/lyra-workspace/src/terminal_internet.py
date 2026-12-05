# Trusted Linux network supervisor. No package-manager hooks or HTTP proxy.
# A private user/network namespace receives a kernel firewall BEFORE slirp
# attaches its transport. The workload is not released until both succeed.
import ipaddress, json, os, select, subprocess, sys, time

IP = "/usr/sbin/ip"
NFT = "/usr/sbin/nft"
UNSHARE = "/usr/bin/unshare"
SLIRP = "/usr/bin/slirp4netns"
PYTHON = "/usr/bin/python3"
BWRAP = "/usr/bin/bwrap"
START_TIMEOUT = 15
DENIED = (
    "0.0.0.0/8", "10.0.0.0/8", "100.64.0.0/10", "127.0.0.0/8",
    "169.254.0.0/16", "172.16.0.0/12", "192.0.0.0/24", "192.0.2.0/24",
    "192.88.99.0/24", "192.168.0.0/16", "198.18.0.0/15",
    "198.51.100.0/24", "203.0.113.0/24", "224.0.0.0/4", "240.0.0.0/4",
)

def require_unprivileged_host():
    # slirp4netns --enable-sandbox expects uid/gid 0 inside its target
    # user namespace. Map only the real unprivileged host uid/gid there;
    # namespace root is not host root. Never run this supervisor elevated.
    if (os.getuid() == 0 or os.getgid() == 0 or
            os.getuid() != os.geteuid() or os.getgid() != os.getegid()):
        raise RuntimeError("Internet supervisor requires an unprivileged host identity")

def host_routes():
    # Also deny non-default locally routed networks, including public IPs
    # assigned to a host interface or used on a directly routed LAN.
    raw = subprocess.check_output([IP, "-4", "-j", "route", "show", "table", "all"], timeout=5)
    routes = json.loads(raw)
    if not isinstance(routes, list) or len(routes) > 4096:
        raise RuntimeError("Cannot bound host route table")
    blocked = {ipaddress.IPv4Network(c) for c in DENIED}
    for route in routes:
        dst = route.get("dst", "default")
        if dst == "default":
            continue
        net = ipaddress.IPv4Network(dst, strict=False)
        if net.prefixlen == 0:
            continue
        # A VPN or administrator may route a public network locally.
        # Conservatively deny all explicit host routes, not just RFC1918.
        blocked.add(net)
    return list(ipaddress.collapse_addresses(blocked))

def lan_destination(text):
    if not text:
        return None
    address, port = text.split(":")
    ip = ipaddress.IPv4Address(address)
    port = int(port)
    private = ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")
    if (not any(ip in ipaddress.IPv4Network(net) for net in private)
            or ip in ipaddress.IPv4Network("10.0.2.0/24")
            or not 1 <= port <= 65535):
        raise RuntimeError("Invalid LAN endpoint")
    # Reject host-local, broadcast, gateway-routed and special destinations.
    # This check is repeated for each launch, not merely when settings save.
    routes = json.loads(subprocess.check_output(
        [IP, "-4", "-j", "route", "get", str(ip)], timeout=5))
    if (len(routes) != 1 or routes[0].get("type", "unicast") != "unicast"
            or routes[0].get("dev") in (None, "lo") or "gateway" in routes[0]
            or routes[0].get("prefsrc") == str(ip)):
        raise RuntimeError("LAN endpoint must be a directly routed remote device")
    interfaces = json.loads(subprocess.check_output(
        [IP, "-4", "-j", "addr", "show"], timeout=5))
    for interface in interfaces:
        for info in interface.get("addr_info", []):
            if str(ip) in (info.get("local"), info.get("broadcast")):
                raise RuntimeError("LAN endpoint cannot be a Client or broadcast address")
    return ip, port

def firewall(routes, internet=True, lan=None):
    nets = ", ".join(str(net) for net in routes)
    # IPv4 public TCP/UDP only; IPv6, non-IP and unsolicited input are
    # denied. DNS goes to slirp's dedicated virtual resolver, never the
    # host's arbitrary services. The sandbox's own loopback stays usable.
    # Accept only the exact owner-selected TCP destination before the
    # private-network deny set. Without internet, there is no DNS/public rule.
    allow_lan = "" if lan is None else "ip daddr %s tcp dport %d accept\n" % lan
    allow_dns = "ip daddr 10.0.2.3 udp dport 53 accept\nip daddr 10.0.2.3 tcp dport 53 accept\n" if internet else ""
    allow_public = "ip protocol tcp accept\nip protocol udp accept\n" if internet else ""
    return """
table inet lyra_egress {
    chain input {
        type filter hook input priority 0; policy drop;
        iifname "lo" accept
        ct state established,related accept
    }
    chain output {
        type filter hook output priority 0; policy drop;
        oifname "lo" accept
        """ + allow_lan + allow_dns + """
        ip daddr { """ + nets + """ } drop
        """ + allow_public + """
    }
    chain forward {
        type filter hook forward priority 0; policy drop;
    }
}
"""

# Fixed program passed as an argument, not interpolated into a shell.
# Namespace admin capabilities exist only here. Bubblewrap creates a nested
# user namespace, drops every capability, and applies the terminal seccomp
# program before any project command runs.
INNER = r"""
import os, subprocess, sys
ready, gate, seccomp = map(int, sys.argv[1:4])
rules = sys.argv[4]
command = sys.argv[5:]
subprocess.run(['/usr/sbin/ip','link','set','lo','up'],check=True,timeout=5)
subprocess.run(['/usr/sbin/nft','-f','-'],input=rules.encode('ascii'),check=True,timeout=5)
os.write(ready,b'1')
os.close(ready)
if os.read(gate,1)!=b'1':
    raise SystemExit('Network setup did not complete')
os.close(gate)
os.set_inheritable(seccomp,True)
os.execv('/usr/bin/bwrap',command)
"""

def await_byte(fd, child, deadline):
    while time.monotonic() < deadline:
        if child.poll() is not None:
            raise RuntimeError("Network setup process exited")
        if select.select([fd], [], [], 0.1)[0]:
            if os.read(fd, 1) != b"1":
                raise RuntimeError("Network setup readiness failed")
            return
    raise RuntimeError("Network setup timed out")

def run():
    if len(sys.argv)<4 or sys.argv[1] not in ('0','1'):
        raise RuntimeError('Invalid trusted network mode')
    internet = sys.argv[1]=='1'
    lan = lan_destination(sys.argv[2])
    if not internet and lan is None:
        raise RuntimeError('Empty routed network grant')
    command = sys.argv[3:]
    if not command or command[0] != BWRAP:
        raise RuntimeError("Invalid trusted sandbox command")
    seccomp = int(command[command.index("--seccomp")+1])
    rules = firewall(host_routes(), internet, lan)
    # Exit pipe makes slirp terminate when this supervisor dies, even if
    # the main application is killed. No user-controlled API socket.
    ready_r, ready_w = os.pipe()
    gate_r, gate_w = os.pipe()
    slirp_r, slirp_w = os.pipe()
    exit_r, exit_w = os.pipe()
    fds = {ready_r,ready_w,gate_r,gate_w,slirp_r,slirp_w,exit_r,exit_w}
    def close(fd):
        if fd in fds:
            fds.remove(fd)
            os.close(fd)
    child = helper = None
    try:
        deadline = time.monotonic() + START_TIMEOUT
        child = subprocess.Popen(
            [UNSHARE,"--user","--map-root-user","--net",
             PYTHON,"-I","-S","-c",INNER,str(ready_w),str(gate_r),str(seccomp),rules,*command],
            pass_fds=(ready_w,gate_r,seccomp))
        os.close(seccomp)
        close(ready_w)
        close(gate_r)
        await_byte(ready_r,child,deadline)
        close(ready_r)
        helper = subprocess.Popen(
            [SLIRP,"--configure","--disable-host-loopback","--enable-sandbox",
             "--enable-seccomp","--ready-fd",str(slirp_w),"--exit-fd",str(exit_r),
             str(child.pid),"tap0"],
            stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,
            pass_fds=(slirp_w,exit_r))
        close(slirp_w)
        close(exit_r)
        await_byte(slirp_r,helper,deadline)
        close(slirp_r)
        if child.poll() is not None:
            raise RuntimeError("Sandbox stopped during network setup")
        os.write(gate_w,b"1")
        close(gate_w)
        while child.poll() is None:
            if helper.poll() is not None:
                raise RuntimeError("Sandbox network transport exited")
            time.sleep(0.05)
        return child.returncode
    finally:
        for fd in list(fds):
            close(fd)
        for process in (child,helper):
            if process is not None and process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=1)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()

def probe():
    # Test the real unprivileged namespace creation AND nftables capability.
    # No transport, project, public network request or host firewall mutation.
    rules = firewall(host_routes())
    program = """
import subprocess, sys
subprocess.run(['/usr/sbin/ip','link','set','lo','up'],check=True,timeout=2)
subprocess.run(['/usr/sbin/nft','-f','-'],input=sys.argv[1].encode('ascii'),check=True,timeout=2)
"""
    subprocess.run([UNSHARE,"--user","--map-root-user","--net",
                    PYTHON,"-I","-S","-c",program,rules],check=True,timeout=5)
    return 0

try:
    require_unprivileged_host()
    code=probe() if sys.argv[1:]==["--probe"] else run()
except (OSError,ValueError,RuntimeError,subprocess.SubprocessError) as error:
    print("LYRA_NETWORK_UNAVAILABLE:",error,file=sys.stderr,flush=True)
    code=125
sys.exit(code if code >= 0 else 128-code)
