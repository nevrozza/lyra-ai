//! Native MXC public-only outbound network policy. No host firewall changes.
use std::{collections::BTreeSet, io, net::Ipv4Addr};
use mxc_sdk::v1::{
    NetworkAction, NetworkEgressPolicy, NetworkIngressPolicy, NetworkPeerPolicy,
    NetworkPolicy, NetworkPortPolicy, NetworkProtocol, NetworkRulePolicy,
};
use windows_sys::Win32::{
    NetworkManagement::IpHelper::{FreeMibTable, GetIpForwardTable2, MIB_IPFORWARD_TABLE2},
    Networking::WinSock::AF_INET,
};

// Match the existing Linux public-internet exclusions.
const RESERVED: &[&str] = &[
    "0.0.0.0/8", "10.0.0.0/8", "100.64.0.0/10", "127.0.0.0/8",
    "169.254.0.0/16", "172.16.0.0/12", "192.0.0.0/24", "192.0.2.0/24",
    "192.88.99.0/24", "192.168.0.0/16", "198.18.0.0/15",
    "198.51.100.0/24", "203.0.113.0/24", "224.0.0.0/4", "240.0.0.0/4",
];

struct RouteTable(*mut MIB_IPFORWARD_TABLE2);
impl Drop for RouteTable {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { FreeMibTable(self.0.cast()) };
        }
    }
}

fn host_routes() -> io::Result<BTreeSet<String>> {
    let mut table = RouteTable(std::ptr::null_mut());
    let status = unsafe { GetIpForwardTable2(AF_INET, &mut table.0) };
    if status != 0 { return Err(io::Error::from_raw_os_error(status as i32)); }
    if table.0.is_null() { return Err(io::Error::other("Missing Windows route table")); }
    let count = unsafe { (*table.0).NumEntries } as usize;
    if count == 0 || count > 4096 { return Err(io::Error::other("Cannot bound Windows route table")); }
    // Windows returns a variable-length array starting at Table, including
    // any struct alignment padding. Never dereference a zero-length array.
    let rows = unsafe {
        std::slice::from_raw_parts(std::ptr::addr_of!((*table.0).Table).cast::<windows_sys::Win32::NetworkManagement::IpHelper::MIB_IPFORWARD_ROW2>(), count)
    };
    let mut blocked = BTreeSet::new();
    for row in rows {
        let prefix = &row.DestinationPrefix;
        let length = prefix.PrefixLength;
        if length == 0 { continue; }
        if length > 32 || unsafe { prefix.Prefix.si_family } != AF_INET {
            return Err(io::Error::other("Invalid Windows IPv4 route"));
        }
        let bytes = unsafe { prefix.Prefix.Ipv4.sin_addr.S_un.S_addr }.to_ne_bytes();
        let mask = u32::MAX << (32 - length);
        let address = Ipv4Addr::from(u32::from_be_bytes(bytes) & mask);
        blocked.insert(format!("{address}/{length}"));
    }
    Ok(blocked)
}

fn policy(internet: bool, routes: BTreeSet<String>) -> NetworkPolicy {
    let mut egress = NetworkEgressPolicy { default: Some(NetworkAction::Deny), ..Default::default() };
    if internet {
        let blocked = RESERVED.iter().map(|s| s.to_string()).chain(routes).collect::<BTreeSet<_>>();
        egress.allow = Some(vec![NetworkRulePolicy {
            to: Some(vec![NetworkPeerPolicy::new("0.0.0.0/0")]),
            ports: Some(vec![
                NetworkPortPolicy { protocol: Some(NetworkProtocol::Tcp), ..Default::default() },
                NetworkPortPolicy { protocol: Some(NetworkProtocol::Udp), ..Default::default() },
            ]),
        }]);
        egress.deny = Some(vec![NetworkRulePolicy {
            to: Some(blocked.into_iter().map(NetworkPeerPolicy::new).collect()),
            ports: None,
        }]);
    }
    NetworkPolicy {
        egress: Some(egress),
        ingress: Some(NetworkIngressPolicy {
            default: Some(NetworkAction::Deny),
            host_loopback: Some(NetworkAction::Deny),
        }),
        ..Default::default()
    }
}

pub(crate) fn build(internet: bool) -> io::Result<NetworkPolicy> {
    Ok(policy(internet, if internet { host_routes()? } else { BTreeSet::new() }))
}

pub(crate) fn host_network()->NetworkPolicy{
    NetworkPolicy{
        egress:Some(NetworkEgressPolicy{default:Some(NetworkAction::Allow),..Default::default()}),
        ingress:Some(NetworkIngressPolicy{default:Some(NetworkAction::Allow),host_loopback:Some(NetworkAction::Allow)}),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_policy_has_no_private_ingress_or_ipv6_grant() {
        let offline = policy(false, BTreeSet::new());
        assert!(offline.egress.unwrap().allow.is_none());
        let online = policy(true, BTreeSet::from(["8.8.8.0/24".into()]));
        let ingress = online.ingress.unwrap();
        assert_eq!(ingress.default, Some(NetworkAction::Deny));
        assert_eq!(ingress.host_loopback, Some(NetworkAction::Deny));
        let egress = online.egress.unwrap();
        assert_eq!(egress.default, Some(NetworkAction::Deny));
        let allowed = egress.allow.unwrap();
        assert_eq!(allowed[0].to.as_ref().unwrap()[0].cidr, "0.0.0.0/0");
        assert_eq!(allowed[0].ports.as_ref().unwrap().len(), 2);
        let denied = egress.deny.unwrap();
        let peers = denied[0].to.as_ref().unwrap();
        for expected in RESERVED.iter().copied().chain(["8.8.8.0/24"]) {
            assert!(peers.iter().any(|peer| peer.cidr == expected));
        }
        assert!(denied[0].ports.is_none());
    }
    #[test]
    fn full_host_network_matches_codex_policy(){
        let online=host_network();
        let ingress=online.ingress.unwrap();
        assert_eq!(ingress.default,Some(NetworkAction::Allow));
        assert_eq!(ingress.host_loopback,Some(NetworkAction::Allow));
        assert_eq!(online.egress.unwrap().default,Some(NetworkAction::Allow));
    }
    #[test]
    fn windows_route_snapshot_is_available_without_admin() {
        assert!(host_routes().is_ok());
    }
}
