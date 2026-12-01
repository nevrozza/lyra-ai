//! Guided enrollment using stock OpenSSH. Never change the owner's general
//! SSH config or authorize a key on a remote machine from this process.
use std::{fs, io, net::Ipv4Addr, path::{Path, PathBuf}, process::Stdio, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

pub(super) const NODE: &str = "lyra-paired-node";
pub(super) const TUNNEL: &str = "lyra-paired-tunnel";

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Enrollment {
    host: Ipv4Addr,
    port: u16,
    user: String,
    host_key: String,
    node_executable: String,
}

#[derive(Serialize)]
pub(super) struct Pairing {
    pub(super) node_alias: &'static str,
    pub(super) tunnel_alias: &'static str,
    pub(super) config_path: PathBuf,
    pub(super) authorized_keys: String,
    pub(super) bundle: Bundle,
    pub(super) previous_bundle: Option<Bundle>,
    pub(super) host: Ipv4Addr,
    pub(super) port: u16,
    pub(super) user: String,
    pub(super) host_key: String,
    pub(super) node_executable: String,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn directory() -> io::Result<PathBuf> {
    Ok(std::path::absolute(crate::data_directory())?.join("ssh-pairing"))
}

pub(super) fn managed(alias: &str) -> bool {
    matches!(alias, NODE | TUNNEL)
}

// Original installations have no selector; keep their layout readable.
// A rotation publishes one complete new generation through an atomic JSON
// selector. Never search for or fall back to another generation on error.
fn active_directory(dir: &Path) -> io::Result<PathBuf> {
    let name: String = match fs::read(dir.join("active.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // A missing selector after rotation/crash is not permission
            // to resurrect the initial credentials.
            for entry in fs::read_dir(dir)? {
                if entry?.file_name().to_string_lossy().starts_with("keys-") {
                    return Err(invalid("Pairing generation selector is missing; inspect the local pairing directory"));
                }
            }
            return Ok(dir.to_path_buf());
        }
        Err(error) => return Err(error),
    };
    let suffix = name.strip_prefix("keys-").ok_or_else(|| invalid("Invalid pairing generation"))?;
    if suffix.len() != 32 || !suffix.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return Err(invalid("Invalid pairing generation"));
    }
    let path = dir.join(name);
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(invalid("Invalid pairing generation directory"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 { return Err(invalid("Pairing generation is a reparse point")); }
    }
    Ok(path)
}

fn config_path() -> io::Result<PathBuf> {
    Ok(active_directory(&directory()?)?.join("config"))
}

pub(super) fn configure(command: &mut Command, alias: &str) -> io::Result<()> {
    if managed(alias) {
        let path = config_path()?;
        if !path.is_file() { return Err(invalid("Managed SSH pairing is not configured")); }
        command.arg("-F").arg(path);
    }
    Ok(())
}

impl Enrollment {
    fn validate(&self) -> io::Result<()> {
        if !self.host.is_private() || self.port == 0 {
            return Err(invalid("Use the laptop's private LAN IPv4 address and SSH port"));
        }
        if self.user.is_empty() || self.user.len() > 64
            || !self.user.as_bytes().first().is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
            || !self.user.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
            return Err(invalid("Invalid SSH user"));
        }
        validate_executable(&self.node_executable)?;
        key(&self.host_key)?;
        Ok(())
    }
}

fn validate_executable(path: &str) -> io::Result<()> {
    if !path.starts_with('/') || path.len() > 1024 || path.ends_with('/')
        || path.split('/').skip(1).any(|part| part.is_empty() || matches!(part, "." | ".."))
        || !path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._- ".contains(&b)) {
        return Err(invalid("Use an absolute macOS/Linux Lyra executable path (letters, digits, spaces, /._-)"));
    }
    Ok(())
}

// Parse just an Ed25519 OpenSSH public key, not arbitrary known_hosts syntax
// or options. Verify the binary SSH string lengths and key algorithm.
fn key(text: &str) -> io::Result<String> {
    if text.len() > 1024 || text.contains(['\n', '\r', '\0']) {
        return Err(invalid("Expected one Ed25519 SSH public-key line"));
    }
    let mut fields = text.split_whitespace();
    if fields.next() != Some("ssh-ed25519") {
        return Err(invalid("Expected an ssh-ed25519 public key"));
    }
    let encoded = fields.next().ok_or_else(|| invalid("Missing public key data"))?;
    let data = STANDARD.decode(encoded).map_err(|_| invalid("Invalid SSH key encoding"))?;
    if data.len() != 51 || &data[..4] != 11u32.to_be_bytes().as_slice()
        || &data[4..15] != b"ssh-ed25519" || &data[15..19] != 32u32.to_be_bytes().as_slice() {
        return Err(invalid("Invalid Ed25519 SSH public key structure"));
    }
    Ok(format!("ssh-ed25519 {}", STANDARD.encode(data)))
}

