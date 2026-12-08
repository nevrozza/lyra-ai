//! Shared OS-confined Pi runtime for Client and Compute. The owning Rust
//! process supplies inference and workspace capabilities through private RPC.
use std::{fs, io::{self, BufRead, BufReader, Read, Write}, path::{Component, Path, PathBuf}, process::Stdio};
use tokio::process::{Child, Command};

#[cfg(windows)]
#[path = "pi-runtime/windows.rs"]
mod windows;

pub const PRELOAD: &str = include_str!("pi-runtime/inference.cjs");
const IMAGE_HELPER: &str = concat!(include_str!("pi-runtime/guarded-images.ts"), "\n", include_str!("pi-runtime/image-helper.mjs"));
pub const COMMAND_EXTENSION: &str = concat!(include_str!("pi-runtime/guarded-images.ts"), "\n", include_str!("pi-runtime/conversation-context.ts"), "\n", include_str!("pi-runtime/pi-extension.ts"));
pub const PROVIDER_REQUEST: &str = include_str!("pi-runtime/provider-request.ts");
pub const CODE_MODE_GUIDANCE: &str = include_str!("pi-runtime/codemode-guidance.ts");

const HISTORY_LIMIT: u64 = 256 * 1024 * 1024;
// Node's old-generation heap cap is not a total process memory limit.
// The Windows job independently limits total committed worker memory.
#[cfg(windows)]
const WINDOWS_JOB_MEMORY_LIMIT: u64 = 4 * 1024 * 1024 * 1024;
const NODE_OLD_SPACE_MIB: &str = "--max-old-space-size=2048";

fn denied(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message.into())
}

pub struct Runtime {
    root: PathBuf,
    node: PathBuf,
    entry: PathBuf,
}

impl Runtime {
    /// Owner-local launch: same validated binaries as Compute, without the
    /// protected-run preload or AppContainer environment and permissions.
    #[cfg(windows)]
    pub fn local_command(&self) -> Command {
        let mut command = Command::new(&self.node);
        command.arg(&self.entry);
        command
    }

    pub fn backend(&self) -> &'static str {
        if cfg!(windows) { "appcontainer" }
        else if cfg!(target_os = "macos") { "seatbelt" }
        else { "bubblewrap-seccomp" }
    }

    pub fn new(root: PathBuf, entry: PathBuf, private_data: &Path) -> io::Result<Self> {
        Self::open(root,entry,private_data,None)
    }

    /// A separately provisioned Node release under the same reserved runtime base.
    /// No arbitrary external executable or symlink is accepted.
    pub fn new_managed(root: PathBuf, entry: PathBuf, private_data: &Path, version: &str) -> io::Result<Self> {
        let parts:Vec<_>=version.split('.').collect();
        if version.len()>32||parts.len()!=3||!parts.iter().all(|p|!p.is_empty()&&p.bytes().all(|b|b.is_ascii_digit())){return Err(denied("Invalid managed Node release"));}
        Self::open(root,entry,private_data,Some(version))
    }

    fn open(root: PathBuf, entry: PathBuf, private_data: &Path, version: Option<&str>) -> io::Result<Self> {
        if !root.is_absolute() || entry.as_os_str().is_empty()
            || entry.components().any(|part| !matches!(part, Component::Normal(_))) {
            return Err(denied("Use an absolute trusted Pi runtime directory and a relative CLI entry path"));
        }
        let root = root.canonicalize()?;
        let node = if let Some(version)=version {
            let base=root.parent().ok_or_else(||denied("Missing runtime base"))?;
            let managed=base.join("node");
            let release=managed.join(version);
            let bin=if cfg!(windows){release.clone()}else{release.join("bin")};
            let file=bin.join(if cfg!(windows){"node.exe"}else{"node"});
            for path in [&managed,&release,&bin,&file] {
                let meta=fs::symlink_metadata(path)?;
                if meta.file_type().is_symlink()||path.canonicalize()?!=*path {
                    return Err(denied("Managed Node path redirected"));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if meta.uid()!=unsafe{libc::geteuid()}||meta.mode()&0o022!=0{return Err(denied("Managed Node path is not owner-controlled"));}
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes()&0x400!=0{return Err(denied("Managed Node reparse point refused"));}
                }
            }
            file
        }else{root.join(if cfg!(windows){"node.exe"}else{"node"}).canonicalize()?};
        let entry = root.join(entry).canonicalize()?;
        if !root.is_dir() || !node.is_file() || !entry.is_file()
            || (version.is_none()&&!node.starts_with(&root)) || !entry.starts_with(&root) {
            return Err(denied("Node executable and Pi CLI must be contained in the trusted runtime"));
        }
        let data = std::path::absolute(private_data)?;
        fs::create_dir_all(&data)?;
        let data = data.canonicalize()?;
        if crate::paths_overlap(&crate::path_key(&root), &crate::path_key(&data)) || crate::paths_overlap(&crate::path_key(&node), &crate::path_key(&data)) {
            return Err(denied("Pi runtime must be separate from Lyra private data"));
        }
        #[cfg(unix)]
        if unsafe { libc::geteuid() } == 0 { return Err(denied("Protected Pi requires a non-root account")); }
        #[cfg(target_os = "macos")]
        if !Path::new("/usr/bin/sandbox-exec").is_file() { return Err(denied("Seatbelt unavailable")); }
        #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
        if !Path::new("/usr/bin/bwrap").is_file() { return Err(denied("Bubblewrap unavailable")); }
        #[cfg(not(any(windows, target_os = "macos", all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))))]
        return Err(denied("Protected Pi is unavailable on this platform"));
        Ok(Self { root, node, entry })
    }
}

