//! Native command confinement, independent of Pi and the transport.
//! A sandbox is a restriction on a command, not a way to grant desktop access.
//! Deliberately no unrestricted fallback. Windows local checks use an explicit Codex adapter.
use std::{fs, io, path::{Component, Path, PathBuf}, process::Stdio};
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

/// Persistent output roots are chosen by the owner at Node startup, not by
/// the agent. The default remains read-only. Only serial Node builds may use
/// these grants; review and ordinary local native checks remain read-only.
#[derive(Clone, Default)]
pub(super) struct Policy {
    roots: Vec<PathBuf>,
    windows: Option<WindowsRunner>,
}

#[derive(Clone)]
struct WindowsRunner {
    executable: PathBuf,
    home: PathBuf,
}

impl WindowsRunner {
    fn new(executable: PathBuf, home: PathBuf) -> io::Result<Self> {
        if !cfg!(windows) { return Err(denied("The Codex Windows sandbox adapter is Windows-only")); }
        if !executable.is_absolute() || !home.is_absolute() {
            return Err(denied("Codex executable and dedicated CODEX_HOME must be absolute"));
        }
        let executable = executable.canonicalize()?;
        let home = home.canonicalize()?;
        if !executable.is_file() || !executable.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe")) || !home.is_dir() {
            return Err(denied("Expected a native Codex .exe and existing dedicated CODEX_HOME"));
        }
        if home.join("auth.json").exists() {
            return Err(denied("Use a dedicated sandbox-only CODEX_HOME without auth.json"));
        }
        Ok(Self { executable, home })
    }

    #[cfg(windows)]
    fn command(&self, workspace: &Path, script: &str) -> io::Result<Command> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        if crate::run::paths_overlap(&crate::run::path_key(workspace), &crate::run::path_key(&self.home))
            || crate::run::path_key(&self.executable).starts_with(crate::run::path_key(workspace))
            || self.home.join("auth.json").exists() {
            return Err(denied("Codex runtime and its credential-free configuration must be outside the workspace"));
        }
        let system = std::env::var_os("SystemRoot").map(PathBuf::from)
            .ok_or_else(|| denied("Missing Windows SystemRoot"))?;
        let shell = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        if !system.is_absolute() || !shell.is_file() { return Err(denied("System PowerShell unavailable")); }
        let encoded = STANDARD.encode(script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        let mut command = Command::new(&self.executable);
        // Current host-selected Codex CLI sandbox subcommand; no model task
        // or dangerous full-access fallback. This built-in profile is only
        // for local checks, not a workspace-only remote read boundary.
        command.args(["-c", r#"windows.sandbox="elevated""#,
            "sandbox", "--permission-profile", ":read-only", "--include-managed-config", "--cd"])
            .arg(workspace).arg("--").arg(shell)
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded]);
        Ok(command)
    }
}

impl Policy {
    pub(super) fn new(workspace: &Path, roots: Vec<PathBuf>) -> io::Result<Self> {
        backend()?;
        if roots.len() > 16 { return Err(denied("At most 16 persistent output roots")); }
        let policy = Self { roots, windows: None };
        policy.resolve(workspace)?;
        Ok(policy)
    }

    pub(super) fn local(windows: Option<(PathBuf, PathBuf)>) -> io::Result<Self> {
        let windows = windows.map(|(exe, home)| WindowsRunner::new(exe, home)).transpose()?;
        let policy = Self { roots: Vec::new(), windows };
        policy.backend()?;
        Ok(policy)
    }

    pub(super) fn backend(&self) -> io::Result<&'static str> {
        if self.windows.is_some() { return Ok("codex-windows-local-read-only"); }
        backend()
    }

    pub(super) fn requires_approval(&self) -> bool { self.windows.is_some() }

    pub(super) fn writable(&self) -> bool { !self.roots.is_empty() }

    pub(super) fn output_dirs(&self) -> &[PathBuf] { &self.roots }

    fn resolve(&self, workspace: &Path) -> io::Result<Vec<PathBuf>> {
        let workspace = workspace.canonicalize()?;
        let mut result = Vec::new();
        for path in &self.roots {
            if path.as_os_str().is_empty() || path.to_str().is_none() || path.components().any(|part| match part {
                Component::Normal(name) => protected(name) || name.to_string_lossy().contains([':', '\\', '\n', '\r', '\0']),
                _ => true,
            }) {
                return Err(denied("Output root must be a relative directory without protected metadata"));
            }
            let target = super::projects::write_scope::resolve(&workspace, path, true)?;
            if !target.is_dir() || !target.starts_with(&workspace) || target == workspace {
                return Err(denied("Output root must be an existing directory strictly inside the workspace"));
            }
            let relative = target.strip_prefix(&workspace).map_err(|_| denied("Output root escaped workspace"))?;
            if relative.components().any(|part| matches!(part, Component::Normal(name) if protected(name))) {
                return Err(denied("Canonical output root crosses protected metadata"));
            }
            if result.iter().any(|other: &PathBuf| crate::run::paths_overlap(&crate::run::path_key(other), &crate::run::path_key(&target))) {
                return Err(denied("Output roots must not overlap"));
            }
            validate_output_tree(&workspace, &target)?;
            result.push(target);
        }
        Ok(result)
    }
}