fn path_option(path: &Path) -> io::Result<String> {
    let path = path.to_str().ok_or_else(|| invalid("SSH pairing requires a UTF-8 data directory"))?;
    // Avoid OpenSSH percent expansion, environment expansion, quotes or
    // comments. Windows accepts slash-separated absolute filesystem paths.
    let path = if cfg!(windows) { path.replace('\\', "/") } else { path.to_owned() };
    if path.chars().any(|c| c.is_control() || matches!(c, '"' | '\\' | '%' | '$' | '#' | '~')) {
        return Err(invalid("Data directory contains unsupported SSH configuration characters"));
    }
    Ok(format!("\"{path}\""))
}

fn make_config(dir: &Path, request: &Enrollment) -> io::Result<String> {
    let known = path_option(&dir.join("known_hosts"))?;
    let node_key = path_option(&dir.join("node_key"))?;
    let tunnel_key = path_option(&dir.join("tunnel_key"))?;
    Ok(format!(
        "Host {NODE} {TUNNEL}\n\
         HostName {}\nPort {}\nUser {}\n\
         UserKnownHostsFile {known}\nGlobalKnownHostsFile none\n\
         HostKeyAlias lyra-paired-host\nHostKeyAlgorithms ssh-ed25519\n\
         StrictHostKeyChecking yes\nUpdateHostKeys no\nCheckHostIP no\n\
         BatchMode yes\nIdentitiesOnly yes\nIdentityAgent none\n\
         PasswordAuthentication no\nKbdInteractiveAuthentication no\n\
         PreferredAuthentications publickey\nForwardAgent no\nForwardX11 no\n\
         RequestTTY no\nControlMaster no\nControlPath none\n\
         PermitLocalCommand no\nProxyCommand none\n\
         Host {NODE}\nIdentityFile {node_key}\nRemoteCommand '{}'\x20--node-saved\n\
         Host {TUNNEL}\nIdentityFile {tunnel_key}\n",
        request.host, request.port, request.user, request.node_executable
    ))
}

async fn generate_key(path: &Path, label: &str) -> io::Result<()> {
    let mut command = Command::new("ssh-keygen");
    command.args(["-q", "-t", "ed25519", "-N", "", "-C", label, "-f"]).arg(path)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::inherit()).kill_on_drop(true);
    let status = tokio::time::timeout(Duration::from_secs(30), command.status()).await
        .map_err(|_| invalid("ssh-keygen timed out"))??;
    if !status.success() { return Err(invalid("ssh-keygen failed; check the local OpenSSH installation")); }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Bundle {
    host_key: String,
    node_key: String,
    tunnel_key: String,
    node_executable: String,
}

fn authorized_lines(node_executable: &str, node_key: &str, tunnel_key: &str) -> [String; 2] {
    [
        format!("restrict,command=\"'{node_executable}' --node-saved\" {node_key} lyra-node"),
        format!("restrict,port-forwarding,permitlisten=\"127.0.0.1:8788\",permitopen=\"127.0.0.1:1\",command=\"false\" {tunnel_key} lyra-tunnel"),
    ]
}

