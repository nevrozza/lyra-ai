//! Stable application data paths, shared for workspace exclusion and startup.
use std::path::PathBuf;

/// Windows applications share a build parent but have independent portable
/// roots. Resolve from the executable, never the current directory or a peer.
#[cfg(windows)]
pub fn windows_build_parent() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let directory = exe.parent().ok_or_else(|| std::io::Error::other("Missing executable parent"))?;
    Ok(build_parent(directory))
}

#[cfg(any(windows, test))]
fn build_parent(directory: &std::path::Path) -> PathBuf {
    // Packaged and launcher-built executables, including Cargo's target triple,
    // release/debug and deps subdirectories.
    for ancestor in directory.ancestors() {
        if ancestor.file_name().and_then(|n| n.to_str()).is_some_and(|n|
            n.eq_ignore_ascii_case("windows-client") || n.eq_ignore_ascii_case("windows-compute")) {
            if let Some(parent) = ancestor.parent() { return parent.to_path_buf(); }
        }
        if ancestor.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("target")) {
            return ancestor.to_path_buf();
        }
    }
    directory.to_path_buf()
}


/// Same path for workspace exclusion and standalone client startup. Do
/// not create the directory merely to validate an workspace root.
pub fn client_data_directory() -> std::io::Result<PathBuf> {
    use std::env;
    let base = if cfg!(windows) {
        {
            #[cfg(windows)]
            { Some(windows_build_parent()?.join("windows-client/data")) }
            #[cfg(not(windows))]
            { unreachable!() }
        }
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
        {
            #[cfg(windows)]
            { windows_build_parent().expect("Cannot resolve Compute executable location").join("windows-compute/data") }
            #[cfg(not(windows))]
            { unreachable!() }
        }
    } else {
        env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
            .unwrap_or_else(env::temp_dir)
            .join("lyra-ai")
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    #[test]
    fn windows_builds_share_parent_not_data() {
        for p in ["repo/target/windows-client/bin", "repo/target/windows-client/rust/x86_64-pc-windows-msvc/release",
                  "repo/target/windows-compute/release", "repo/target/debug/deps"] {
            assert_eq!(build_parent(Path::new(p)), PathBuf::from("repo/target"));
        }
    }
}
