//! Local workspace policy shared by legacy Node and the paired client.
use std::{io, path::{Path, PathBuf}};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkspaceProfile {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(default = "enabled_default")]
    pub(super) enabled: bool,
    pub(super) root: PathBuf,
    pub(super) native_checks: bool,
    #[serde(default)]
    pub(super) command_approval: super::node_approval::Mode,
    pub(super) output_dirs: Vec<PathBuf>,
}

fn enabled_default() -> bool { true }

pub(super) fn validate_workspace(root: &Path, native_checks: bool, output_dirs: &[PathBuf]) -> io::Result<PathBuf> {
    let root = super::node::validate_root(root)?;
    if native_checks {
        super::sandbox::Policy::new(&root, output_dirs.to_vec())?;
    } else if !output_dirs.is_empty() {
        return Err(io::Error::other("Output directories require native checks"));
    }
    Ok(root)
}

impl WorkspaceProfile {
    pub(super) fn validate(mut self) -> io::Result<Self> {
        self.root = validate_workspace(&self.root, self.native_checks, &self.output_dirs)?;
        Ok(self)
    }
}

