//! Owner-selected project permissions, captured with the admission epoch.
use std::path::PathBuf;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub(super) enum TerminalMode {
    Disabled,
    #[default]
    AskUser,
    AskOrchestrator,
    Sandbox,
    FullAccess,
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
}
impl Permissions {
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
    pub(super) fn without_terminal(mut self)->Self {
        self.terminal=TerminalMode::Disabled;self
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
    #[test]fn file_locks_are_independent_but_delete_requires_write(){
        let mut p=Permissions{terminal:TerminalMode::Sandbox,file_write:true,file_delete:false};
        assert!(p.permits("write"));assert!(!p.permits("delete"));assert!(!p.permits("call_mcp_tool"));
        p.file_write=false;p.file_delete=true;
        for tool in ["write","edit","mkdir","prepare_write","delete","call_mcp_tool"]{assert!(!p.permits(tool));}
        assert!(p.permits("read"));assert!(p.permits("ls"));
    }
}
