//! Remaining guard for the retired local agent implementation. Compute no
//! longer installs or starts Pi; the Client owns runtime provisioning.
#[cfg(windows)]
use std::{io, path::Path};

#[cfg(windows)]
pub(super) fn local_command() -> io::Result<tokio::process::Command> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "Pi runs on Lyra Client, not Compute"))
}

/// The guarded local file tools must not write the shared executable tree
/// or its selection, even if an owner registers a broad project folder.
#[cfg(windows)]
pub(super) fn guard_agent_mutation(target: &Path) -> io::Result<()> {
    let data = crate::data_directory().canonicalize()?;
    let parent = data.parent().ok_or_else(|| io::Error::other("Missing Lyra data parent"))?;
    let target = lyra_workspace::path_key(target);
    let runtime = lyra_workspace::path_key(&parent.join("LyraAI-runtime"));
    let selection = lyra_workspace::path_key(&data.join("managed-compute-runtime.json"));
    if target.starts_with(&runtime) || target.starts_with(&selection) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "Pi runtime files and selection are owner-managed"));
    }
    Ok(())
}

