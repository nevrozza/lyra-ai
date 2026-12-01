//! Local launcher lifecycle signaling. No HTTP endpoint or remotely callable
//! tool is added to Compute-only. The launcher owns a fresh private directory
//! for each child and may request shutdown by creating its stop marker.
use std::{fs, io::{self, Write}, path::PathBuf, time::Duration};

pub(super) struct Supervisor {
    directory: PathBuf,
}

impl Supervisor {
    pub(super) fn new(directory: PathBuf) -> io::Result<Self> {
        if !directory.is_absolute() {
            return Err(io::Error::other("Supervisor directory must be absolute"));
        }
        let metadata = fs::symlink_metadata(&directory)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(io::Error::other("Invalid local supervisor directory"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
                return Err(io::Error::other("Supervisor directory must be owner-private"));
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other("Supervisor directory is a reparse point"));
            }
        }
        let directory = directory.canonicalize()?;
        let data = crate::data_directory().canonicalize()?;
        let startup = data.join("startup").canonicalize()?;
        if !startup.starts_with(&data) || directory.parent().and_then(|path| path.parent()) != Some(startup.as_path()) {
            return Err(io::Error::other("Supervisor directory must be under the local Lyra startup directory"));
        }
        // Never reuse a previous child's signals.
        for marker in ["ready", "stop", "tunnel-status"] {
            match fs::symlink_metadata(directory.join(marker)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
                Ok(_) => return Err(io::Error::other("Stale supervisor marker; create a fresh launch directory")),
            }
        }
        Ok(Self { directory })
    }

    pub(super) fn ready(&self, compute: bool, port: u16, managed_tunnel: bool) -> io::Result<()> {
        self.check_stop()?;
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        file.write_all(&serde_json::to_vec(&serde_json::json!({
            "pid":std::process::id(), "mode":if compute {"compute"} else {"dashboard"},
            "port":port, "managed_tunnel":managed_tunnel,
        }))?)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(self.directory.join("ready")).map_err(|error| error.error)?;
        Ok(())
    }

    /// Local diagnostic only: a live child does not prove forwarding or
    /// laptop connectivity. Never use this marker for admission decisions.
    pub(super) fn tunnel_status(&self, state: &'static str, attempt: u64) {
        let write = || -> io::Result<()> {
            let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
            file.write_all(&serde_json::to_vec(&serde_json::json!({
                "pid":std::process::id(), "state":state, "attempt":attempt,
            }))?)?;
            file.persist(self.directory.join("tunnel-status")).map_err(|error| error.error)?;
            Ok(())
        };
        if let Err(error) = write() {
            eprintln!("Could not publish local tunnel status: {error}");
        }
    }

    fn check_stop(&self) -> io::Result<()> {
        if !self.directory.is_dir() {
            return Err(io::Error::other("Local supervisor directory disappeared"));
        }
        match fs::symlink_metadata(self.directory.join("stop")) {
            Ok(_) => Err(io::Error::other("Local supervisor requested shutdown")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn wait(supervisor: Option<&Self>) -> io::Result<()> {
        let Some(supervisor) = supervisor else {
            return std::future::pending::<io::Result<()>>().await;
        };
        loop {
            if supervisor.check_stop().is_err() { return Ok(()); }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}
