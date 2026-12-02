//! Stable owner-authorized remote workspace identities. Never interpret
//! remote paths using the compute host's filesystem semantics.
use std::{collections::BTreeMap, fs, io, path::Path};
use serde::{Deserialize, Serialize};

use lyra_protocol::workspace_manifest::{RemoteRoot, validate};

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
        // a different identity. The rule also applies across reconnections.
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

/// Paired clients own their manifest. No primary workspace or legacy SSH
/// adoption. A separate catalog directory is selected using the authenticated
/// enrollment ID, never a path supplied by the client.
pub(super) fn reconcile_paired(
    directory: &Path,
    store: &super::projects::Store,
    device: &str,
    active: &[RemoteRoot],
) -> io::Result<BTreeMap<u64, RemoteRoot>> {
    validate(active)?;
    let path = directory.join("workspace-bindings.json");
    let err = |(_, message): (axum::http::StatusCode, String)| io::Error::other(message);
    let binding = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Binding>(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound && store.list().map_err(err)?.projects.is_empty() => {
            let binding = Binding { alias: device.into(), roots: BTreeMap::new() };
            lyra_workspace::storage::write_json_pretty(&path, &binding)?;
            binding
        }
        Err(error) => return Err(error),
    };
    reconcile_binding(&path, store, device, active, binding)
}

/// Read the durable enrollment catalog without reconciling or creating
/// any project. Tombstones are useful for owner-side diagnostics only.
pub(super) fn saved_catalog(directory: &Path, store: &super::projects::Store, device: &str)
    -> io::Result<super::projects::Catalog>
{
    let catalog = store.catalog_summary().map_err(|(_, message)| io::Error::other(message))?;
    let binding = match fs::read(directory.join("workspace-bindings.json")) {
        Ok(bytes) => serde_json::from_slice::<Binding>(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound && catalog.projects.is_empty() => return Ok(catalog),
        Err(error) => return Err(error),
    };
    if binding.alias != device || catalog.projects.iter().any(|p| !p.folders.is_empty() || !binding.roots.contains_key(&p.id)) {
        return Err(io::Error::other("Invalid saved client catalog binding"));
    }
    Ok(catalog)
}

// Never adopt a folder-bearing or unmapped project.
fn reconcile_binding(
    path: &Path,
    store: &super::projects::Store,
    alias: &str,
    active: &[RemoteRoot],
    mut binding: Binding,
) -> io::Result<BTreeMap<u64, RemoteRoot>> {
    binding.verify(alias, active)?;
    let catalog = store.list().map_err(|(_, message)| io::Error::other(message))?;
    if catalog.projects.iter().any(|project| !project.folders.is_empty() || !binding.roots.contains_key(&project.id))
        || binding.roots.keys().any(|id| !catalog.projects.iter().any(|project| project.id == *id)) {
        return Err(io::Error::other("Unmapped or local project in remote catalog; refusing to start"));
    }
    let mut enabled = BTreeMap::new();
    for root in active {
        let id = match binding.roots.iter().find(|(_, old)| old.id == root.id).map(|(id, _)| *id) {
            Some(id) => id,
            None => {
                let id = store.add_compute_project(root.name.clone()).map_err(|(_, message)| io::Error::other(message))?;
                binding.roots.insert(id, root.clone());
                // Crash between catalog creation and this write is fail-closed
                // on the next startup (unmapped project), not a guessed mapping.
                lyra_workspace::storage::write_json_pretty(path, &binding)?;
                id
            }
        };
        enabled.insert(id, root.clone());
    }
    Ok(enabled)
}


#[cfg(test)]
mod saved_catalog_tests {
    use super::*;
    use crate::server::projects::Store;

    #[test]
    fn missing_history_is_empty_without_creating_a_catalog() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("not-created");
        let store = Store::new(directory.clone());
        assert!(saved_catalog(&directory, &store, "device-a").unwrap().projects.is_empty());
        assert!(!directory.exists());
    }

    #[test]
    fn saved_history_refuses_wrong_enrollment_or_unmapped_project() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path();
        let store = Store::new(directory.to_path_buf());
        let binding = Binding { alias: "device-a".into(), roots: BTreeMap::new() };
        lyra_workspace::storage::write_json_pretty(&directory.join("workspace-bindings.json"), &binding).unwrap();
        assert!(saved_catalog(directory, &store, "device-a").is_ok());
        assert!(saved_catalog(directory, &store, "device-b").is_err());
        store.add_compute_project("Unmapped".into()).unwrap();
        assert!(saved_catalog(directory, &store, "device-a").is_err());
    }
}
