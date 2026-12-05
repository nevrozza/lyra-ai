//! Owner-selected project permissions, captured with the admission epoch.
use std::path::PathBuf;
use serde::{Deserialize, Serialize};

pub(super) const TERMINAL_DEFAULT_SECS:u64=300;
pub(super) const TERMINAL_LONG_SECS:u64=3600;
pub(super) const TERMINAL_POLL_MAX_MS:u64=30_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub(super) enum TerminalMode {
    Disabled,
    #[default]
    AskUser,
    AskOrchestrator,
    Sandbox,
}
impl TerminalMode {
    pub(super) fn available(self) -> bool {
        matches!(self, Self::AskUser | Self::AskOrchestrator | Self::Sandbox)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Permissions {
    pub(super) terminal: TerminalMode,
    pub(super) file_write: bool,
    pub(super) file_delete: bool,
    pub(super) terminal_root_approved:bool,
    pub(super) terminal_long_commands:bool,
    pub(super) terminal_isolated_network:bool,
    pub(super) terminal_publish_address:Option<std::net::Ipv4Addr>,
    pub(super) terminal_internet:bool,
    pub(super) terminal_lan:Option<std::net::SocketAddrV4>,
}
impl Permissions {
    pub(super) fn terminal_lan(self,review:bool)->Option<std::net::SocketAddrV4>{
        if review||!self.terminal.available()||!lyra_workspace::sandbox::internet_available(){return None}
        self.terminal_lan.filter(|e|lyra_workspace::sandbox::lan_endpoint_valid(*e))
    }
    pub(super) fn terminal_internet_available(self,review:bool)->bool{
        self.terminal.available()&&!review&&self.terminal_internet&&lyra_workspace::sandbox::internet_available()
    }
    pub(super) fn terminal_publish_address(self,review:bool)->Option<std::net::Ipv4Addr>{
        if !self.terminal_network_available(review)||!lyra_workspace::sandbox::publication_available(){return None}
        self.terminal_publish_address.filter(|a|lyra_workspace::sandbox::publication_address_valid(*a))
    }
    pub(super) fn terminal_network_available(self,review:bool)->bool{
        self.terminal.available()&&!review&&self.terminal_isolated_network&&lyra_workspace::sandbox::isolated_network_available()
    }
    pub(super) fn terminal_max_secs(self,review:bool)->u64{
        if self.terminal.available()&&self.terminal_long_commands&&!review{TERMINAL_LONG_SECS}else{TERMINAL_DEFAULT_SECS}
    }
    pub(super) fn terminal_writable(self,review:bool)->bool{
        self.terminal.available()&&!review&&self.file_write&&self.file_delete&&self.terminal_root_approved
    }
    pub(super) fn permits(self, name:&str)->bool {
        match name {
            "write"|"edit"|"mkdir"|"prepare_write"=>self.file_write,
            "delete"=>self.file_write&&self.file_delete,
            // External MCP tools are not confined to the project. They cannot
            // safely be used to circumvent either owner-selected file lock.
            "list_mcp_tools"|"call_mcp_tool"=>self.file_write&&self.file_delete,
            _=>true,
        }
    }
    /// The local OS backend and owner policy, not the inference provider,
    /// determine whether the capability may be advertised. Fail closed.
    pub(super) fn native_backend(self,probe:impl FnOnce()->std::io::Result<&'static str>)->Option<&'static str>{
        if !self.terminal.available(){return None}
        probe().ok()
    }
}
#[derive(Clone, Debug)]
pub(super) struct TerminalScope {
    pub(super) project:String,
    pub(super) group:Option<String>,
    pub(super) task:String,
}
#[derive(Clone)]
pub(super) struct WorkspaceProfile {
    pub(super) root: PathBuf,
    pub(super) permissions: Permissions,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]fn terminal_has_exactly_four_modes_and_no_unconfined_mode(){
        for value in ["disabled","ask_user","ask_orchestrator","sandbox"] {
            let mode:TerminalMode=serde_json::from_value(serde_json::json!(value)).unwrap();
            assert_eq!(mode.available(),value!="disabled");
            assert_eq!(serde_json::to_value(mode).unwrap(),serde_json::json!(value));
        }
        for value in ["full_access","allow_all","unrestricted"] {
            assert!(serde_json::from_value::<TerminalMode>(serde_json::json!(value)).is_err());
        }
    }
    #[test]fn internet_requires_explicit_owner_grant_and_never_review(){
        let mut p=Permissions{terminal:TerminalMode::Sandbox,file_write:true,file_delete:true,terminal_root_approved:true,terminal_long_commands:false,terminal_isolated_network:false,terminal_publish_address:None,terminal_internet:false,terminal_lan:None};
        assert!(!p.terminal_internet_available(false));
        p.terminal_internet=true;
        assert_eq!(p.terminal_internet_available(false),lyra_workspace::sandbox::internet_available());
        assert!(!p.terminal_internet_available(true));
        p.terminal=TerminalMode::Disabled;
        assert!(!p.terminal_internet_available(false));
    }
    #[test]fn long_terminal_grant_is_owner_scoped_and_review_remains_bounded(){
        let mut p=Permissions{terminal:TerminalMode::Sandbox,file_write:true,file_delete:true,terminal_root_approved:true,terminal_long_commands:false,terminal_isolated_network:false,terminal_publish_address:None,terminal_internet:false,terminal_lan:None};
        assert_eq!(p.terminal_max_secs(false),TERMINAL_DEFAULT_SECS);
        p.terminal_long_commands=true;
        for mode in [TerminalMode::AskUser,TerminalMode::AskOrchestrator,TerminalMode::Sandbox]{
            p.terminal=mode;assert_eq!(p.terminal_max_secs(false),TERMINAL_LONG_SECS);
            assert_eq!(p.terminal_max_secs(true),TERMINAL_DEFAULT_SECS);
        }
        p.terminal=TerminalMode::Disabled;
        assert_eq!(p.terminal_max_secs(false),TERMINAL_DEFAULT_SECS);
    }
    #[test]fn terminal_root_scope_requires_all_grants_and_nonreview(){
        let mut p=Permissions{terminal:TerminalMode::Sandbox,file_write:true,file_delete:true,terminal_root_approved:true,terminal_long_commands:false,terminal_isolated_network:false,terminal_publish_address:None,terminal_internet:false,terminal_lan:None};
        assert!(p.terminal_writable(false));assert!(!p.terminal_writable(true));
        p.file_delete=false;assert!(!p.terminal_writable(false));p.file_delete=true;
        p.file_write=false;assert!(!p.terminal_writable(false));p.file_write=true;
        p.terminal_root_approved=false;assert!(!p.terminal_writable(false));p.terminal_root_approved=true;
        p.terminal=TerminalMode::Disabled;assert!(!p.terminal_writable(false));
    }
    #[test]fn terminal_capability_depends_on_owner_and_local_backend_only(){
        for mode in [TerminalMode::Disabled,TerminalMode::AskUser,TerminalMode::AskOrchestrator,TerminalMode::Sandbox]{
            let p=Permissions{terminal:mode,file_write:true,file_delete:true,terminal_root_approved:true,terminal_long_commands:false,terminal_isolated_network:false,terminal_publish_address:None,terminal_internet:false,terminal_lan:None};
            let mut probed=false;
            assert_eq!(p.native_backend(||{probed=true;Ok("local-sandbox")}),mode.available().then_some("local-sandbox"));
            assert_eq!(probed,mode.available());
            assert_eq!(p.native_backend(||Err(std::io::Error::other("no OS sandbox"))),None);
        }
    }
    #[test]fn file_locks_are_independent_but_delete_requires_write(){
        let mut p=Permissions{terminal:TerminalMode::Sandbox,file_write:true,file_delete:false,terminal_root_approved:true,terminal_long_commands:false,terminal_isolated_network:false,terminal_publish_address:None,terminal_internet:false,terminal_lan:None};
        assert!(p.permits("write"));assert!(!p.permits("delete"));assert!(!p.permits("call_mcp_tool"));
        p.file_write=false;p.file_delete=true;
        for tool in ["write","edit","mkdir","prepare_write","delete","call_mcp_tool"]{assert!(!p.permits(tool));}
        assert!(p.permits("read"));assert!(p.permits("ls"));
    }
}
