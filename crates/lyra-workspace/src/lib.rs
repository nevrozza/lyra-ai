//! Shared local workspace primitives; network and project authorization remain with callers.
use std::path::{Path, PathBuf};

pub mod command;
pub mod terminal;
pub mod skills;
pub mod mcp_settings;
pub mod data_paths;
pub mod process_tree;
pub mod pi_runtime;
pub mod pi_process;
pub mod remote_fs;
pub mod sandbox;
#[cfg(all(windows,test))]
mod windows_appcontainer;
#[cfg(all(windows,test))]
mod windows_acl_recovery;
#[cfg(all(windows,test))]
mod windows_stage_plan;
#[cfg(target_os="macos")]
mod macos_proxy;
#[cfg(any(target_os="linux",target_os="macos"))]
mod terminal_port;
pub mod storage;
pub mod write_scope;

pub fn path_key(path: &Path) -> PathBuf {
    // Be conservative on case- and normalization-insensitive volumes.
    let folded = path.to_string_lossy().to_uppercase();
    PathBuf::from(
        icu_normalizer::ComposingNormalizerBorrowed::new_nfc()
            .normalize(&folded)
            .as_ref(),
    )
}

pub fn paths_overlap(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

