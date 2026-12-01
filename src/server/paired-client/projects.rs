//! Owner-selected local project registry for the standalone client. The
//! compute peer can only select a previously approved stable identifier.
use std::{fs, io::{self, Read}, path::{Path, PathBuf}};

use lyra_agent::client_link::Project;
use serde::{Deserialize, Serialize};

use super::{devices::WorkspaceProfile, node, node_approval, remote_fs, remote_workspaces};

const MAX_PROJECTS: usize = 64;
const MAX_RECORD: u64 = 512 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    name: String,
    root: PathBuf,
    identity: String,
    enabled: bool,
    native_checks: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registry {
    entries: Vec<Entry>,
}

pub(super) struct Approved {
    pub(super) project: Project,
    pub(super) profile: WorkspaceProfile,
    pub(super) guard: remote_fs::Root,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn overlap(a: &Path, b: &Path) -> bool {
    crate::run::paths_overlap(&crate::run::path_key(a), &crate::run::path_key(b))
}

fn path(data: &Path) -> PathBuf { data.join("client-projects.json") }

impl Registry {
    pub(super) fn load(data: &Path) -> io::Result<Self> {
        let path = path(data);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_RECORD {
            return Err(invalid("Invalid client project registry"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
                return Err(invalid("Unsafe client project registry permissions"));
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 { return Err(invalid("Client registry is a reparse point")); }
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?.take(MAX_RECORD + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_RECORD { return Err(invalid("Oversized client project registry")); }
        let registry: Self = serde_json::from_slice(&bytes)?;
        registry.validate()?;
        Ok(registry)
    }

    fn validate(&self) -> io::Result<()> {
        if self.entries.len() > MAX_PROJECTS { return Err(invalid("Client project registry is full")); }
        let roots: Vec<_> = self.entries.iter().map(|entry| remote_workspaces::RemoteRoot {
            id: entry.id.clone(), name: entry.name.clone(), root: entry.root.to_string_lossy().into_owned(),
        }).collect();
        if !roots.is_empty() { remote_workspaces::validate(&roots)?; }
        for (index, entry) in self.entries.iter().enumerate() {
            if !entry.root.is_absolute() || entry.root.to_str().is_none() || entry.identity.is_empty()
                || entry.identity.len() > 256 || self.entries[..index].iter().any(|old| overlap(&old.root, &entry.root)) {
                return Err(invalid("Invalid or overlapping registered projects"));
            }
        }
        Ok(())
    }

    fn save(&self, data: &Path) -> io::Result<()> {
        self.validate()?;
        crate::storage::write_json_pretty(&path(data), self)
    }

    pub(super) fn add(&mut self, data: &Path, root: &Path, name: Option<String>, native_checks: bool) -> io::Result<()> {
        let root = node::validate_root(root)?;
        let guard = remote_fs::Root::capture(&root)?;
        let identity = guard.identity()?;
        if native_checks {
            super::sandbox::backend()?;
            super::sandbox::Policy::new(&root, Vec::new())?;
        }
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.root == root) {
            if entry.identity != identity { return Err(invalid("Registered directory was replaced; old project cannot be rebound")); }
            if let Some(name) = name { entry.name = name; }
            entry.enabled = true;
            entry.native_checks = native_checks;
        } else {
            if self.entries.iter().any(|entry| overlap(&entry.root, &root)) {
                return Err(invalid("Choose a non-overlapping dedicated project directory"));
            }
            let mut random = [0u8; 16];
            getrandom::fill(&mut random).map_err(|error| invalid(error.to_string()))?;
            let id = random.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
            let name = name.unwrap_or_else(|| root.file_name().unwrap_or_default().to_string_lossy().into_owned());
            self.entries.push(Entry { id, name, root, identity, enabled: true, native_checks });
        }
        self.save(data)
    }

    pub(super) fn disable(&mut self, data: &Path, id: &str) -> io::Result<()> {
        let entry = self.entries.iter_mut().find(|entry| entry.id == id)
            .ok_or_else(|| invalid("Unknown client project ID"))?;
        // Keep the old binding as a tombstone; never reassign its ID.
        entry.enabled = false;
        self.save(data)
    }

    pub(super) fn view(&self) -> serde_json::Value {
        serde_json::Value::Array(self.entries.iter().map(|entry| serde_json::json!({
            "id": entry.id, "name": entry.name, "root": entry.root,
            "enabled": entry.enabled, "native_checks": entry.native_checks,
        })).collect())
    }

    pub(super) fn approved(&self) -> io::Result<Vec<Approved>> {
        self.entries.iter().filter(|entry| entry.enabled).map(|entry| {
            let root = node::validate_root(&entry.root)?;
            if root != entry.root { return Err(invalid("Registered workspace path changed")); }
            let guard = remote_fs::Root::capture(&root)?;
            if guard.identity()? != entry.identity { return Err(invalid("Registered workspace directory was replaced")); }
            if entry.native_checks {
                super::sandbox::backend()?;
                super::sandbox::Policy::new(&root, Vec::new())?;
            }
            Ok(Approved {
                project: Project {
                    id: entry.id.clone(), name: entry.name.clone(),
                    root: root.to_str().ok_or_else(|| invalid("Workspace path is not UTF-8"))?.to_owned(),
                },
                profile: WorkspaceProfile {
                    id: entry.id.clone(), name: entry.name.clone(), root, enabled: true,
                    native_checks: entry.native_checks, command_approval: node_approval::Mode::Ask, output_dirs: Vec::new(),
                },
                guard,
            })
        }).collect()
    }
}
