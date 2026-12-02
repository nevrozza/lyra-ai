//! Owner-local launcher lifecycle and fixed command signaling. Each child
//! has a fresh private directory. No shell, path, or remote MCP command.
use std::{fs, io::{self, Read, Write}, path::PathBuf, sync::Arc, time::Duration};
use axum::{Json, Router, http::StatusCode, routing::get};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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
        for marker in ["ready", "stop", "request.json", "result.json"] {
            match fs::symlink_metadata(directory.join(marker)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
                Ok(_) => return Err(io::Error::other("Stale supervisor marker; create a fresh launch directory")),
            }
        }
        Ok(Self { directory })
    }

    pub(super) fn ready(&self, mode: &str, port: u16, owner_url: Option<&str>) -> io::Result<()> {
        self.check_stop()?;
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        file.write_all(&serde_json::to_vec(&serde_json::json!({
            "pid":std::process::id(), "mode":mode, "port":port, "owner_url":owner_url,
        }))?)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(self.directory.join("ready")).map_err(|error| error.error)?;
        Ok(())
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

#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Configure { compute: bool, address: String, start_strata: bool },
    Restart,
    Update,
    Logs,
    Quit,
}

fn read_marker(supervisor: &Supervisor, name: &str) -> io::Result<Option<Value>> {
    let path = supervisor.directory.join(name);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > 8192 {
        return Err(io::Error::other("Invalid local launcher marker"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 { return Err(io::Error::other("Invalid launcher reparse point")); }
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(8193).read_to_end(&mut bytes)?;
    if bytes.len() > 8192 { return Err(io::Error::other("Launcher marker too large")); }
    Ok(Some(serde_json::from_slice(&bytes)?))
}

type HttpError = (StatusCode, &'static str);
fn unavailable() -> HttpError { (StatusCode::NOT_FOUND, "Windows launcher is unavailable") }
fn failed(_: io::Error) -> HttpError { (StatusCode::SERVICE_UNAVAILABLE, "Launcher signaling unavailable") }

fn settings(supervisor: Option<Arc<Supervisor>>) -> Result<Json<Value>, HttpError> {
    let supervisor = supervisor.ok_or_else(unavailable)?;
    let settings = read_marker(&supervisor, "settings.json").map_err(failed)?.ok_or_else(unavailable)?;
    let pending = read_marker(&supervisor, "request.json").map_err(failed)?.is_some();
    let result = read_marker(&supervisor, "result.json").map_err(failed)?;
    Ok(Json(json!({"settings": settings, "pending": pending, "result": result})))
}

fn submit(supervisor: Option<Arc<Supervisor>>, action: Action) -> Result<Json<Value>, HttpError> {
    let supervisor = supervisor.ok_or_else(unavailable)?;
    supervisor.check_stop().map_err(failed)?;
    if let Action::Configure { address, .. } = &action {
        if address.len() > 15 { return Err((StatusCode::BAD_REQUEST, "Invalid IPv4 address")); }
    }
    if let Action::Configure { compute: true, address, .. } = &action {
        let ip = address.parse::<std::net::Ipv4Addr>().map_err(|_| (StatusCode::BAD_REQUEST, "Invalid private IPv4 address"))?;
        if ip.to_string() != *address || !(ip.is_private() || ip == std::net::Ipv4Addr::LOCALHOST) {
            return Err((StatusCode::BAD_REQUEST, "Invalid private IPv4 address"));
        }
    }
    let id = lyra_protocol::client_pairing::Token::generate().map_err(failed)?.expose();
    let mut file = tempfile::NamedTempFile::new_in(&supervisor.directory).map_err(failed)?;
    let bytes = serde_json::to_vec(&json!({"id": id, "command": action})).map_err(|_| (StatusCode::BAD_REQUEST, "Invalid launcher command"))?;
    file.write_all(&bytes).map_err(failed)?;
    file.as_file().sync_all().map_err(failed)?;
    file.persist_noclobber(supervisor.directory.join("request.json")).map_err(|error| {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            (StatusCode::CONFLICT, "A launcher request is already pending")
        } else { failed(error.error) }
    })?;
    Ok(Json(json!({"id": id, "accepted": true})))
}

/// Mount only behind the actual loopback owner adapter. The Windows tray
/// validates settings again and requires native confirmation for each action.
pub(super) fn routes<S: Clone + Send + Sync + 'static>(supervisor: Option<Arc<Supervisor>>) -> Router<S> {
    let read = supervisor.clone();
    Router::new().route("/local/launcher", get(move || {
        let read = read.clone();
        async move { settings(read) }
    }).post(move |Json(action): Json<Action>| {
        let supervisor = supervisor.clone();
        async move { submit(supervisor, action) }
    }))
}