fn read_pairing(dir: &Path) -> io::Result<Pairing> {
    let request: Enrollment = serde_json::from_slice(&fs::read(dir.join("enrollment.json"))?)?;
    request.validate()?;
    let node_key = key(fs::read_to_string(dir.join("node_key.pub"))?.trim_end())?;
    let tunnel_key = key(fs::read_to_string(dir.join("tunnel_key.pub"))?.trim_end())?;
    // restrict disables shell-related features and all forwarding. The
    // separate tunnel key re-enables forwarding only for the fixed reverse
    // listener; PermitOpen narrows direct forwarding to an unused endpoint.
    // Forbid direct forwarding altogether via sshd AllowTcpForwarding remote.
    let authorized_keys = authorized_lines(&request.node_executable, &node_key, &tunnel_key).join("\n");
    let bundle = Bundle {
        host_key: key(&request.host_key)?, node_key, tunnel_key,
        node_executable: request.node_executable.clone(),
    };
    Ok(Pairing {
        node_alias: NODE, tunnel_alias: TUNNEL, config_path: dir.join("config"),
        authorized_keys, bundle, previous_bundle: match fs::read(dir.join("previous-bundle.json")) {
            Ok(bytes) => Some(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        }, host: request.host, port: request.port, user: request.user,
        host_key: key(&request.host_key)?, node_executable: request.node_executable,
    })
}

pub(super) fn current() -> io::Result<Option<Pairing>> {
    let dir = directory()?;
    if !dir.exists() { return Ok(None); }
    read_pairing(&active_directory(&dir)?).map(Some)
}

pub(super) async fn enroll(request: Enrollment) -> io::Result<Pairing> {
    request.validate()?;
    let dir = directory()?;
    if dir.exists() {
        return Err(invalid("A managed pairing already exists; no silent key or host replacement"));
    }
    let parent = dir.parent().ok_or_else(|| invalid("Missing pairing directory parent"))?;
    fs::create_dir_all(parent)?;
    let staging = tempfile::Builder::new().prefix("ssh-pairing-").tempdir_in(parent)?;
    prepare(staging.path(), &dir, &request).await?;
    // Owner-side setup mutex and server.lock serialize normal enrollments.
    // Never replace an existing populated directory.
    if dir.exists() { return Err(invalid("A managed pairing already exists")); }
    fs::rename(staging.path(), &dir)?;
    read_pairing(&dir)
}


async fn prepare(staging: &Path, published: &Path, request: &Enrollment) -> io::Result<()> {
    // Both private keys remain on this computer.
    generate_key(&staging.join("node_key"), "lyra-node").await?;
    generate_key(&staging.join("tunnel_key"), "lyra-tunnel").await?;
    fs::write(staging.join("known_hosts"), format!("lyra-paired-host {}\n", key(&request.host_key)?))?;
    fs::write(staging.join("config"), make_config(published, request)?)?;
    crate::storage::write_json_pretty(&staging.join("enrollment.json"), request)?;
    Ok(())
}

/// Replace only the client credentials for the exact existing enrollment.
/// The pinned host key, address, account and forced command are immutable.
/// The old public bundle remains available for explicit laptop-side revocation.
pub(super) async fn rotate(expected: Bundle) -> io::Result<serde_json::Value> {
    let dir = directory()?;
    let old = active_directory(&dir)?;
    let pairing = read_pairing(&old)?;
    if expected != pairing.bundle {
        return Err(invalid("Pairing changed; reload and confirm the current keys"));
    }
    let request: Enrollment = serde_json::from_slice(&fs::read(old.join("enrollment.json"))?)?;
    request.validate()?;
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|error| invalid(error.to_string()))?;
    let name = format!("keys-{}", random.iter().map(|b| format!("{b:02x}")).collect::<String>());
    let next = dir.join(&name);
    let staging = tempfile::Builder::new().prefix("prepare-keys-").tempdir_in(&dir)?;
    prepare(staging.path(), &next, &request).await?;
    crate::storage::write_json_pretty(&staging.path().join("previous-bundle.json"), &pairing.bundle)?;
    if next.exists() { return Err(invalid("Pairing generation collision")); }
    fs::rename(staging.path(), &next)?;
    // Validate the newly prepared public metadata before selecting it.
    let new_pairing = match read_pairing(&next) {
        Ok(pairing) => pairing,
        Err(error) => {
            let _ = fs::remove_dir_all(&next);
            return Err(error);
        }
    };
    if let Err(error) = crate::storage::write_json(&dir.join("active.json"), &name) {
        let _ = fs::remove_dir_all(&next);
        return Err(error);
    }
    // Never fall back to the old keys after publication. Report cleanup
    // failures explicitly; ordinary deletion is not secure disk erasure.
    let mut cleanup_errors = Vec::new();
    for filename in ["node_key", "tunnel_key"] {
        if let Err(error) = fs::remove_file(old.join(filename)) {
            if error.kind() != io::ErrorKind::NotFound {
                cleanup_errors.push(format!("{filename}: {error}"));
            }
        }
    }
    Ok(serde_json::json!({"pairing":new_pairing,"cleanup_errors":cleanup_errors}))
}

/// Public information for a locally present laptop owner to transfer to the
/// compute machine. No discovery, private key access, or remote mutation.
pub(super) fn local_info() -> serde_json::Value {
    #[cfg(unix)]
    {
        let host_key = fs::read_to_string("/etc/ssh/ssh_host_ed25519_key.pub")
            .ok().and_then(|value| key(value.trim_end()).ok());
        let executable = std::env::current_exe().ok().and_then(|path| path.canonicalize().ok());
        serde_json::json!({"supported":true,"host_key":host_key,
            "node_executable":executable,"user":std::env::var("USER").ok()})
    }
    #[cfg(not(unix))]
    { serde_json::json!({"supported":false}) }
}


