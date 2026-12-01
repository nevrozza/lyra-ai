//! Stable owner-authorized remote workspace identities. Never interpret
//! remote paths using the compute host's filesystem semantics.
use std::{collections::{BTreeMap, HashSet}, fs, io, path::Path};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct RemoteRoot {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) root: String,
}

pub(super) const PRIMARY: &str = "primary";

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(super) fn validate(roots: &[RemoteRoot]) -> io::Result<()> {
    if roots.is_empty() || roots.len() > 64 {
        return Err(io::Error::other("Expected 1–64 authorized remote workspaces"));
    }
    let mut ids = HashSet::new();
    let mut paths = HashSet::new();
    for root in roots {
        if !valid_id(&root.id) || !ids.insert(&root.id)
            || root.name.trim().is_empty() || root.name.chars().count() > 120 || root.name.chars().any(char::is_control)
            || root.root.is_empty() || root.root.len() > 4096 || root.root.chars().any(char::is_control)
            || !paths.insert(&root.root) {
            return Err(io::Error::other("Invalid or duplicate remote workspace identity"));
        }
    }
    Ok(())
}

pub(super) fn primary(root: String) -> RemoteRoot {
    RemoteRoot { id: PRIMARY.into(), name: "Remote workspace".into(), root }
}

/// A durable project ID -> remote root mapping. Removed roots remain as
/// tombstones, so old chats can never be silently assigned a new directory.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    alias: String,
    roots: BTreeMap<u64, RemoteRoot>,
}

impl Binding {
    fn verify(&self, alias: &str, active: &[RemoteRoot]) -> io::Result<()> {
        // Never rebind even an inactive identity, or reuse its path under
        // a different identity. Both profile setup and startup use this rule.
        if self.alias != alias {
            return Err(io::Error::other("Existing compute device binding changed"));
        }
        for root in active {
            for old in self.roots.values() {
                if (old.id == root.id && old.root != root.root) || (old.root == root.root && old.id != root.id) {
                    return Err(io::Error::other("Remote workspace identity changed; refusing to reassign saved chats"));
                }
            }
        }
        Ok(())
    }
}

pub(super) fn verify_existing(directory: &Path, alias: &str, active: &[RemoteRoot]) -> io::Result<()> {
    validate(active)?;
    let path = directory.join("workspace-bindings.json");
    let binding: Binding = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    binding.verify(alias, active)
}

pub(super) fn reconcile(
    directory: &Path,
    store: &super::projects::Store,
    alias: &str,
    primary_root: &str,
    active: &[RemoteRoot],
) -> io::Result<BTreeMap<u64, RemoteRoot>> {
    validate(active)?;
    let path = directory.join("workspace-bindings.json");
    let legacy = directory.join("binding.json");
    let err = |(_, message): (axum::http::StatusCode, String)| io::Error::other(message);
    let mut binding = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Binding>(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // The original catalog has exactly one folderless project. Its
            // existing immutable binding must match before we adopt its ID.
            let old = match fs::read(&legacy) {
                Ok(bytes) => Some(serde_json::from_slice::<serde_json::Value>(&bytes)?),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            let catalog = store.list().map_err(err)?;
            if old.as_ref().is_some_and(|old| old["alias"] != alias || old["root"] != primary_root)
                || (old.is_none() && !catalog.projects.is_empty()) {
                return Err(io::Error::other("Existing compute workspace binding does not match"));
            }
            let project_id = store.ensure_compute_project().map_err(err)?;
            let primary = active.iter().find(|root| root.id == PRIMARY && root.root == primary_root)
                .ok_or_else(|| io::Error::other("Primary workspace must retain its original root"))?;
            let binding = Binding { alias: alias.into(), roots: BTreeMap::from([(project_id, primary.clone())]) };
            crate::storage::write_json_pretty(&path, &binding)?;
            binding
        }
        Err(error) => return Err(error),
    };
    binding.verify(alias, active)?;
    let catalog = store.list().map_err(err)?;
    if catalog.projects.iter().any(|project| !project.folders.is_empty() || !binding.roots.contains_key(&project.id))
        || binding.roots.keys().any(|id| !catalog.projects.iter().any(|project| project.id == *id)) {
        return Err(io::Error::other("Unmapped or local project in remote catalog; refusing to start"));
    }
    let mut enabled = BTreeMap::new();
    for root in active {
        let id = match binding.roots.iter().find(|(_, old)| old.id == root.id).map(|(id, _)| *id) {
            Some(id) => id,
            None => {
                let id = store.add_compute_project(root.name.clone()).map_err(err)?;
                binding.roots.insert(id, root.clone());
                // Crash between catalog creation and this write is fail-closed
                // on the next startup (unmapped project), not a guessed mapping.
                crate::storage::write_json_pretty(&path, &binding)?;
                id
            }
        };
        enabled.insert(id, root.clone());
    }
    Ok(enabled)
}

/// Paired clients own their manifest. No primary workspace or legacy SSH
/// adoption. A separate catalog directory is selected using the authenticated
/// enrollment ID, never a path supplied by the client.
pub(super) fn reconcile_paired(
    directory: &Path,
    store: &super::projects::Store,
    device: &str,
    active: &[RemoteRoot],
) -> io::Result<BTreeMap<u64, RemoteRoot>> {
    if !active.is_empty() { validate(active)?; }
    let path = directory.join("workspace-bindings.json");
    let err = |(_, message): (axum::http::StatusCode, String)| io::Error::other(message);
    let catalog = store.list().map_err(err)?;
    let mut binding = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Binding>(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound && catalog.projects.is_empty() => {
            let binding = Binding { alias: device.into(), roots: BTreeMap::new() };
            crate::storage::write_json_pretty(&path, &binding)?;
            binding
        }
        Err(error) => return Err(error),
    };
    binding.verify(device, active)?;
    if catalog.projects.iter().any(|project| !project.folders.is_empty() || !binding.roots.contains_key(&project.id))
        || binding.roots.keys().any(|id| !catalog.projects.iter().any(|project| project.id == *id)) {
        return Err(io::Error::other("Unmapped or local project in paired catalog; refusing to start"));
    }
    let mut enabled = BTreeMap::new();
    for root in active {
        let id = match binding.roots.iter().find(|(_, old)| old.id == root.id).map(|(id, _)| *id) {
            Some(id) => id,
            None => {
                let id = store.add_compute_project(root.name.clone()).map_err(err)?;
                binding.roots.insert(id, root.clone());
                crate::storage::write_json_pretty(&path, &binding)?;
                id
            }
        };
        enabled.insert(id, root.clone());
    }
    Ok(enabled)
}
