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
    pub(super) file_mutation: bool,
    pub(super) terminal_root_approved:bool,
    pub(super) terminal_long_commands:bool,
    pub(super) terminal_network:bool,
}
impl Permissions {
    pub(super) fn terminal_network_available(self,review:bool)->bool{
        self.terminal.available()&&!review&&self.terminal_network&&lyra_workspace::sandbox::host_network_available()
    }
    pub(super) fn terminal_max_secs(self,review:bool)->u64{
        if self.terminal.available()&&self.terminal_long_commands&&!review{TERMINAL_LONG_SECS}else{TERMINAL_DEFAULT_SECS}
    }
    pub(super) fn terminal_writable(self,review:bool)->bool{
        self.terminal.available()&&!review&&self.file_mutation&&self.terminal_root_approved
    }
    pub(super) fn permits(self, name:&str)->bool {
        match name {
            "write"|"edit"|"mkdir"|"prepare_write"|"delete"=>self.file_mutation,
            // MCP has a separate owner-selected server access policy.
            "list_mcp_tools"|"call_mcp_tool"=>true,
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
        let mut p=Permissions{terminal:TerminalMode::Sandbox,file_mutation:true,terminal_root_approved:true,terminal_long_commands:false,terminal_network:false};
        assert!(!p.terminal_network_available(false));
        p.terminal_network=true;
        assert_eq!(p.terminal_network_available(false),lyra_workspace::sandbox::host_network_available());
        assert!(!p.terminal_network_available(true));
        p.terminal=TerminalMode::Disabled;
        assert!(!p.terminal_network_available(false));
    }
    #[test]fn long_terminal_grant_is_owner_scoped_and_review_remains_bounded(){
        let mut p=Permissions{terminal:TerminalMode::Sandbox,file_mutation:true,terminal_root_approved:true,terminal_long_commands:false,terminal_network:false};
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
        let mut p=Permissions{terminal:TerminalMode::Sandbox,file_mutation:true,terminal_root_approved:true,terminal_long_commands:false,terminal_network:false};
        assert!(p.terminal_writable(false));assert!(!p.terminal_writable(true));
        p.file_mutation=false;assert!(!p.terminal_writable(false));p.file_mutation=true;
        p.terminal_root_approved=false;assert!(!p.terminal_writable(false));p.terminal_root_approved=true;
        p.terminal=TerminalMode::Disabled;assert!(!p.terminal_writable(false));
    }
    #[test]fn terminal_capability_depends_on_owner_and_local_backend_only(){
        for mode in [TerminalMode::Disabled,TerminalMode::AskUser,TerminalMode::AskOrchestrator,TerminalMode::Sandbox]{
            let p=Permissions{terminal:mode,file_mutation:true,terminal_root_approved:true,terminal_long_commands:false,terminal_network:false};
            let mut probed=false;
            assert_eq!(p.native_backend(||{probed=true;Ok("local-sandbox")}),mode.available().then_some("local-sandbox"));
            assert_eq!(probed,mode.available());
            assert_eq!(p.native_backend(||Err(std::io::Error::other("no OS sandbox"))),None);
        }
    }
    #[test]fn file_mutations_share_one_grant(){
        let mut p=Permissions{terminal:TerminalMode::Sandbox,file_mutation:true,terminal_root_approved:true,terminal_long_commands:false,terminal_network:false};
        for tool in ["write","edit","mkdir","prepare_write","delete"]{assert!(p.permits(tool));}
        p.file_mutation=false;
        for tool in ["write","edit","mkdir","prepare_write","delete"]{assert!(!p.permits(tool));}
        assert!(p.permits("read"));assert!(p.permits("ls"));assert!(p.permits("call_mcp_tool"));
    }
}