fn protected(name: &std::ffi::OsStr) -> bool {
    matches!(name.to_string_lossy().to_ascii_lowercase().as_str(),
        ".git" | ".agents" | ".codex" | ".ssh" | ".lyra" | ".hg" | ".svn")
}

fn validate_output_tree(workspace: &Path, root: &Path) -> io::Result<()> {
    inspect_tree(workspace, root, true, || false)
}

/// Native tools can read the entire sandbox-mounted project, not just
/// paths opened through remote_fs::Root. Apply the same existing-alias
/// checks to the readable tree before launching a remote command.
/// Symlinks are not traversed: the OS sandbox still controls their
/// resolved destinations. Output trees retain their stricter policy.
pub(super) fn validate_remote_tree(workspace: &Path, cancelled: impl Fn() -> bool) -> io::Result<()> {
    inspect_tree(workspace, workspace, false, cancelled)
}

fn inspect_tree(workspace: &Path, root: &Path, output: bool, cancelled: impl Fn() -> bool) -> io::Result<()> {
    // Preflight, not a transaction against an independent local writer.
    #[cfg(target_os = "linux")]
    reject_nested_mounts(workspace, root)?;
    let mut pending = vec![root.to_path_buf()];
    let mut entries = 0usize;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    #[cfg(unix)]
    let device = {
        use std::os::unix::fs::MetadataExt;
        let device = fs::metadata(workspace)?.dev();
        if fs::metadata(root)?.dev() != device {
            return Err(denied("Sandbox root is on a different filesystem"));
        }
        device
    };
    #[cfg(not(unix))]
    let _ = workspace;
    let check = || -> io::Result<()> {
        if cancelled() { return Err(denied("NODE_CANCELLED: sandbox tree inspection cancelled")); }
        if !output && std::time::Instant::now() >= deadline {
            return Err(denied("Remote sandbox tree inspection exceeded its time budget"));
        }
        Ok(())
    };
    while let Some(dir) = pending.pop() {
        check()?;
        // Refuse a directory observed to have been replaced with a symlink.
        let directory = fs::symlink_metadata(&dir)?;
        if !directory.is_dir() || directory.file_type().is_symlink() {
            return Err(denied("Sandbox directory changed during inspection"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if directory.dev() != device { return Err(denied("Sandbox mount crossing refused")); }
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            entries += 1;
            if entries > 100_000 { return Err(denied("Sandbox tree exceeds inspection budget")); }
            if entries % 128 == 0 { check()?; }
            let metadata = fs::symlink_metadata(entry.path())?;
            if output && (protected(&entry.file_name()) || metadata.file_type().is_symlink()) {
                return Err(denied("Output tree contains protected metadata or symlinks"));
            }
            if metadata.file_type().is_symlink() { continue; }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if metadata.dev() != device || (metadata.is_file() && metadata.nlink() != 1) {
                    return Err(denied("Sandbox tree contains a mount or hardlink"));
                }
            }
            if metadata.is_dir() { pending.push(entry.path()); }
            else if !metadata.is_file() { return Err(denied("Sandbox tree contains special files")); }
        }
    }
    #[cfg(target_os = "linux")]
    reject_nested_mounts(workspace, root)?;
    check()
}
#[cfg(target_os = "linux")]
pub(super) fn reject_nested_mounts(workspace: &Path, root: &Path) -> io::Result<()> {
    // dev() alone does not detect same-filesystem bind mounts. Mountinfo
    // encodes whitespace and backslashes as octal byte escapes.
    use std::os::unix::ffi::OsStringExt;
    let mountinfo = fs::read("/proc/self/mountinfo")?;
    for line in mountinfo.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
        let field = line.split(|byte| *byte == b' ').nth(4)
            .ok_or_else(|| denied("Could not inspect Linux mount points"))?;
        let mut decoded = Vec::new();
        let mut i = 0;
        while i < field.len() {
            if field[i] == b'\\' {
                if i + 3 >= field.len() || !field[i+1..=i+3].iter().all(|b| (b'0'..=b'7').contains(b)) {
                    return Err(denied("Invalid mountinfo escape"));
                }
                let value = u16::from(field[i+1]-b'0')*64 + u16::from(field[i+2]-b'0')*8 + u16::from(field[i+3]-b'0');
                decoded.push(u8::try_from(value).map_err(|_| denied("Invalid mountinfo byte"))?);
                i += 4;
            } else {
                decoded.push(field[i]);
                i += 1;
            }
        }
        let mount = PathBuf::from(std::ffi::OsString::from_vec(decoded));
        if mount != workspace && (mount.starts_with(root) || (mount.starts_with(workspace) && root.starts_with(&mount))) {
            return Err(denied("Remote path crosses a nested Linux mount"));
        }
    }
    Ok(())
}

