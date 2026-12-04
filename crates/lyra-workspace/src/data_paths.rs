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


/// Bundled macOS clients must be opened from their marked portable folder.
#[cfg(target_os = "macos")]
pub fn macos_client_root() -> std::io::Result<PathBuf> {
    use std::{fs, os::unix::fs::MetadataExt};
    let exe = std::env::current_exe()?.canonicalize()?;
    let (root, bundled) = macos_root_for_exe(&exe)?;
    if bundled {
        let root_meta=fs::symlink_metadata(&root)?;
        if !root_meta.is_dir() || root_meta.uid()!=unsafe{libc::geteuid()} || root_meta.mode()&0o077!=0 {
            return Err(std::io::Error::other("Lyra portable folder must be a real owner-private directory"));
        }
        let marker = root.join(".lyra-client-portable");
        let meta = fs::symlink_metadata(&marker).map_err(|_| std::io::Error::other(
            "Keep Lyra Client.app in its generated portable folder; move the whole folder, not only the app"))?;
        if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } ||
            meta.mode() & 0o077 != 0 || meta.nlink() != 1 || meta.len() != 21 ||
            fs::read(&marker)? != b"lyra-client-portable\n" {
            return Err(std::io::Error::other("Invalid Lyra Client portable folder marker"));
        }
    }
    Ok(root)
}

#[cfg(any(target_os = "macos", test))]
fn macos_root_for_exe(exe: &std::path::Path) -> std::io::Result<(PathBuf, bool)> {
    let dir = exe.parent().ok_or_else(|| std::io::Error::other("Missing Client executable parent"))?;
    if dir.file_name().is_some_and(|n| n == "MacOS") {
        let contents = dir.parent().filter(|p| p.file_name().is_some_and(|n| n == "Contents"))
            .ok_or_else(|| std::io::Error::other("Invalid macOS app layout"))?;
        let app = contents.parent().filter(|p| p.extension().is_some_and(|n| n == "app"))
            .ok_or_else(|| std::io::Error::other("Invalid macOS bundle"))?;
        let root = app.parent().ok_or_else(|| std::io::Error::other("Missing macOS portable folder"))?;
        return Ok((root.to_path_buf(), true));
    }
    // Cargo release/debug binaries use the same root as the desktop build.
    for ancestor in dir.ancestors() {
        if ancestor.file_name().is_some_and(|n| n == "macos-client") {
            return Ok((ancestor.to_path_buf(), false));
        }
        if ancestor.file_name().is_some_and(|n| n == "target") {
            return Ok((ancestor.join("macos-client"), false));
        }
    }
    Err(std::io::Error::other("Run the macOS Client from its app bundle or Cargo target directory"))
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
        #[cfg(target_os = "macos")]
        { Some(macos_client_root()?.join("data")) }
        #[cfg(not(target_os = "macos"))]
        { unreachable!() }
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
    fn macos_bundle_and_cargo_use_portable_root() {
        for p in ["/repo/target/macos-client/Lyra Client.app/Contents/MacOS/lyra-client",
                  "/repo/target/macos-client/rust/aarch64-apple-darwin/release/lyra-client",
                  "/repo/target/debug/lyra-client"] {
            assert_eq!(macos_root_for_exe(Path::new(p)).unwrap().0, PathBuf::from("/repo/target/macos-client"));
        }
        let (root,bundled)=macos_root_for_exe(Path::new("/Applications/Lyra/Lyra Client.app/Contents/MacOS/lyra-client")).unwrap();
        assert_eq!(root,PathBuf::from("/Applications/Lyra"));
        assert!(bundled);
        assert!(macos_root_for_exe(Path::new("/usr/local/bin/lyra-client")).is_err());
    }
    #[test]
    fn windows_builds_share_parent_not_data() {
        for p in ["repo/target/windows-client/bin", "repo/target/windows-client/rust/x86_64-pc-windows-msvc/release",
                  "repo/target/windows-compute/release", "repo/target/debug/deps"] {
            assert_eq!(build_parent(Path::new(p)), PathBuf::from("repo/target"));
        }
    }
}
