//! Native MXC network permission: offline or ordinary host IP networking.
use mxc_sdk::v1::{NetworkAction,NetworkEgressPolicy,NetworkIngressPolicy,NetworkPolicy};

pub(crate) fn build(enabled:bool)->NetworkPolicy{
    let action=if enabled{NetworkAction::Allow}else{NetworkAction::Deny};
    NetworkPolicy{
        egress:Some(NetworkEgressPolicy{default:Some(action),..Default::default()}),
        ingress:Some(NetworkIngressPolicy{default:Some(action),host_loopback:Some(action)}),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn native_network_permission_controls_both_directions_and_loopback(){
        for enabled in [false,true]{
            let expected=if enabled{NetworkAction::Allow}else{NetworkAction::Deny};
            let policy=build(enabled);
            let ingress=policy.ingress.unwrap();
            assert_eq!(ingress.default,Some(expected));
            assert_eq!(ingress.host_loopback,Some(expected));
            let egress=policy.egress.unwrap();
            assert_eq!(egress.default,Some(expected));
            assert!(egress.allow.is_none()&&egress.deny.is_none());
        }
    }
}
