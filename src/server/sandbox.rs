//! Native command confinement, independent of Pi and the transport.
//! A sandbox is a restriction on a command, not a way to grant desktop access.
//! Deliberately no unrestricted fallback. Windows needs a separate backend.
use std::{io, path::Path, process::Stdio};
use tokio::process::Command;

fn denied(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message.into())
}

pub(super) fn backend() -> io::Result<&'static str> {
    #[cfg(unix)]
    if unsafe { libc::geteuid() } == 0 {
        return Err(denied("SANDBOX_UNAVAILABLE: use an unprivileged workspace account"));
    }
    #[cfg(target_os = "macos")]
    if Path::new("/usr/bin/sandbox-exec").is_file() { return Ok("seatbelt"); }
    #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
    if Path::new("/usr/bin/bwrap").is_file() { return Ok("bubblewrap-seccomp"); }
    Err(denied("SANDBOX_UNAVAILABLE: native sandbox not installed or unsupported on this OS"))
}

/// The first policy preserves guarded source changes and read-only review:
/// commands can read the real workspace, use native tools, and write only
/// their private scratch space. Writable source/build roots need an explicit
/// owner policy and coordination with the guarded file/version system.
pub(super) struct Prepared {
    pub(super) command: Command,
    // Keep scratch alive until the process and its output collection finish.
    _scratch: tempfile::TempDir,
}

pub(super) fn prepare(workspace: &Path, script: &str) -> io::Result<Prepared> {
    backend()?;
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
    Ok(Prepared { command, _scratch: scratch })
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
(deny file-link)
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

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
fn platform_command(workspace: &Path, scratch: &Path, script: &str) -> io::Result<Command> {
    // No image, container daemon or copied source. Build a minimal native
    // mount namespace with the real project mounted read-only at /workspace.
    // A private PID namespace contains descendants, and a private network
    // namespace has no access to the host network.
    let mut command = Command::new("/usr/bin/bwrap");
    command.args(["--unshare-all", "--unshare-user", "--disable-userns", "--die-with-parent", "--new-session", "--cap-drop", "ALL",
        "--proc", "/proc", "--dev", "/dev", "--dir", "/etc", "--dir", "/tmp"]);
    add_seccomp(&mut command)?;
    for path in ["/usr", "/bin", "/sbin", "/lib", "/lib64"] {
        if Path::new(path).exists() {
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

// A network namespace alone does not prevent connecting to pathname Unix
// sockets visible through a bind mount. Apply a native BPF seccomp filter
// before exec. Refuse other architectures/ABIs rather than letting them skip
// the syscall checks. This initial offline policy disallows socket creation
// and connect entirely (local socketpair remains useful for child IPC).
#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
fn add_seccomp(command: &mut Command) -> io::Result<()> {
    use std::{io::{Seek, SeekFrom, Write}, os::fd::AsRawFd};
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xc000003e;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xc00000b7;
    // Linux struct sock_filter: u16 code, u8 jt, u8 jf, u32 k.
    const LD: u16 = 0x20;
    const JEQ: u16 = 0x15;
    const JSET: u16 = 0x45;
    const RET: u16 = 0x06;
    const KILL: u32 = 0x80000000;
    const EPERM: u32 = 0x00050000 | libc::EPERM as u32;
    const ALLOW: u32 = 0x7fff0000;
    let mut filter = Vec::new();
    let mut emit = |code: u16, jt: u8, jf: u8, k: u32| {
        filter.extend_from_slice(&code.to_ne_bytes());
        filter.extend_from_slice(&[jt, jf]);
        filter.extend_from_slice(&k.to_ne_bytes());
    };
    emit(LD, 0, 0, 4); // seccomp_data.arch
    emit(JEQ, 1, 0, ARCH);
    emit(RET, 0, 0, KILL);
    emit(LD, 0, 0, 0); // seccomp_data.nr
    // Reject the x32 ABI and high-bit syscall numbers on supported platforms.
    emit(JSET, 0, 1, 0x40000000);
    emit(RET, 0, 0, KILL);
    #[cfg(target_arch = "x86_64")]
    {
        // Legacy kernels also recognized the x32-specific range without its ABI bit.
        emit(0x35, 0, 2, 512); // JGE
        emit(0x35, 1, 0, 548);
        emit(RET, 0, 0, KILL);
    }
    for syscall in [libc::SYS_socket, libc::SYS_connect, libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter, libc::SYS_io_uring_register, libc::SYS_keyctl,
        libc::SYS_add_key, libc::SYS_request_key, libc::SYS_bpf] {
        emit(JEQ, 0, 1, syscall as u32);
        emit(RET, 0, 0, EPERM);
    }
    emit(RET, 0, 0, ALLOW);
    let mut file = tempfile::tempfile()?;
    file.write_all(&filter)?;
    file.seek(SeekFrom::Start(0))?;
    command.arg("--seccomp").arg(file.as_raw_fd().to_string());
    // Keep ownership in the command closure until spawn. Clear CLOEXEC only
    // in the child; bubblewrap consumes this descriptor during setup.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(file.as_raw_fd(), libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))))]
fn platform_command(_: &Path, _: &Path, _: &str) -> io::Result<Command> {
    Err(denied("SANDBOX_UNAVAILABLE: native sandbox backend is not implemented for this platform"))
}