/// A fresh run directory contains only this chat's staged history, generated
/// Pi configuration, trusted extension and broker preload. Never grant the
/// worker access to the actual catalog, token, SSH config or other sessions.
pub struct Run<'a> {
    runtime: &'a Runtime,
    stage: PathBuf,
    preload: PathBuf,
    session: Option<Session>,
}

struct Session {
    original: PathBuf,
    staged: PathBuf,
    before: Option<ring::digest::Digest>,
    baseline: Option<ring::digest::Digest>,
}

impl<'a> Run<'a> {
    pub fn new(runtime: &'a Runtime, stage: &Path, cwd: &Path, history: Option<&Path>) -> io::Result<Self> {
        let stage = stage.canonicalize()?;
        let actual_cwd = cwd.canonicalize()?;
        if !actual_cwd.is_dir() || !actual_cwd.starts_with(&stage) {
            return Err(denied("Protected Pi working directory is outside its run"));
        }
        if crate::paths_overlap(&crate::path_key(&stage), &crate::path_key(&runtime.root)) {
            return Err(denied("Protected run overlaps trusted Pi runtime"));
        }
        let preload = stage.join("inference.cjs");
        fs::write(&preload, PRELOAD)?;
        let home = stage.join("home");
        fs::create_dir(&home)?;
        fs::create_dir(home.join("tmp"))?;
        let session = history.map(|original| -> io::Result<Session> {
            let staged = stage.join("chat.jsonl");
            let (before, baseline) = match open_regular(original)? {
                Some(source) => {
                    let mut target = fs::File::create(&staged)?;
                    let (before, baseline) = copy_history(source, &mut target, Some(cwd))?;
                    (Some(before), Some(baseline))
                }
                None => (None, None),
            };
            Ok(Session { original: original.to_path_buf(), staged, before, baseline })
        }).transpose()?;
        Ok(Self { runtime, stage, preload, session })
    }

    pub fn session(&self) -> Option<&Path> {
        self.session.as_ref().map(|session| session.staged.as_path())
    }