#[cfg(unix)]
fn authorization_file(create: bool) -> io::Result<Option<(PathBuf, fs::File)>> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    let uid = unsafe { libc::geteuid() };
    if uid == 0 { return Err(invalid("Manage keys as the unprivileged workspace owner")); }
    let home = std::env::var_os("HOME").map(PathBuf::from)
        .ok_or_else(|| invalid("HOME is not configured"))?.canonicalize()?;
    let home_meta = fs::metadata(&home)?;
    if !home_meta.is_dir() || home_meta.uid() != uid || home_meta.mode() & 0o022 != 0 {
        return Err(invalid("Home directory must belong to this user and not be group/world writable"));
    }
    let ssh = home.join(".ssh");
    match fs::symlink_metadata(&ssh) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink()
            && meta.uid() == uid && meta.mode() & 0o022 == 0 => {},
        Ok(_) => return Err(invalid("Unsafe .ssh directory; inspect it locally")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !create { return Ok(None); }
            fs::DirBuilder::new().mode(0o700).create(&ssh)?;
        }
        Err(error) => return Err(error),
    }
    let path = ssh.join("authorized_keys");
    // Open without following a symlink; append under the file lock so no
    // existing entries are replaced. Open nonblocking to reject a FIFO
    // without hanging. Other local tools may not honor the advisory lock.
    let file = match fs::OpenOptions::new().read(true).append(true).create(create)
        .mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&path) {
        Ok(file) => file,
        Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != uid || meta.nlink() != 1 || meta.mode() & 0o022 != 0
        || meta.len() > 1024 * 1024 {
        return Err(invalid("Unsafe authorized_keys file; inspect it locally"));
    }
    file.try_lock().map_err(|error| invalid(format!("authorized_keys is busy: {error}")))?;
    Ok(Some((path, file)))
}

/// Explicit laptop-owner action: install only the two reconstructed
/// restricted public-key lines in the standard OpenSSH authorization file.
/// Never accept raw authorized_keys options or remote commands from input.
#[cfg(unix)]
pub(super) fn authorize(bundle: Bundle) -> io::Result<serde_json::Value> {
    use std::io::{Read, Write};
    let uid = unsafe { libc::geteuid() };
    if uid == 0 { return Err(invalid("Authorize keys as the unprivileged workspace owner")); }
    let host_key = key(fs::read_to_string("/etc/ssh/ssh_host_ed25519_key.pub")?.trim_end())?;
    if key(&bundle.host_key)? != host_key {
        return Err(invalid("Pairing bundle is for a different SSH host"));
    }
    let executable = std::env::current_exe()?.canonicalize()?;
    if executable.to_str() != Some(bundle.node_executable.as_str()) {
        return Err(invalid("Pairing bundle executable does not match this Lyra installation"));
    }
    // Same conservative path grammar as the desktop. Prevent an embedded
    // shell metacharacter from changing the forced command on this host.
    validate_executable(&bundle.node_executable)?;
    let node_key = key(&bundle.node_key)?;
    let tunnel_key = key(&bundle.tunnel_key)?;
    if node_key == tunnel_key { return Err(invalid("Node and tunnel keys must be distinct")); }
    let lines = authorized_lines(&bundle.node_executable, &node_key, &tunnel_key);
    let (path, mut file) = authorization_file(true)?.ok_or_else(|| invalid("Missing authorization file"))?;
    let mut existing = String::new();
    (&mut file).take(1024 * 1024 + 1).read_to_string(&mut existing)?;
    if existing.len() > 1024 * 1024 { return Err(invalid("authorized_keys exceeds size limit")); }
    let mut added = Vec::new();
    for (line, public) in lines.iter().zip([&node_key, &tunnel_key]) {
        let blob = public.split_whitespace().nth(1).ok_or_else(|| invalid("Missing SSH public key blob"))?;
        let mut exact = false;
        for old in existing.lines() {
            if old.trim_start().starts_with('#') { continue; }
            if old.trim() == line {
                exact = true;
            } else if old.split_whitespace().any(|field| field == blob) {
                return Err(invalid("A supplied key already has a different authorization; inspect authorized_keys manually"));
            }
        }
        if !exact { added.push(line.as_str()); }
    }
    if !added.is_empty() {
        let mut append = String::new();
        if !existing.is_empty() && !existing.ends_with('\n') { append.push('\n'); }
        append.push_str(&added.join("\n"));
        append.push('\n');
        file.write_all(append.as_bytes())?;
        file.sync_all()?;
    }
    Ok(serde_json::json!({"added":added.len(),"path":path}))
}

