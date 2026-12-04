//! Persistent workspace-owner access gate shared by local UI and paired sessions.
//! A session captures one generation before reading policy.
//! Every revocation rotates it, so reopening access cannot revive old sessions.
use std::{fs, io::{self, Read}, path::PathBuf};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

// A failed durable gate write must not permit a reconnect to recapture an
// older generation in this process. Only a successful explicit block repairs it.
static GATE_WRITE_FAILED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct State {
    pub(super) blocked: bool,
    generation: String,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn directory() -> io::Result<PathBuf> {
    let dir = crate::data_directory().join("projects");
    fs::create_dir_all(&dir)?;
    dir.canonicalize()
}

fn new_state(blocked: bool) -> io::Result<State> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|error| invalid(error.to_string()))?;
    Ok(State { blocked, generation: random.iter().map(|b| format!("{b:02x}")).collect() })
}

fn read() -> io::Result<State> {
    let path = directory()?.join("node-access.json");
    let metadata = fs::symlink_metadata(&path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 4096 {
        return Err(invalid("Invalid Node access state"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.nlink() != 1 || metadata.mode() & 0o077 != 0 {
            return Err(invalid("Unsafe Node access state permissions"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 { return Err(invalid("Node access state is a reparse point")); }
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(4097).read_to_end(&mut bytes)?;
    if bytes.len() > 4096 { return Err(invalid("Oversized Node access state")); }
    let state: State = serde_json::from_slice(&bytes)?;
    if state.generation.len() != 32 || !state.generation.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return Err(invalid("Invalid Node access generation"));
    }
    Ok(state)
}

// Serialize only short owner-side state transitions and initial admission,
// never hold this lock while running commands or validating large trees.
fn locked<T>(f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let lock = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(directory()?.join("node-access.lock"))?;
    lock.lock()?;
    f()
}

fn write(state: &State) -> io::Result<()> {
    crate::storage::write_json(&directory()?.join("node-access.json"), state)
}

fn initialize_locked() -> io::Result<State> {
    match read() {
        Ok(state) => Ok(state),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // A genuinely new Client has no project grants to activate.
            // Existing registries (including unreadable ones) retain fail-closed
            // behavior if the gate is missing. Never reopen a saved pause.
            let blocked=match fs::symlink_metadata(directory()?.join("client-projects.json")){
                Err(error) if error.kind()==io::ErrorKind::NotFound=>false,
                _=>true,
            };
            let state = new_state(blocked)?;
            write(&state)?;
            Ok(state)
        }
        Err(error) => Err(error),
    }
}

pub(super) fn status() -> io::Result<State> {
    locked(|| {
        if GATE_WRITE_FAILED.load(Ordering::Acquire) { return Err(invalid("Workspace gate persistence failed; block access explicitly to repair it")); }
        initialize_locked()
    })
}

pub(super) fn set_blocked(blocked: bool) -> io::Result<State> {
    let result=locked(|| {
        if !blocked {
            if GATE_WRITE_FAILED.load(Ordering::Acquire) {return Err(invalid("Block access successfully before reopening"));}
            initialize_locked()?;
        }
        let state = new_state(blocked)?;
        write(&state)?;
        GATE_WRITE_FAILED.store(false,Ordering::Release);
        Ok(state)
    });
    if result.is_err(){GATE_WRITE_FAILED.store(true,Ordering::Release);}
    result
}

/// Before changing the saved policy, permanently invalidate all admitted
/// sessions. Admission takes the same lock before reading its profile; a
/// session that read the older profile cannot capture the newer generation.
pub(super) fn change_policy<T>(change: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    locked(|| {
        let old = initialize_locked()?;
        write(&new_state(old.blocked)?)?;
        change()
    })
}

#[derive(Clone)]
pub(super) struct Admission { generation: String }

impl Admission {
    /// The paired link is allowed to exist with no workspace grant.
    /// Read the blocked flag and generation together, not via two reads.
    pub(super) fn capture_optional() -> io::Result<Option<Self>> {
        let state = status()?;
        Ok((!state.blocked).then(|| Self { generation: state.generation }))
    }

    pub(super) fn check(&self) -> io::Result<()> {
        if GATE_WRITE_FAILED.load(Ordering::Acquire){return Err(invalid("NODE_ACCESS_REVOKED: workspace gate persistence failed"));}
        let state = read()?;
        if state.blocked || state.generation != self.generation {
            return Err(invalid("NODE_ACCESS_REVOKED: workspace owner revoked access or changed policy; reconnect only with owner permission"));
        }
        Ok(())
    }

    pub(super) fn revoked(&self) -> bool { self.check().is_err() }
}
