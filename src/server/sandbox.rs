//! Native command confinement, independent of Pi and the transport.
//! A sandbox is a restriction on a command, not a way to grant desktop access.
//! Deliberately no unrestricted fallback. Windows needs a separate backend.
use std::{io, path::{Path, PathBuf}, process::Stdio};
use tokio::process::Command;

fn denied(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message.into())
}

pub(super) fn backend() -> io::Result<&'static str> {
    #[cfg(target_os = "macos")]
    if Path::new("/usr/bin/sandbox-exec").is_file() { return Ok("seatbelt"); }
    #[cfg(target_os = "linux")]
    if Path::new("/usr/bin/bwrap").is_file() { return Ok("bubblewrap"); }
    Err(denied("SANDBOX_UNAVAILABLE: native sandbox not installed or unsupported on this OS"))
}

/// The first policy preserves guarded source changes and read-only review:
/// commands can read the real workspace, use native tools, and write only
/// their private scratch space. Writable source/build roots need an explicit
/// owner policy and coordination with the guarded file/version system.
pub(super) struct Prepared {
    pub(super) command: Command,
    pub(super) workspace: PathBuf,
    pub(super) backend: &'static str,
    // Keep scratch alive until the process and its output collection finish.
    _scratch: tempfile::TempDir,
}

pub(super) fn prepare(workspace: &Path, script: &str) -> io::Result<Prepared> {
    let backend = backend()?;
    if script.trim().is_empty() || script.len() > 4000 || script.contains('\0') {
        return Err(denied("Expected a nonempty native check command (max 4000 bytes)"));
    }
    let workspace = workspace.canonicalize()?;
    if !workspace.is_dir() { return Err(denied("Invalid native sandbox workspace")); }
    // Never use the workspace or a caller-provided TMPDIR to stage the policy.
    let base = std::path::absolute(crate::data_directory().join("native-checks"))?;
    std::fs::create_dir_all(&base)?;
    let base = base.canonicalize()?;
    if crate::run::paths_overlap(&crate::run::path_key(&workspace), &crate::run::path_key(&base)) {
        return Err(denied("Workspace overlaps private sandbox state"));
    }
    let scratch = tempfile::Builder::new().prefix("check-").tempdir_in(&base)?;
    let scratch_path = scratch.path().canonicalize()?;
    let mut command = platform_command(&workspace, &scratch_path, script)?;
    command.current_dir(&workspace).env_clear()
        .env("PATH", "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C").env("LC_ALL", "C")
        .env("HOME", &scratch_path).env("TMPDIR", &scratch_path)
        .env("TMP", &scratch_path).env("TEMP", &scratch_path)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    Ok(Prepared { command, workspace, backend, _scratch: scratch })
}

#[cfg(target_os = "macos")]
fn platform_command(workspace: &Path, scratch: &Path, script: &str) -> io::Result<Command> {
    // Parameter substitution keeps arbitrary filesystem names out of SBPL source.
    // Closed by default: no network or general Mach service access. The native
    // process and descendants inherit Seatbelt. This is intentionally narrower
    // than Codex's complete platform compatibility profile.
    const PROFILE: &str = r#"
(version 1)
(deny default)
(allow process-exec)
(allow process-fork)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow sysctl-read)
(allow file-read-metadata)
(allow file-read*
    (subpath (param "WORKSPACE"))
    (subpath (param "SCRATCH"))
    (subpath "/System")
    (subpath "/usr")
    (subpath "/bin")
    (subpath "/sbin")
    (subpath "/opt/homebrew")
    (subpath "/Library/Developer")
    (subpath "/private/var/db/dyld")
    (literal "/private/etc/localtime")
    (literal "/dev/null")
    (literal "/dev/urandom")
    (literal "/dev/random"))
(allow file-write* (subpath (param "SCRATCH")))
(allow file-write-data (literal "/dev/null"))
"#;
    let parameter = |key: &str, path: &Path| -> io::Result<String> {
        let path = path.to_str().ok_or_else(|| denied("Sandbox path is not UTF-8"))?;
        Ok(format!("{key}={path}"))
    };
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command.arg("-p").arg(PROFILE)
        .arg("-D").arg(parameter("WORKSPACE", workspace)?)
        .arg("-D").arg(parameter("SCRATCH", scratch)?)
        .args(["/bin/sh", "-c", script]);
    Ok(command)
}

#[cfg(target_os = "linux")]
fn platform_command(workspace: &Path, scratch: &Path, script: &str) -> io::Result<Command> {
    // No image, container daemon or copied source. Build a minimal native
    // mount namespace with the real project mounted read-only at /workspace.
    // A private PID namespace contains descendants, and a private network
    // namespace has no access to the host network.
    let mut command = Command::new("/usr/bin/bwrap");
    command.args(["--unshare-all", "--die-with-parent", "--cap-drop", "ALL",
        "--tmpfs", "/", "--proc", "/proc", "--dev", "/dev", "--dir", "/etc"]);
    for path in ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/usr/local"] {
        // /usr/local is already covered by /usr.
        if path != "/usr/local" && Path::new(path).exists() {
            command.args(["--ro-bind", path, path]);
        }
    }
    for path in ["/etc/ld.so.cache", "/etc/ld.so.conf", "/etc/localtime"] {
        if Path::new(path).is_file() { command.args(["--ro-bind", path, path]); }
    }
    command.arg("--ro-bind").arg(workspace).arg("/workspace")
        .arg("--bind").arg(scratch).arg("/scratch")
        .args(["--setenv", "HOME", "/scratch", "--setenv", "TMPDIR", "/scratch",
            "--setenv", "TMP", "/scratch", "--setenv", "TEMP", "/scratch",
            "--chdir", "/workspace", "--", "/bin/sh", "-c", script]);
    Ok(command)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn platform_command(_: &Path, _: &Path, _: &str) -> io::Result<Command> {
    Err(denied("SANDBOX_UNAVAILABLE: native Windows sandbox is not implemented"))
}