#[cfg(not(unix))]
pub(super) fn authorize(_: Bundle) -> io::Result<serde_json::Value> {
    Err(invalid("Guided key authorization currently supports macOS/Linux laptop owners"))
}


/// Remove only exact Lyra-generated restrictions for this public bundle.
/// Preserve all unrelated bytes, and reject differently authorized copies
/// of either public key rather than pretending to revoke them.
#[cfg(unix)]
pub(super) fn revoke(bundle: Bundle) -> io::Result<serde_json::Value> {
    use std::{io::{Read, Seek, Write}, os::unix::fs::{MetadataExt, PermissionsExt}};
    if unsafe { libc::geteuid() } == 0 {
        return Err(invalid("Revoke keys as the unprivileged workspace owner"));
    }
    let host_key = key(fs::read_to_string("/etc/ssh/ssh_host_ed25519_key.pub")?.trim_end())?;
    if key(&bundle.host_key)? != host_key {
        return Err(invalid("Pairing bundle is for a different SSH host"));
    }
    // An older bundle may refer to a previously installed executable.
    // Validate its grammar, but use the exact old forced-command line.
    validate_executable(&bundle.node_executable)?;
    let node_key = key(&bundle.node_key)?;
    let tunnel_key = key(&bundle.tunnel_key)?;
    if node_key == tunnel_key { return Err(invalid("Node and tunnel keys must be distinct")); }
    let lines = authorized_lines(&bundle.node_executable, &node_key, &tunnel_key);
    let blobs = [node_key.split_whitespace().nth(1).unwrap(), tunnel_key.split_whitespace().nth(1).unwrap()];
    // Leave the gate closed even on a failed or incomplete revocation.
    // This also invalidates the generation of every existing Node session.
    super::node_access::block_and_change(|| {
        let Some((path, mut file)) = authorization_file(false)? else {
            return Ok(serde_json::json!({"removed":0,"blocked":true}));
        };
        let mut existing = String::new();
        (&mut file).take(1024 * 1024 + 1).read_to_string(&mut existing)?;
        if existing.len() > 1024 * 1024 { return Err(invalid("authorized_keys exceeds size limit")); }
        let mut retained = String::new();
        let mut removed = 0usize;
        for raw in existing.split_inclusive('\n') {
            let line = raw.trim();
            if line.starts_with('#') {
                retained.push_str(raw);
            } else if lines.iter().any(|expected| expected.as_str() == line) {
                removed += 1;
            } else if line.split_whitespace().any(|field| blobs.contains(&field)) {
                return Err(invalid("A supplied key has different restrictions; Node remains blocked; inspect authorized_keys manually"));
            } else {
                retained.push_str(raw);
            }
        }
        if removed != 0 {
            let parent = path.parent().ok_or_else(|| invalid("Missing authorized_keys parent"))?;
            let metadata = file.metadata()?;
            let mut replacement = tempfile::NamedTempFile::new_in(parent)?;
            replacement.as_file().set_permissions(fs::Permissions::from_mode(metadata.mode() & 0o777))?;
            replacement.write_all(retained.as_bytes())?;
            replacement.as_file().sync_all()?;
            // Local writers should coordinate with the lock; detect common
            // concurrent replacement/append cases before atomic publication.
            let current = fs::symlink_metadata(&path)?;
            file.seek(io::SeekFrom::Start(0))?;
            let mut check = String::new();
            (&mut file).take(1024 * 1024 + 1).read_to_string(&mut check)?;
            if current.dev() != metadata.dev() || current.ino() != metadata.ino()
                || current.nlink() != 1 || current.mode() != metadata.mode()
                || current.uid() != metadata.uid() || check != existing {
                return Err(invalid("authorized_keys changed during revocation; Node remains blocked"));
            }
            replacement.persist(&path).map_err(|error| error.error)?;
        }
        Ok(serde_json::json!({"removed":removed,"blocked":true,"path":path}))
    })
}

#[cfg(not(unix))]
pub(super) fn revoke(_: Bundle) -> io::Result<serde_json::Value> {
    Err(invalid("Guided key revocation currently supports macOS/Linux laptop owners"))
}
