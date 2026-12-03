//! Compute-side workspace handles. No local workspace execution is hosted here.
use std::{io, time::Duration};
use lyra_protocol::{client_link::{Handle, Outcome, Request as LinkRequest}, workspace_wire::{VERSION, encode_frame}};
use serde_json::{Value, json};

const RPC_TIMEOUT: Duration = Duration::from_secs(30);

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

pub(super) struct Compute {
    pub(super) alias: String,
    pub(super) roots: std::sync::RwLock<std::collections::BTreeMap<u64, lyra_protocol::workspace_manifest::RemoteRoot>>,
    pub(super) link: Handle,
    pub(super) slot: tokio::sync::Mutex<()>,
    pub(super) pi_runtime: super::compute_worker::Runtime,
}

impl Compute {
    pub(super) fn root(&self, id: u64) -> Option<lyra_protocol::workspace_manifest::RemoteRoot> {
        self.roots.read().expect("compute roots").get(&id).cloned()
    }

    pub(super) fn has_root(&self, id: u64) -> bool {
        self.roots.read().expect("compute roots").contains_key(&id)
    }

    pub(super) fn pi_isolation(&self) -> &'static str {
        self.pi_runtime.backend()
    }

    pub(super) async fn connect(&self, project_id: u64, review: bool) -> io::Result<Session> {
        let root = self.root(project_id).ok_or_else(|| invalid("Remote project not authorized"))?;
        let mut session = Session::open_paired(self.link.clone(), &root.id).await?;
        let hello = session.request(json!({"tool":"hello"})).await?;
        validate_hello(&hello)?;
        if hello["workspace"].as_str() != Some(root.root.as_str())
            || !["read","write","edit","mkdir","ls","instructions","status","set_session_mode"]
                .iter().all(|tool| has_capability(&hello, tool)) {
            return Err(invalid("Paired workspace identity or capability mismatch"));
        }
        session.prepare_write = has_capability(&hello, "prepare_write");
        session.client_skills = has_capability(&hello,"load_skill");
        session.client_mcp = !review&&has_capability(&hello,"client_mcp");
        session.native_checks = matches!(hello["sandbox_backend"].as_str(), Some("seatbelt" | "bubblewrap-seccomp"))
            && has_capability(&hello, "run_sandboxed_check");
        session.request(json!({"tool":"set_session_mode","mode":if review { "review" } else { "work" }})).await?;
        if !review && session.native_checks && has_capability(&hello, "run_sandboxed_build") {
            let dirs = hello["sandbox_output_dirs"].as_array().ok_or_else(|| invalid("Missing sandbox output policy"))?;
            if dirs.is_empty() || dirs.len() > 16 || dirs.iter().any(|dir| dir.as_str().is_none_or(|dir| dir.is_empty())) {
                return Err(invalid("Invalid Node sandbox output policy"));
            }
            session.output_dirs = dirs.iter().filter_map(|dir| dir.as_str().map(str::to_owned)).collect();
        }
        Ok(session)
    }
}

/// Deny by default. Checks execute only on the owner-authorized Node.
pub(super) fn permitted_tool(tool: &str, review: bool, native_checks: bool, native_builds: bool) -> bool {
    matches!(tool, "read" | "ls" | "load_skill") || (native_checks && tool == "run_sandboxed_check")
        || (!review && (matches!(tool, "write" | "edit" | "mkdir" | "prepare_write" | "list_mcp_tools" | "call_mcp_tool") || (native_builds && tool == "run_sandboxed_build")))
}

fn has_capability(hello: &Value, capability: &str) -> bool {
    hello["capabilities"].as_array().is_some_and(|caps| caps.iter().any(|cap| cap.as_str() == Some(capability)))
}

fn validate_hello(hello: &Value) -> io::Result<()> {
    if hello["protocol"].as_u64() != Some(VERSION) || hello["terminal"] != false {
        return Err(invalid("Unsupported Node protocol or terminal capability"));
    }
    Ok(())
}

// A Session owns one logical, ordered workspace conversation, not a network connection.
struct PairedSession {
    link: Handle,
    id: u64,
    closed: bool,
}

impl Drop for PairedSession {
    fn drop(&mut self) {
        // The peer must discard a logical session on uncertain teardown.
        if !self.closed { self.link.close(); }
    }
}

pub(super) struct Session {
    transport: PairedSession,
    next_id: u64,
    usable: bool,
    pub(super) native_checks: bool,
    pub(super) prepare_write: bool,
    pub(super) client_skills: bool,
    pub(super) client_mcp:bool,
    pub(super) output_dirs: Vec<String>,
}

impl Session {
    async fn open_paired(link: Handle, project_id: &str) -> io::Result<Self> {
        let reply = link.call(LinkRequest::OpenWorkspace { project_id: project_id.to_owned() }, RPC_TIMEOUT).await?;
        let id = match reply {
            Outcome::Ok(value) => value["session_id"].as_u64().filter(|id| *id != 0),
            Outcome::Error(_) => return Err(invalid("Client rejected workspace admission")),
        };
        let Some(id) = id else {
            link.close();
            return Err(invalid("Invalid paired workspace session identity"));
        };
        Ok(Self {
            transport: PairedSession { link, id, closed: false },
            next_id: 1, usable: true, native_checks: false, prepare_write: false, client_skills:false, client_mcp:false, output_dirs: Vec::new(),
        })
    }

    pub(super) async fn request(&mut self, request: Value) -> io::Result<Value> {
        if !self.usable { return Err(invalid("Node connection is no longer usable")); }
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or_else(|| invalid("Node request ID exhausted"))?;
        let deadline = if (request["tool"] == "run_sandboxed_check" && self.native_checks) || (request["tool"] == "run_sandboxed_build" && !self.output_dirs.is_empty()) || (request["tool"]=="call_mcp_tool"&&self.client_mcp) {
            Duration::from_secs(460)
        } else { RPC_TIMEOUT };
        let envelope = json!({"version": VERSION, "id": id, "request": request});
        encode_frame(&envelope)?;
        // Poison before sending on the paired transport. An uncertain reply
        // is not proof that the operation failed and must never be replayed.
        self.usable = false;
        let paired = &self.transport;
        let reply = match paired.link.call(LinkRequest::Workspace {
            session_id: paired.id, message: envelope,
        }, deadline).await? {
            Outcome::Ok(reply) => reply,
            Outcome::Error(_) => {
                paired.link.close();
                return Err(invalid("Paired workspace session unavailable; inspect state before retrying"));
            }
        };
        if encode_frame(&reply).is_err() || reply["version"].as_u64() != Some(VERSION)
            || reply["id"].as_u64() != Some(id) || reply["ok"].as_bool().is_none() {
            self.transport.link.close();
            return Err(invalid("Invalid workspace reply"));
        }
        self.usable = true;
        if reply["ok"] == true {
            Ok(reply["result"].clone())
        } else {
            Err(io::Error::other(reply["error"].as_str().unwrap_or("Node operation failed")))
        }
    }

    pub(super) fn usable(&self) -> bool { self.usable }

    pub(super) async fn close(mut self) -> io::Result<()> {
        if !self.usable {
            return Err(invalid("Uncertain paired workspace session; connection closed"));
        }
        let paired = &mut self.transport;
        match paired.link.call(LinkRequest::CloseWorkspace { session_id: paired.id }, Duration::from_secs(5)).await? {
            Outcome::Ok(_) => { paired.closed = true; Ok(()) }
            Outcome::Error(_) => Err(invalid("Client could not close workspace session")),
        }
    }
}
