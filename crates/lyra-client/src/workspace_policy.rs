//! In-memory policy for a locally approved paired workspace.
//! The client supports read-only native checks with one-shot approval only.
//! Persistent output roots and automatic command approval are not granted.
use std::path::PathBuf;

#[derive(Clone)]
pub(super) struct WorkspaceProfile {
    pub(super) root: PathBuf,
    pub(super) native_checks: bool,
}