    fn node_command(&self) -> Command {
        let mut command = Command::new(&self.runtime.node);
        command.env_clear().arg(NODE_OLD_SPACE_MIB);
        // AppContainer can open the staged preload and trusted runtime files,
        // but need not have metadata access to every ancestor (e.g. C:\\).
        // Avoid Node's loader realpath walk for both --require and the CLI.
        // Keep OS confinement and the existing filesystem ACLs unchanged.
        #[cfg(windows)]
        command.args(["--preserve-symlinks", "--preserve-symlinks-main"]);
        let home = self.stage.join("home");
        let tmp = home.join("tmp");
        command.env("HOME", &home).env("USERPROFILE", &home)
            .env("XDG_CONFIG_HOME", &home).env("XDG_DATA_HOME", &home)
            .env("APPDATA", &home).env("LOCALAPPDATA", &home)
            .env("TMPDIR", &tmp).env("TEMP", &tmp).env("TMP", &tmp)
            .env("LANG", "C.UTF-8").env("NO_COLOR", "1")
            .env("PATH", &self.runtime.root);
        #[cfg(windows)]
        for name in ["SystemRoot", "WINDIR", "SystemDrive"] {
            if let Some(value) = std::env::var_os(name) { command.env(name, value); }
        }
        command
    }

    /// Fixed startup probe, using the same protected launcher without loading Pi.
    pub fn version_probe(&self) -> Command {
        let mut command=self.node_command();
        command.arg("--version");
        command
    }

    pub fn command(&self) -> Command {
        let mut command=self.node_command();
        command.arg("--require").arg(&self.preload).arg(&self.runtime.entry);
        command
    }

    /// One fixed, confined image preparation process. Input/output are
    /// private stage files; the caller cannot supply a script or module path.
    pub fn spawn_image_helper(&self) -> io::Result<Child> {
        let script=self.stage.join("image-helper.mjs");
        fs::write(&script,IMAGE_HELPER)?;
        let mut command=self.node_command();
        command.arg(&script).arg(&self.runtime.entry).current_dir(&self.stage);
        self.spawn(&command)
    }

    pub fn spawn(&self, command: &Command) -> io::Result<Child> {
        // Only launch the trusted Node executable with a fixed CLI/preload.
        // On unsupported or failed OS setup, there is no raw Pi fallback.
        #[cfg(windows)]
        let mut wrapped = windows::wrap(&self.stage, command)?;
        #[cfg(target_os = "macos")]
        let mut wrapped = self.seatbelt(command)?;
        #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
        let mut wrapped = self.bubblewrap(command)?;
        #[cfg(not(any(windows, target_os = "macos", all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))))]
        let mut wrapped: Command = return Err(denied("Protected Pi unavailable"));
        wrapped.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        wrapped.spawn()
    }

    #[cfg(target_os = "macos")]
    fn seatbelt(&self, original: &Command) -> io::Result<Command> {
        const PROFILE: &str = r#"
(version 1)
(deny default)
(allow process-exec (literal (param "NODE")))
(allow process-info* (target same-sandbox))
(allow signal (target self))
(allow sysctl-read)
(allow file-read-metadata)
; Dyld needs the root directory entry and executable mappings, not
; unrestricted access to the filesystem or permission to launch helpers.
(allow file-map-executable
    (literal (param "NODE"))
    (subpath (param "RUNTIME"))
    (subpath "/System")
    (subpath "/usr/lib")
    (subpath "/private/var/db/dyld"))
(allow file-read*
    (literal "/")
    (literal (param "NODE"))
    (subpath (param "RUNTIME"))
    (subpath (param "STAGE"))
    (subpath "/System")
    (subpath "/usr/lib")
    (subpath "/usr/share")
    (subpath "/private/var/db/dyld")
    (literal "/private/etc/localtime")
    (literal "/dev/null")
    (literal "/dev/random")
    (literal "/dev/urandom")
    (literal "/dev/zero"))
(allow file-write* (subpath (param "STAGE")))
(deny file-link)
(allow file-write-data (literal "/dev/null"))
"#;
        let mut command = Command::new("/usr/bin/sandbox-exec");
        command.arg("-p").arg(PROFILE);
        for (name, path) in [("NODE", &self.runtime.node), ("RUNTIME", &self.runtime.root), ("STAGE", &self.stage)] {
            command.arg("-D").arg(format!("{name}={}", path.to_str().ok_or_else(|| denied("Non-UTF8 sandbox path"))?));
        }
        command.arg(&self.runtime.node).args(original.as_std().get_args());
        copy_environment(&mut command, original);
        command.current_dir(original.as_std().get_current_dir().unwrap_or(&self.stage)).process_group(0);
        Ok(command)
    }