pub(super) struct Prepared {
    pub(super) command: Command,
    // Keep scratch alive until the process and its output collection finish.
    _scratch: tempfile::TempDir,
}

pub(super) fn prepare(workspace: &Path, script: &str, policy: &Policy) -> io::Result<Prepared> {
    policy.backend()?;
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
    #[cfg(target_os = "linux")]
    reject_nested_mounts(&workspace, &workspace)?;
    let roots = policy.resolve(&workspace)?;
    #[cfg(windows)]
    debug_assert!(roots.is_empty());
    #[cfg(windows)]
    let mut command = policy.windows.as_ref().ok_or_else(|| denied("SANDBOX_UNAVAILABLE: configure a local Codex Windows backend"))?
        .command(&workspace, script)?;
    #[cfg(not(windows))]
    let mut command = platform_command(&workspace, &scratch_path, script, &roots)?;
    command.current_dir(&workspace).env_clear()
        .env("PATH", "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C").env("LC_ALL", "C")
        .env("HOME", &scratch_path).env("TMPDIR", &scratch_path)
        .env("TMP", &scratch_path).env("TEMP", &scratch_path)
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    if let Some(windows) = &policy.windows {
        // Bootstrap uses the trusted Codex installation, not PATH lookup or
        // project-local executables. No inherited API key or token.
        command.current_dir(&windows.home).env("CODEX_HOME", &windows.home);
        for name in ["SystemRoot", "WINDIR", "SystemDrive", "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "LOCALAPPDATA", "APPDATA", "USERPROFILE"] {
            if let Some(value) = std::env::var_os(name) { command.env(name, value); }
        }
        let system = std::env::var_os("SystemRoot").map(PathBuf::from)
            .ok_or_else(|| denied("Missing Windows SystemRoot"))?;
        command.env("PATH", system.join("System32"))
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    command.process_group(0);
    Ok(Prepared { command, _scratch: scratch })
}

#[cfg(target_os = "macos")]
fn platform_command(workspace: &Path, scratch: &Path, script: &str, roots: &[PathBuf]) -> io::Result<Command> {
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
    // Only numeric parameter names are inserted into the policy text.
    let mut profile = PROFILE.to_owned();
    for index in 0..roots.len() {
        profile.push_str(&format!("\n(allow file-write* (subpath (param \"OUTPUT_{index}\")))\n"));
    }
    profile.push_str("\n(deny file-link)\n");
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command.arg("-p").arg(profile)
        .arg("-D").arg(parameter("WORKSPACE", workspace)?)
        .arg("-D").arg(parameter("SCRATCH", scratch)?);
    for (index, root) in roots.iter().enumerate() {
        command.arg("-D").arg(parameter(&format!("OUTPUT_{index}"), root)?);
    }
    command.args(["/bin/sh", "-c", script]);
    Ok(command)
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
fn platform_command(workspace: &Path, scratch: &Path, script: &str, roots: &[PathBuf]) -> io::Result<Command> {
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
    command.arg("--ro-bind").arg(workspace).arg("/workspace");
    for root in roots {
        let relative = root.strip_prefix(workspace).map_err(|_| denied("Output root escaped workspace"))?;
        command.arg("--bind").arg(root).arg(Path::new("/workspace").join(relative));
    }
    command.arg("--bind").arg(scratch).arg("/scratch")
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
pub(super) fn add_seccomp(command: &mut Command) -> io::Result<()> {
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
fn platform_command(_: &Path, _: &Path, _: &str, _: &[PathBuf]) -> io::Result<Command> {
    Err(denied("SANDBOX_UNAVAILABLE: native sandbox backend is not implemented for this platform"))
}
