//! Stable application data paths, shared for workspace exclusion and startup.
use std::path::PathBuf;

/// Same path for workspace exclusion and standalone client startup. Do
/// not create the directory merely to validate an workspace root.
pub fn client_data_directory() -> std::io::Result<PathBuf> {
    use std::env;
    let base = if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(PathBuf::from).map(|p| p.join("LyraClient"))
    } else if cfg!(target_os = "macos") {
        env::var_os("HOME").map(PathBuf::from).map(|p| p.join("Library/Application Support/LyraClient"))
    } else {
        env::var_os("XDG_DATA_HOME").map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
            .map(|p| p.join("lyra-client"))
    }.ok_or_else(|| std::io::Error::other("Missing owner application data directory"))?;
    if !base.is_absolute() { return Err(std::io::Error::other("Client data directory must be absolute")); }
    Ok(base)
}

pub fn agent_data_directory() -> PathBuf {
    use std::env;

    if cfg!(windows) {
        env::var_os("LOCALAPPDATA")
            .or_else(|| env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(env::temp_dir)
            .join("LyraAI")
    } else {
        env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
            .unwrap_or_else(env::temp_dir)
            .join("lyra-ai")
    }
}