    #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
    fn bubblewrap(&self, original: &Command) -> io::Result<Command> {
        let mut command = Command::new("/usr/bin/bwrap");
        command.args(["--unshare-all", "--unshare-user", "--disable-userns", "--die-with-parent",
            "--new-session", "--cap-drop", "ALL", "--proc", "/proc", "--dev", "/dev", "--dir", "/etc", "--dir", "/tmp"]);
        for path in ["/usr", "/bin", "/sbin", "/lib", "/lib64"] {
            if Path::new(path).exists() { command.args(["--ro-bind", path, path]); }
        }
        for path in ["/etc/ld.so.cache", "/etc/ld.so.conf", "/etc/localtime"] {
            if Path::new(path).is_file() { command.args(["--ro-bind", path, path]); }
        }
        command.arg("--ro-bind").arg(&self.runtime.root).arg(&self.runtime.root);
        if !self.runtime.node.starts_with(&self.runtime.root){command.arg("--ro-bind").arg(&self.runtime.node).arg(&self.runtime.node);}
        command.arg("--bind").arg(&self.stage).arg(&self.stage)
            .arg("--chdir").arg(original.as_std().get_current_dir().unwrap_or(&self.stage))
            .arg("--").arg(&self.runtime.node).args(original.as_std().get_args());
        // The helper uses a private network namespace AND socket/connect
        // seccomp restrictions, so even pathname Unix sockets are unavailable.
        crate::sandbox::add_seccomp(&mut command)?;
        copy_environment(&mut command, original);
        command.process_group(0);
        Ok(command)
    }

    /// Call only after the supervised worker has exited. The only persisted
    /// output is its bounded, regular JSONL file for this exact chat.
    pub fn commit_history(&self) -> io::Result<bool> {
        let Some(session) = &self.session else { return Ok(false); };
        let Some(source) = open_regular(&session.staged)? else { return Ok(false); };
        let parent = session.original.parent().ok_or_else(|| denied("Missing chat history directory"))?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        let (_, updated) = copy_history(source, &mut file, None)?;
        if same_digest(Some(&updated), session.baseline.as_ref()) { return Ok(false); }
        // Never replace a saved chat with an empty file from an interrupted worker.
        if file.as_file().metadata()?.len() == 0 { return Ok(false); }
        let current = fingerprint(&session.original)?;
        if !same_digest(current.as_ref(), session.before.as_ref()) {
            return Err(denied("Chat history changed outside the protected run; refusing to overwrite"));
        }
        file.as_file().sync_all()?;
        file.persist(&session.original).map_err(|error| error.error)?;
        Ok(true)
    }
}

