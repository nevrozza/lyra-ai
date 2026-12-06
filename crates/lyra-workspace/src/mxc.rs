//! Experimental bridge to the separately built native MXC SDK launcher.
//! The caller retains all project, approval, cancellation and log ownership.
use std::{io, path::{Path, PathBuf}, process::Stdio, sync::OnceLock, time::{Duration, Instant}};
use std::os::windows::process::CommandExt;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub(crate) const START_GATE: u8 = 0x4c;
const REQUEST_ENV: &str = "LYRA_MXC_REQUEST";
fn denied(message: &str) -> io::Error { io::Error::new(io::ErrorKind::PermissionDenied, message) }

fn opted_in() -> bool {
    std::env::var_os("LYRA_EXPERIMENTAL_MXC").is_some_and(|v| v == "1")
}

fn runner() -> io::Result<PathBuf> {
    if !opted_in() { return Err(denied("Experimental Windows MXC backend is disabled")); }
    let exe = std::env::current_exe()?.canonicalize()?;
    let dir = exe.parent().ok_or_else(|| denied("Missing Client installation directory"))?;
    let path = dir.join("lyra-mxc-runner.exe");
    let metadata = std::fs::symlink_metadata(&path)?;
    use std::os::windows::fs::MetadataExt;
    if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 || path.canonicalize()? != path {
        return Err(denied("Invalid native MXC launcher installation"));
    }
    Ok(path)
}

fn system_root() -> io::Result<PathBuf> {
    let path = PathBuf::from(std::env::var_os("SystemRoot").ok_or_else(|| denied("Missing SystemRoot"))?);
    if !path.is_absolute() || !path.join("System32").is_dir() { return Err(denied("Invalid SystemRoot")); }
    Ok(path)
}

fn probe(path: &Path, flag: &str) -> io::Result<bool> {
    let system = system_root()?;
    let mut child = std::process::Command::new(path)
        .arg(flag).current_dir(path.parent().ok_or_else(|| denied("Missing launcher directory"))?)
        .env_clear().env("SystemRoot", &system).env("WINDIR", &system)
        .env("PATH", system.join("System32"))
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW).spawn()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.success()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(denied("MXC native availability probe failed or timed out"));
            }
        }
    }
}

pub(crate) fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    let Ok(path) = runner() else { return false };
    *AVAILABLE.get_or_init(|| probe(&path, "--probe").unwrap_or(false))
}

pub(crate) fn internet_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    if !available() { return false; }
    let Ok(path) = runner() else { return false };
    *AVAILABLE.get_or_init(|| probe(&path, "--probe-internet").unwrap_or(false))
}

pub(crate) fn host_network_available()->bool{
    static AVAILABLE:OnceLock<bool>=OnceLock::new();
    if !available(){return false}
    let Ok(path)=runner()else{return false};
    *AVAILABLE.get_or_init(||probe(&path,"--probe-host-network").unwrap_or(false))
}

#[derive(serde::Serialize)]
struct LaunchSpec<'a> {
    roots: Vec<&'a Path>,
    scratch: &'a Path,
    script: &'a str,
    writable: bool,
    timeout_ms: u32,
    internet: bool,
    host_network: bool,
    environment: &'a [(String,String)],
    read_roots: &'a [PathBuf],
    write_roots: &'a [PathBuf],
    private_roots: Vec<PathBuf>,
}

pub(crate) fn command() -> io::Result<tokio::process::Command> {
    if !available() { return Err(denied("Native MXC unavailable")); }
    let mut command = tokio::process::Command::new(runner()?);
    command.arg("--launch");
    Ok(command)
}

pub(crate) fn configure(command: &mut tokio::process::Command, data: &Path, workspace: &Path,
                        extra: &[(String, PathBuf, String)], scratch: &Path, script: &str,
                        writable: bool, internet: bool, host_network:bool, environment: &crate::terminal_environment::Environment) -> io::Result<()> {
    if internet && !internet_available() { return Err(denied("MXC filtered internet unavailable")); }
    if host_network && (internet || !host_network_available()) { return Err(denied("MXC full network unavailable or incompatible")); }
    // Rebuild only the small typed request after prepare's env_clear.
    let path = runner()?;
    let system = system_root()?;
    let install = path.parent().ok_or_else(|| denied("Missing launcher directory"))?;
    let roots = std::iter::once(workspace).chain(extra.iter().map(|(_, p, _)| p.as_path())).collect::<Vec<_>>();
    for root in &roots {
        if crate::paths_overlap(&crate::path_key(root), &crate::path_key(install))
            || crate::paths_overlap(&crate::path_key(root), &crate::path_key(data)) {
            return Err(denied("MXC project overlaps trusted installation or private state"));
        }
    }
    let private_roots = vec![data.canonicalize()?,install.to_path_buf()];
    let encoded = serde_json::to_string(&LaunchSpec { roots, scratch, script, writable, timeout_ms: 3_600_000, internet,host_network,
        environment:&environment.vars,read_roots:&environment.read,write_roots:&environment.write,private_roots })
        .map_err(io::Error::other)?;
    if encoded.encode_utf16().count() > 30_000 { return Err(denied("MXC request exceeds Windows environment limit")); }
    command.current_dir(install).env_clear()
        .env("SystemRoot", &system).env("WINDIR", &system).env("PATH", system.join("System32"))
        .env("TEMP", scratch).env("TMP", scratch).env(REQUEST_ENV, encoded)
        .stdin(Stdio::piped()).creation_flags(CREATE_NO_WINDOW);
    Ok(())
}