fn open_regular(path: &Path) -> io::Result<Option<fs::File>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > HISTORY_LIMIT {
        return Err(denied("Invalid or oversized protected chat history"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 { return Err(denied("Hardlinked chat history refused")); }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 { return Err(denied("Reparse-point chat history refused")); }
    }
    let canonical = path.canonicalize()?;
    let parent = path.parent().ok_or_else(|| denied("History has no parent"))?.canonicalize()?;
    if canonical.parent() != Some(parent.as_path()) || canonical.file_name() != path.file_name() {
        return Err(denied("Chat history path changed"));
    }
    // The staged history was writable by the confined worker. Open the
    // entry without following a final alias or waiting on a substituted FIFO,
    // and validate the actual opened handle rather than just the path.
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() || opened.len() > HISTORY_LIMIT {
        return Err(denied("Invalid opened protected chat history"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened.nlink() != 1 || opened.dev() != metadata.dev() || opened.ino() != metadata.ino() {
            return Err(denied("Protected chat history changed while opening"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.nNumberOfLinks != 1 || info.dwFileAttributes & 0x400 != 0 {
            return Err(denied("Linked/reparse-point chat history refused"));
        }
    }
    Ok(Some(file))
}

fn same_digest(left: Option<&ring::digest::Digest>, right: Option<&ring::digest::Digest>) -> bool {
    left.map(|value| value.as_ref()) == right.map(|value| value.as_ref())
}

fn fingerprint(path: &Path) -> io::Result<Option<ring::digest::Digest>> {
    let Some(file) = open_regular(path)? else { return Ok(None); };
    let mut input = file.take(HISTORY_LIMIT + 1);
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = [0u8; 8192];
    let mut total = 0u64;
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 { break; }
        total += count as u64;
        if total > HISTORY_LIMIT { return Err(denied("Chat history exceeds transport limit")); }
        hash.update(&buffer[..count]);
    }
    Ok(Some(hash.finish()))
}

// Pi stores the working directory in the first JSONL record. Only rewrite
// that record, preserving IDs, branches, compaction entries and tool history.
// A crash can leave an unterminated final record; keep the valid prefix,
// never discard a malformed complete record or silently reset the chat.
// Stream one record at a time instead of retaining multiple full histories.
fn copy_history(source: fs::File, target: &mut impl Write, cwd: Option<&Path>)
    -> io::Result<(ring::digest::Digest, ring::digest::Digest)>
{
    let mut input = BufReader::new(source.take(HISTORY_LIMIT + 1));
    let mut original = ring::digest::Context::new(&ring::digest::SHA256);
    let mut output = ring::digest::Context::new(&ring::digest::SHA256);
    let mut line = Vec::new();
    let mut total = 0u64;
    let mut written = 0u64;
    let mut header = false;
    loop {
        line.clear();
        let count = input.read_until(b'\n', &mut line)?;
        if count == 0 { break; }
        total += count as u64;
        if total > HISTORY_LIMIT { return Err(denied("Chat history exceeds transport limit")); }
        original.update(&line);
        let complete = line.ends_with(b"\n");
        if !header || !line.iter().all(|byte| byte.is_ascii_whitespace()) {
            let mut value = match serde_json::from_slice::<serde_json::Value>(&line) {
                Ok(value) if value.is_object() => value,
                _ if header && !complete => break,
                _ => return Err(denied("Invalid complete Pi history record")),
            };
            if !header {
                if value["type"] != "session" || !value["cwd"].is_string() {
                    return Err(denied("Invalid Pi session header"));
                }
                if let Some(cwd) = cwd {
                    let cwd = cwd.to_str().ok_or_else(|| denied("Non-UTF8 Pi working directory"))?;
                    if value["cwd"] != cwd {
                        value["cwd"] = serde_json::Value::String(cwd.to_owned());
                        line = serde_json::to_vec(&value).map_err(io::Error::other)?;
                        line.push(b'\n');
                    }
                }
                header = true;
            }
        }
        if !line.ends_with(b"\n") { line.push(b'\n'); }
        written += line.len() as u64;
        if written > HISTORY_LIMIT { return Err(denied("Chat history exceeds transport limit")); }
        output.update(&line);
        target.write_all(&line)?;
    }
    Ok((original.finish(), output.finish()))
}

// Local Pi uses its real, already-authorized workspace and writes directly
// to the chat file. Repair only before starting a new run, atomically.
pub fn repair_local_history(path: &Path, cwd: &Path) -> io::Result<()> {
    let Some(source) = open_regular(path)? else { return Ok(()); };
    let cwd = std::path::absolute(cwd)?;
    if !cwd.is_dir() { return Err(denied("Pi working directory is unavailable")); }
    let parent = path.parent().ok_or_else(|| denied("Missing chat history directory"))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    let (before, after) = copy_history(source, &mut file, Some(&cwd))?;
    if same_digest(Some(&before), Some(&after)) { return Ok(()); }
    let current = fingerprint(path)?;
    if !same_digest(current.as_ref(), Some(&before)) {
        return Err(denied("Chat history changed during recovery"));
    }
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(unix)]
fn copy_environment(target: &mut Command, original: &Command) {
    target.env_clear();
    for (name, value) in original.as_std().get_envs() {
        if let Some(value) = value { target.env(name, value); }
    }
}

pub fn run_windows_helper(plan: &Path) -> io::Result<i32> {
    #[cfg(windows)]
    { windows::run(plan) }
    #[cfg(not(windows))]
    { let _ = plan; Err(denied("Windows AppContainer helper is Windows-only")) }
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rebase_preserves_history_and_repairs_only_torn_tail() {
        let temp = tempfile::tempdir().unwrap();
        let original = temp.path().join("chat.jsonl");
        let cwd = temp.path().join("empty");
        fs::create_dir(&cwd).unwrap();
        let header = json!({"type":"session","version":3,"id":"chat","cwd":"old"});
        let body = concat!(
            "{\"type\":\"message\",\"id\":\"a\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"toolCall\",\"id\":\"t\",\"name\":\"write\",\"arguments\":{}}]}}\n",
            "{\"type\":\"message\",\"id\":\"b\",\"parentId\":\"a\",\"message\":{\"role\":\"toolResult\",\"toolCallId\":\"t\"}}\n",
            "{\"type\":\"compaction\",\"id\":\"c\",\"parentId\":\"b\"}\n"
        );
        let raw = format!("{header}\n{body}{{\"type\":");
        fs::write(&original, &raw).unwrap();
        let mut staged = Vec::new();
        copy_history(open_regular(&original).unwrap().unwrap(), &mut staged, Some(&cwd)).unwrap();
        let staged = String::from_utf8(staged).unwrap();
        let (first, rest) = staged.split_once('\n').unwrap();
        let first: serde_json::Value = serde_json::from_str(first).unwrap();
        assert_eq!(first["cwd"], cwd.to_str().unwrap());
        assert_eq!(first["id"], "chat");
        assert_eq!(rest, body);
        assert_eq!(fs::read_to_string(&original).unwrap(), raw);
    }

    #[test]
    fn rejects_complete_corruption_and_preserves_original() {
        let temp = tempfile::tempdir().unwrap();
        let original = temp.path().join("chat.jsonl");
        let raw = "{\"type\":\"session\",\"cwd\":\"old\"}\ninvalid\n";
        fs::write(&original, raw).unwrap();
        assert!(repair_local_history(&original, temp.path()).is_err());
        assert_eq!(fs::read_to_string(&original).unwrap(), raw);
    }

    #[test]
    fn local_recovery_is_idempotent_and_preserves_complete_last_record() {
        let temp = tempfile::tempdir().unwrap();
        let original = temp.path().join("chat.jsonl");
        fs::write(&original, "{\"type\":\"session\",\"cwd\":\"old\"}\n{\"type\":\"message\",\"id\":\"a\"}").unwrap();
        repair_local_history(&original, temp.path()).unwrap();
        let first = fs::read(&original).unwrap();
        repair_local_history(&original, temp.path()).unwrap();
        assert_eq!(fs::read(&original).unwrap(), first);
        assert!(first.ends_with(b"\"id\":\"a\"}\n"));
    }
}
